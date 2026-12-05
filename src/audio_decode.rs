use crate::model::SoundItem;
use hound::{SampleFormat, WavSpec, WavWriter};
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

pub const TARGET_SAMPLE_RATE: u32 = 48_000;
pub const TARGET_CHANNELS: usize = 2;
pub const WAVEFORM_BUCKETS: usize = 160;
const MAX_CACHE_BYTES: usize = 192 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct DecodedAudio {
    pub pcm: Arc<Vec<f32>>,
    pub sample_rate: u32,
    pub src_sample_rate: u32,
    pub src_channels: u16,
    pub format_name: String,
    pub file_size: u64,
    pub duration: f32,
    pub measured_rms_db: f32,
    pub measured_peak_db: f32,
    pub peaks: Vec<f32>,
}

pub struct AudioCache {
    entries: Mutex<CacheInner>,
}

struct CacheInner {
    map: HashMap<String, (u128, DecodedAudio)>,
    order: VecDeque<String>,
    total_bytes: usize,
}

impl AudioCache {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(CacheInner {
                map: HashMap::new(),
                order: VecDeque::new(),
                total_bytes: 0,
            }),
        }
    }

    pub fn get_or_decode(&self, path: &Path) -> Result<DecodedAudio, String> {
        let key = path.to_string_lossy().to_lowercase();
        let meta = fs::metadata(path).map_err(|e| format!("Файл не найден: {e}"))?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);

        {
            let guard = self.entries.lock().unwrap();
            if let Some((cached_mtime, decoded)) = guard.map.get(&key) {
                if *cached_mtime == mtime {
                    return Ok(decoded.clone());
                }
            }
        }

        let decoded = decode_audio_file(path, meta.len())?;
        let bytes = decoded.pcm.len() * std::mem::size_of::<f32>();

        let mut guard = self.entries.lock().unwrap();
        if let Some((_, old)) = guard.map.remove(&key) {
            guard.total_bytes = guard
                .total_bytes
                .saturating_sub(old.pcm.len() * std::mem::size_of::<f32>());
        }
        guard.order.retain(|k| k != &key);
        guard.order.push_back(key.clone());
        guard.map.insert(key, (mtime, decoded.clone()));
        guard.total_bytes += bytes;

        while guard.total_bytes > MAX_CACHE_BYTES && guard.order.len() > 1 {
            if let Some(evict_key) = guard.order.pop_front() {
                if let Some((_, old)) = guard.map.remove(&evict_key) {
                    guard.total_bytes = guard
                        .total_bytes
                        .saturating_sub(old.pcm.len() * std::mem::size_of::<f32>());
                }
            }
        }

        Ok(decoded)
    }

    pub fn remove(&self, path: &Path) {
        let key = path.to_string_lossy().to_lowercase();
        let mut guard = self.entries.lock().unwrap();
        if let Some((_, old)) = guard.map.remove(&key) {
            guard.total_bytes = guard
                .total_bytes
                .saturating_sub(old.pcm.len() * std::mem::size_of::<f32>());
        }
        guard.order.retain(|k| k != &key);
    }

    pub fn clear(&self) {
        let mut guard = self.entries.lock().unwrap();
        guard.map.clear();
        guard.order.clear();
        guard.total_bytes = 0;
    }

    #[cfg(test)]
    pub fn cached_bytes(&self) -> usize {
        self.entries.lock().unwrap().total_bytes
    }
}

pub fn decode_audio_file(path: &Path, file_size: u64) -> Result<DecodedAudio, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_uppercase();

    let (raw_stereo, src_sr, src_ch) = match decode_with_symphonia(path) {
        Ok(res) => res,
        Err(sym_err) => decode_with_ffmpeg_fallback(path)
            .map_err(|ff_err| format!("{sym_err} (fallback: {ff_err})"))?,
    };

    let resampled = resample_stereo_linear(&raw_stereo, src_sr, TARGET_SAMPLE_RATE);
    let frames = resampled.len() / TARGET_CHANNELS;
    let duration = if frames > 0 {
        frames as f32 / TARGET_SAMPLE_RATE as f32
    } else {
        0.0
    };

    let (measured_rms_db, measured_peak_db) = measure_loudness(&resampled);
    let peaks = compute_peaks(&resampled, WAVEFORM_BUCKETS);

    Ok(DecodedAudio {
        pcm: Arc::new(resampled),
        sample_rate: TARGET_SAMPLE_RATE,
        src_sample_rate: src_sr,
        src_channels: src_ch,
        format_name: if ext.is_empty() {
            "AUDIO".to_string()
        } else {
            ext
        },
        file_size,
        duration,
        measured_rms_db,
        measured_peak_db,
        peaks,
    })
}

fn decode_with_symphonia(path: &Path) -> Result<(Vec<f32>, u32, u16), String> {
    let file = File::open(path).map_err(|e| format!("Не удалось открыть файл: {e}"))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("Формат не распознан: {e}"))?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| "Аудиодорожка не найдена".to_string())?;

    let track_id = track.id;
    let src_sr = track.codec_params.sample_rate.unwrap_or(TARGET_SAMPLE_RATE);
    let src_ch = track
        .codec_params
        .channels
        .map(|c| c.count() as u16)
        .unwrap_or(2);

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("Кодек не поддерживается: {e}"))?;

    let mut stereo_out: Vec<f32> = Vec::new();
    let mut sample_buf: Option<SampleBuffer<f32>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(ref e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => {
                if !stereo_out.is_empty() {
                    break;
                }
                return Err(format!("Ошибка чтения аудио: {e}"));
            }
        };

        if packet.track_id() != track_id {
            continue;
        }

        match decoder.decode(&packet) {
            Ok(decoded) => {
                let spec = *decoded.spec();
                let ch_count = spec.channels.count().max(1);
                let duration = decoded.capacity() as u64;
                let buf = sample_buf.get_or_insert_with(|| SampleBuffer::<f32>::new(duration, spec));
                if buf.capacity() < decoded.frames() * ch_count {
                    *buf = SampleBuffer::<f32>::new(duration, spec);
                }
                buf.copy_interleaved_ref(decoded);
                let samples = buf.samples();
                for frame in samples.chunks_exact(ch_count) {
                    let l = frame[0];
                    let r = if ch_count >= 2 { frame[1] } else { frame[0] };
                    stereo_out.push(l);
                    stereo_out.push(r);
                }
            }
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => {
                if !stereo_out.is_empty() {
                    break;
                }
                return Err(format!("Ошибка декодирования: {e}"));
            }
        }
    }

    Ok((stereo_out, src_sr, src_ch))
}

fn find_ffmpeg_exe() -> Option<PathBuf> {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join("ffmpeg.exe");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        let winget = PathBuf::from(local_app)
            .join("Microsoft")
            .join("WinGet")
            .join("Packages");
        if let Ok(entries) = fs::read_dir(winget) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with("Gyan.FFmpeg") {
                    if let Ok(sub) = fs::read_dir(e.path()) {
                        for s in sub.flatten() {
                            let bin = s.path().join("bin").join("ffmpeg.exe");
                            if bin.is_file() {
                                return Some(bin);
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

fn decode_with_ffmpeg_fallback(path: &Path) -> Result<(Vec<f32>, u32, u16), String> {
    let ffmpeg = find_ffmpeg_exe().ok_or_else(|| "ffmpeg.exe не найден".to_string())?;
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-i",
    ])
    .arg(path)
    .args([
        "-f",
        "f32le",
        "-acodec",
        "pcm_f32le",
        "-ac",
        "2",
        "-ar",
        "48000",
        "pipe:1",
    ]);
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(err.trim().to_string());
    }
    let usable = (out.stdout.len() / 8) * 8;
    let mut samples = Vec::with_capacity(usable / 4);
    for chunk in out.stdout[..usable].chunks_exact(4) {
        samples.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Ok((samples, TARGET_SAMPLE_RATE, 2))
}

pub fn resample_stereo_linear_into(
    stereo: &[f32],
    src_sr: u32,
    dst_sr: u32,
    out: &mut Vec<f32>,
) {
    out.clear();
    if src_sr == dst_sr || stereo.len() < 4 {
        out.extend_from_slice(stereo);
        return;
    }
    let src_frames = stereo.len() / TARGET_CHANNELS;
    let dst_frames = ((src_frames as f64) * (dst_sr as f64) / (src_sr as f64))
        .round()
        .max(1.0) as usize;
    let needed = dst_frames * TARGET_CHANNELS;
    if out.capacity() < needed {
        out.reserve(needed - out.capacity());
    }
    let ratio = (src_frames - 1) as f64 / (dst_frames.saturating_sub(1).max(1)) as f64;
    for i in 0..dst_frames {
        let pos = i as f64 * ratio;
        let idx0 = (pos.floor() as usize).min(src_frames - 1);
        let idx1 = (idx0 + 1).min(src_frames - 1);
        let frac = (pos - idx0 as f64) as f32;
        let l = stereo[idx0 * 2] * (1.0 - frac) + stereo[idx1 * 2] * frac;
        let r = stereo[idx0 * 2 + 1] * (1.0 - frac) + stereo[idx1 * 2 + 1] * frac;
        out.push(l);
        out.push(r);
    }
}

pub fn resample_stereo_linear(stereo: &[f32], src_sr: u32, dst_sr: u32) -> Vec<f32> {
    let mut out = Vec::new();
    resample_stereo_linear_into(stereo, src_sr, dst_sr, &mut out);
    out
}

pub fn measure_loudness(stereo: &[f32]) -> (f32, f32) {
    if stereo.is_empty() {
        return (-60.0, -60.0);
    }
    let mut sum_sq = 0.0f64;
    let mut peak = 0.0f32;
    for &s in stereo {
        let abs = s.abs();
        if abs > peak {
            peak = abs;
        }
        sum_sq += (s as f64) * (s as f64);
    }
    let rms = (sum_sq / stereo.len() as f64).sqrt() as f32;
    let rms_db = if rms > 1e-6 { 20.0 * rms.log10() } else { -60.0 };
    let peak_db = if peak > 1e-6 { 20.0 * peak.log10() } else { -60.0 };
    (rms_db.clamp(-60.0, 0.0), peak_db.clamp(-60.0, 0.0))
}

pub fn compute_peaks(stereo: &[f32], buckets: usize) -> Vec<f32> {
    let frames = stereo.len() / TARGET_CHANNELS;
    if frames == 0 || buckets == 0 {
        return vec![0.0; buckets];
    }
    let mut out = vec![0.0f32; buckets];
    for (b, slot) in out.iter_mut().enumerate() {
        let start = (b * frames) / buckets;
        let end = (((b + 1) * frames) / buckets).max(start + 1).min(frames);
        let mut max_v = 0.0f32;
        for f in start..end {
            let l = stereo[f * 2].abs();
            let r = stereo[f * 2 + 1].abs();
            max_v = max_v.max(l).max(r);
        }
        *slot = max_v;
    }
    let global_max = out.iter().copied().fold(0.0f32, f32::max);
    if global_max > 1e-5 {
        for v in &mut out {
            *v = (*v / global_max).clamp(0.0, 1.0);
        }
    }
    out
}

pub fn find_silence_bounds(stereo: &[f32], threshold_db: f32) -> (f32, f32) {
    let frames = stereo.len() / TARGET_CHANNELS;
    if frames == 0 {
        return (0.0, 0.0);
    }
    let thresh = 10.0f32.powf(threshold_db / 20.0);
    let mut first = None;
    let mut last = 0usize;
    for f in 0..frames {
        let v = stereo[f * 2].abs().max(stereo[f * 2 + 1].abs());
        if v >= thresh {
            if first.is_none() {
                first = Some(f);
            }
            last = f;
        }
    }
    let Some(start_f) = first else {
        return (0.0, frames as f32 / TARGET_SAMPLE_RATE as f32);
    };
    let pad = (TARGET_SAMPLE_RATE as f32 * 0.02) as usize;
    let s = start_f.saturating_sub(pad);
    let e = (last + 1 + pad).min(frames);
    (
        (s as f32 / TARGET_SAMPLE_RATE as f32 * 1000.0).round() / 1000.0,
        (e as f32 / TARGET_SAMPLE_RATE as f32 * 1000.0).round() / 1000.0,
    )
}

pub fn resolve_playback_pcm(
    decoded: &DecodedAudio,
    item: &SoundItem,
    auto_normalize_all: bool,
    normalize_target_db: f32,
) -> Arc<Vec<f32>> {
    let unmodified = item.trim_start <= 0.0
        && item.trim_end <= 0.0
        && (item.speed - 1.0).abs() <= 0.005
        && !item.normalize
        && !auto_normalize_all
        && item.volume_pct == 100
        && item.fade_in_ms == 0
        && item.fade_out_ms == 0
        && decoded.measured_peak_db < -0.2;
    if unmodified {
        Arc::clone(&decoded.pcm)
    } else {
        Arc::new(apply_processing(
            decoded,
            item,
            auto_normalize_all,
            normalize_target_db,
        ))
    }
}

pub fn apply_processing(
    decoded: &DecodedAudio,
    item: &SoundItem,
    auto_normalize_all: bool,
    normalize_target_db: f32,
) -> Vec<f32> {
    let total_frames = decoded.pcm.len() / TARGET_CHANNELS;
    if total_frames == 0 {
        return Vec::new();
    }

    let sr = decoded.sample_rate as f32;
    let start_f = ((item.trim_start * sr).round() as usize).min(total_frames);
    let end_f = if item.trim_end > 0.0 {
        ((item.trim_end * sr).round() as usize)
            .max(start_f)
            .min(total_frames)
    } else {
        total_frames
    };
    if end_f <= start_f {
        return Vec::new();
    }

    let sliced = &decoded.pcm[start_f * 2..end_f * 2];
    let speed = item.speed.clamp(0.5, 2.0);
    let mut out = if (speed - 1.0).abs() > 0.005 {
        let src_frames = sliced.len() / 2;
        let new_frames = ((src_frames as f32) / speed).round().max(1.0) as usize;
        let mut warped = Vec::with_capacity(new_frames * 2);
        let ratio = (src_frames - 1) as f32 / (new_frames.saturating_sub(1).max(1)) as f32;
        for i in 0..new_frames {
            let pos = i as f32 * ratio;
            let i0 = (pos.floor() as usize).min(src_frames - 1);
            let i1 = (i0 + 1).min(src_frames - 1);
            let frac = pos - i0 as f32;
            warped.push(sliced[i0 * 2] * (1.0 - frac) + sliced[i1 * 2] * frac);
            warped.push(sliced[i0 * 2 + 1] * (1.0 - frac) + sliced[i1 * 2 + 1] * frac);
        }
        warped
    } else {
        sliced.to_vec()
    };

    let (seg_rms_db, _) = measure_loudness(&out);
    let mut gain = item.volume_pct as f32 / 100.0;
    if item.normalize || auto_normalize_all {
        if seg_rms_db > -55.0 {
            let delta_db = (normalize_target_db - seg_rms_db).clamp(-18.0, 24.0);
            gain *= 10.0f32.powf(delta_db / 20.0);
        }
    }

    // Soft-limit gain if segment peak would clip excessively.
    let seg_peak = out.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
    if seg_peak * gain > 0.98 && seg_peak > 1e-5 {
        gain = (0.98 / seg_peak).min(gain);
    }

    if (gain - 1.0).abs() > 1e-4 {
        for s in &mut out {
            *s = (*s * gain).clamp(-1.0, 1.0);
        }
    }

    let out_frames = out.len() / 2;
    if item.fade_in_ms > 0 && out_frames > 1 {
        let n_in = ((sr * (item.fade_in_ms as f32 / 1000.0)) as usize).min(out_frames);
        for f in 0..n_in {
            let w = f as f32 / n_in.max(1) as f32;
            out[f * 2] *= w;
            out[f * 2 + 1] *= w;
        }
    }

    if item.fade_out_ms > 0 && out_frames > 1 {
        let n_out = ((sr * (item.fade_out_ms as f32 / 1000.0)) as usize).min(out_frames);
        let start = out_frames - n_out;
        for i in 0..n_out {
            let w = 1.0 - (i as f32 / n_out.max(1) as f32);
            let f = start + i;
            out[f * 2] *= w;
            out[f * 2 + 1] *= w;
        }
    }

    out
}

pub fn write_wav_stereo(path: &Path, pcm: &[f32]) -> Result<(), String> {
    let spec = WavSpec {
        channels: TARGET_CHANNELS as u16,
        sample_rate: TARGET_SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut writer = WavWriter::create(path, spec).map_err(|e| e.to_string())?;
    for &sample in pcm {
        let clamped = sample.clamp(-1.0, 1.0);
        let i16_val = (clamped * i16::MAX as f32).round() as i16;
        writer.write_sample(i16_val).map_err(|e| e.to_string())?;
    }
    writer.finalize().map_err(|e| e.to_string())
}

pub fn cut_selection_pcm(decoded: &DecodedAudio, start_sec: f32, end_sec: f32) -> Vec<f32> {
    let total_frames = decoded.pcm.len() / TARGET_CHANNELS;
    let sr = decoded.sample_rate as f32;
    let s = ((start_sec * sr).round() as usize).min(total_frames);
    let e = ((end_sec * sr).round() as usize).max(s).min(total_frames);
    let mut out = Vec::with_capacity((total_frames - (e - s)) * 2);
    out.extend_from_slice(&decoded.pcm[..s * 2]);
    out.extend_from_slice(&decoded.pcm[e * 2..]);
    out
}

pub fn silence_selection_pcm(decoded: &DecodedAudio, start_sec: f32, end_sec: f32) -> Vec<f32> {
    let total_frames = decoded.pcm.len() / TARGET_CHANNELS;
    let sr = decoded.sample_rate as f32;
    let s = ((start_sec * sr).round() as usize).min(total_frames);
    let e = ((end_sec * sr).round() as usize).max(s).min(total_frames);
    let mut out = decoded.pcm.to_vec();
    for sample in &mut out[s * 2..e * 2] {
        *sample = 0.0;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn wav_decode_trim_normalize_cut_and_silence() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("sounddeck_dec_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        let wav_path = dir.join("tone.wav");

        let pad_frames = (TARGET_SAMPLE_RATE as f32 * 0.15) as usize;
        let tone_frames = (TARGET_SAMPLE_RATE as f32 * 0.40) as usize;
        let mut pcm = vec![0.0f32; (pad_frames * 2 + tone_frames) * 2];
        for i in 0..tone_frames {
            let t = i as f32 / TARGET_SAMPLE_RATE as f32;
            let v = 0.18 * (2.0 * std::f32::consts::PI * 440.0 * t).sin();
            let idx = (pad_frames + i) * 2;
            pcm[idx] = v;
            pcm[idx + 1] = v;
        }
        write_wav_stereo(&wav_path, &pcm).unwrap();

        let decoded = decode_audio_file(&wav_path, fs::metadata(&wav_path).unwrap().len()).unwrap();
        assert!(decoded.duration > 0.65);
        assert_eq!(decoded.peaks.len(), WAVEFORM_BUCKETS);

        let (s_sec, e_sec) = find_silence_bounds(&decoded.pcm, -42.0);
        assert!(s_sec >= 0.10 && e_sec <= 0.60);

        let mut item = SoundItem {
            trim_start: s_sec,
            trim_end: e_sec,
            normalize: true,
            speed: 1.5,
            fade_in_ms: 15,
            fade_out_ms: 15,
            ..SoundItem::default()
        };
        let proc_pcm = apply_processing(&decoded, &item, false, -14.0);
        let (rms, _) = measure_loudness(&proc_pcm);
        assert!(rms > -18.0);
        assert!(proc_pcm.len() < decoded.pcm.len());

        item.trim_start = 0.20;
        item.trim_end = 0.35;
        let cut = cut_selection_pcm(&decoded, item.trim_start, item.trim_end);
        assert!(cut.len() < decoded.pcm.len());

        let silenced = silence_selection_pcm(&decoded, item.trim_start, item.trim_end);
        assert_eq!(silenced.len(), decoded.pcm.len());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_eviction_zero_copy_and_resample_reuse() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("sounddeck_cache_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        let wav_path = dir.join("clip.wav");

        let pcm = vec![0.25f32; 4800];
        write_wav_stereo(&wav_path, &pcm).unwrap();

        let cache = AudioCache::new();
        assert_eq!(cache.cached_bytes(), 0);
        let decoded = cache.get_or_decode(&wav_path).unwrap();
        assert!(cache.cached_bytes() > 0);

        let clean_item = SoundItem::default();
        let shared_pcm = resolve_playback_pcm(&decoded, &clean_item, false, -14.0);
        assert!(Arc::ptr_eq(&decoded.pcm, &shared_pcm));

        let mut mod_item = SoundItem::default();
        mod_item.volume_pct = 80;
        let modified_pcm = resolve_playback_pcm(&decoded, &mod_item, false, -14.0);
        assert!(!Arc::ptr_eq(&decoded.pcm, &modified_pcm));

        cache.remove(&wav_path);
        assert_eq!(cache.cached_bytes(), 0);

        let _ = cache.get_or_decode(&wav_path).unwrap();
        assert!(cache.cached_bytes() > 0);
        cache.clear();
        assert_eq!(cache.cached_bytes(), 0);

        let mut buf = Vec::with_capacity(4096);
        let init_cap = buf.capacity();
        resample_stereo_linear_into(&pcm[..400], 44_100, TARGET_SAMPLE_RATE, &mut buf);
        assert!(!buf.is_empty());
        assert_eq!(buf.capacity(), init_cap);

        let _ = fs::remove_dir_all(&dir);
    }
}
