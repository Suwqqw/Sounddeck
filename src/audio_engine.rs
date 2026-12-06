use crate::audio_decode::{
    measure_loudness, resample_stereo_linear_into, resolve_playback_pcm, write_wav_stereo,
    AudioCache, TARGET_CHANNELS, TARGET_SAMPLE_RATE,
};
use crate::model::{AppSettings, PlayMode, SoundItem};
use chrono::Local;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_POLYPHONY: usize = 16;

#[derive(Debug, Clone)]
pub struct AudioDeviceInfo {
    pub name: String,
    pub is_output: bool,
    pub is_input: bool,
    pub is_virtual: bool,
    pub is_default: bool,
}

#[derive(Debug, Clone)]
pub struct ActiveVoiceInfo {
    pub sound_id: String,
    pub title: String,
    pub position_sec: f32,
    pub duration_sec: f32,
    pub paused: bool,
}

#[derive(Debug, Clone, Default)]
pub struct VirtualCableStatus {
    pub virtual_render: Option<String>,
    pub virtual_capture: Option<String>,
    pub hardware_mic: Option<String>,
}

pub fn is_virtual_audio_name(name: &str) -> bool {
    let low = name.to_lowercase();
    low.contains("cable")
        || low.contains("vb-audio")
        || low.contains("voicemeeter")
        || low.contains("virtual")
        || low.contains("стерео микшер")
        || low.contains("stereo mix")
        || low.contains("sonar")
}

#[derive(Debug, Clone)]
pub struct EngineSnapshot {
    pub active_voices: Vec<ActiveVoiceInfo>,
    pub meter_primary: f32,
    pub meter_secondary: f32,
    pub meter_mic: f32,
    pub secondary_active: bool,
    pub secondary_name: String,
    pub mic_passthrough_active: bool,
    pub recording_active: bool,
    pub recording_elapsed: f32,
    pub voice_test_active: bool,
    pub voice_test_progress: f32,
    pub voice_test_result_db: Option<f32>,
    pub warnings: Vec<String>,
}

struct ActiveVoice {
    voice_id: u64,
    sound_id: String,
    title: String,
    pcm: Arc<Vec<f32>>,
    pos_primary: f64,
    pos_secondary: f64,
    loop_play: bool,
    paused: bool,
    done_primary: bool,
    done_secondary: bool,
    triggered_by_hotkey: bool,
}

#[derive(Clone)]
struct LiveParams {
    play_mode: PlayMode,
    primary_volume: u16,
    secondary_volume: u16,
    primary_muted: bool,
    secondary_muted: bool,
    mic_passthrough: bool,
    mic_volume: u16,
    mic_gate_db: f32,
    duck_mic: bool,
    has_secondary: bool,
    has_primary: bool,
}

struct MicRing {
    buf: Vec<f32>,
    cap_frames: usize,
    write_frame: usize,
    avail_frames: usize,
}

impl MicRing {
    fn new(cap_frames: usize) -> Self {
        Self {
            buf: vec![0.0; cap_frames * TARGET_CHANNELS],
            cap_frames,
            write_frame: 0,
            avail_frames: 0,
        }
    }

    fn clear(&mut self) {
        self.write_frame = 0;
        self.avail_frames = 0;
    }

    fn push_stereo(&mut self, stereo: &[f32]) {
        let frames = stereo.len() / TARGET_CHANNELS;
        if frames == 0 {
            return;
        }
        for i in 0..frames {
            let idx = self.write_frame * TARGET_CHANNELS;
            self.buf[idx] = stereo[i * 2];
            self.buf[idx + 1] = stereo[i * 2 + 1];
            self.write_frame = (self.write_frame + 1) % self.cap_frames;
        }
        self.avail_frames = (self.avail_frames + frames).min(self.cap_frames);
        let max_latency = (TARGET_SAMPLE_RATE as usize * 90) / 1000;
        if self.avail_frames > max_latency {
            self.avail_frames = max_latency;
        }
    }

    fn pop_stereo(&mut self, frames: usize, out: &mut [f32]) {
        out.fill(0.0);
        let take = frames.min(self.avail_frames);
        if take == 0 {
            return;
        }
        let read_start = (self.write_frame + self.cap_frames - self.avail_frames) % self.cap_frames;
        for i in 0..take {
            let src = ((read_start + i) % self.cap_frames) * TARGET_CHANNELS;
            out[i * 2] = self.buf[src];
            out[i * 2 + 1] = self.buf[src + 1];
        }
        self.avail_frames -= take;
    }
}

struct RecordingBuffer {
    active: bool,
    chunks: VecDeque<f32>,
    started_at: Instant,
    beep_samples_left: usize,
}

struct VoiceTestState {
    active: bool,
    started_at: Instant,
    samples: Vec<f32>,
    last_result_db: Option<f32>,
}

struct SharedAudio {
    voices: Mutex<Vec<ActiveVoice>>,
    held_voices: Mutex<Vec<(String, u64)>>,
    next_voice_id: AtomicU32,
    params: Mutex<LiveParams>,
    mic_ring: Mutex<MicRing>,
    recording: Mutex<RecordingBuffer>,
    voice_test: Mutex<VoiceTestState>,
    meter_primary: AtomicU32,
    meter_secondary: AtomicU32,
    meter_mic: AtomicU32,
    secondary_name: Mutex<String>,
    mic_active: AtomicBool,
    warnings: Mutex<Vec<String>>,
    rec_beep_pcm: Mutex<Vec<f32>>,
    rec_beep_pos: AtomicU32,
    rec_beep_active: AtomicBool,
}

impl SharedAudio {
    fn new() -> Self {
        // Short 880 Hz cue tone (70 ms) for optional recording cue.
        let beep_len = (TARGET_SAMPLE_RATE as f32 * 0.07) as usize;
        let mut beep = Vec::with_capacity(beep_len * 2);
        for i in 0..beep_len {
            let t = i as f32 / TARGET_SAMPLE_RATE as f32;
            let env = (1.0 - (i as f32 / beep_len as f32)).min(i as f32 / 120.0);
            let s = 0.22 * env * (2.0 * std::f32::consts::PI * 880.0 * t).sin();
            beep.push(s);
            beep.push(s);
        }

        Self {
            voices: Mutex::new(Vec::new()),
            held_voices: Mutex::new(Vec::new()),
            next_voice_id: AtomicU32::new(1),
            params: Mutex::new(LiveParams {
                play_mode: PlayMode::SpeakersAndMic,
                primary_volume: 100,
                secondary_volume: 100,
                primary_muted: false,
                secondary_muted: false,
                mic_passthrough: false,
                mic_volume: 100,
                mic_gate_db: -50.0,
                duck_mic: false,
                has_secondary: false,
                has_primary: false,
            }),
            mic_ring: Mutex::new(MicRing::new(TARGET_SAMPLE_RATE as usize / 4)),
            recording: Mutex::new(RecordingBuffer {
                active: false,
                chunks: VecDeque::new(),
                started_at: Instant::now(),
                beep_samples_left: 0,
            }),
            voice_test: Mutex::new(VoiceTestState {
                active: false,
                started_at: Instant::now(),
                samples: Vec::new(),
                last_result_db: None,
            }),
            meter_primary: AtomicU32::new(0),
            meter_secondary: AtomicU32::new(0),
            meter_mic: AtomicU32::new(0),
            secondary_name: Mutex::new(String::new()),
            mic_active: AtomicBool::new(false),
            warnings: Mutex::new(Vec::new()),
            rec_beep_pcm: Mutex::new(beep),
            rec_beep_pos: AtomicU32::new(0),
            rec_beep_active: AtomicBool::new(false),
        }
    }
}

enum StreamCmd {
    Reconfigure {
        primary: String,
        secondary: String,
        mic: String,
        mic_passthrough: bool,
    },
    StartRec {
        device_name: String,
        loopback: bool,
        beep: bool,
    },
    StopRec {
        reply: mpsc::Sender<Result<Vec<f32>, String>>,
    },
    StartVoiceTest {
        mic_device: String,
    },
    StopVoiceTest,
    Shutdown,
}

pub struct AudioEngine {
    shared: Arc<SharedAudio>,
    cache: Arc<AudioCache>,
    cmd_tx: mpsc::Sender<StreamCmd>,
}

impl AudioEngine {
    pub fn new(cache: Arc<AudioCache>, settings: &AppSettings) -> Self {
        let shared = Arc::new(SharedAudio::new());
        let (cmd_tx, cmd_rx) = mpsc::channel::<StreamCmd>();

        let shared_thread = Arc::clone(&shared);
        std::thread::spawn(move || audio_manager_loop(shared_thread, cmd_rx));

        let engine = Self {
            shared,
            cache,
            cmd_tx,
        };
        engine.sync_settings(settings, true);
        engine
    }

    pub fn list_devices() -> Vec<AudioDeviceInfo> {
        let host = cpal::default_host();
        let default_out_name = host
            .default_output_device()
            .and_then(|d| d.name().ok())
            .unwrap_or_default();
        let default_in_name = host
            .default_input_device()
            .and_then(|d| d.name().ok())
            .unwrap_or_default();

        let mut map: std::collections::BTreeMap<String, AudioDeviceInfo> =
            std::collections::BTreeMap::new();

        if let Ok(outs) = host.output_devices() {
            for d in outs {
                if let Ok(name) = d.name() {
                    let is_virtual = is_virtual_audio_name(&name);
                    let entry = map.entry(name.clone()).or_insert(AudioDeviceInfo {
                        name: name.clone(),
                        is_output: false,
                        is_input: false,
                        is_virtual,
                        is_default: false,
                    });
                    entry.is_output = true;
                    if name == default_out_name {
                        entry.is_default = true;
                    }
                }
            }
        }

        if let Ok(ins) = host.input_devices() {
            for d in ins {
                if let Ok(name) = d.name() {
                    let is_virtual = is_virtual_audio_name(&name);
                    let entry = map.entry(name.clone()).or_insert(AudioDeviceInfo {
                        name: name.clone(),
                        is_output: false,
                        is_input: false,
                        is_virtual,
                        is_default: false,
                    });
                    entry.is_input = true;
                    if name == default_in_name {
                        entry.is_default = true;
                    }
                }
            }
        }

        map.into_values().collect()
    }

    pub fn detect_virtual_cable() -> VirtualCableStatus {
        let host = cpal::default_host();
        let default_in = host
            .default_input_device()
            .and_then(|d| d.name().ok())
            .unwrap_or_default();

        let mut virtual_render = None;
        if let Ok(outs) = host.output_devices() {
            for d in outs {
                if let Ok(name) = d.name() {
                    let low = name.to_lowercase();
                    if low.contains("cable input")
                        || low.contains("voicemeeter input")
                        || (low.contains("virtual") && low.contains("cable"))
                    {
                        virtual_render = Some(name);
                        break;
                    }
                }
            }
        }

        let mut virtual_capture = None;
        let mut fallback_hw_mic = None;
        let mut default_hw_mic = None;
        if let Ok(ins) = host.input_devices() {
            for d in ins {
                if let Ok(name) = d.name() {
                    let low = name.to_lowercase();
                    if virtual_capture.is_none()
                        && (low.contains("cable output")
                            || low.contains("voicemeeter output")
                            || (low.contains("virtual") && low.contains("cable")))
                    {
                        virtual_capture = Some(name.clone());
                    }
                    if !is_virtual_audio_name(&name) {
                        if name == default_in {
                            default_hw_mic = Some(name.clone());
                        }
                        if fallback_hw_mic.is_none() {
                            fallback_hw_mic = Some(name);
                        }
                    }
                }
            }
        }

        VirtualCableStatus {
            virtual_render,
            virtual_capture,
            hardware_mic: default_hw_mic.or(fallback_hw_mic),
        }
    }

    pub fn sync_settings(&self, s: &AppSettings, reopen_streams: bool) {
        {
            let mut p = self.shared.params.lock().unwrap();
            p.play_mode = s.play_mode;
            p.primary_volume = s.primary_volume;
            p.secondary_volume = s.secondary_volume;
            p.primary_muted = s.primary_muted;
            p.secondary_muted = s.secondary_muted;
            p.mic_passthrough = s.mic_passthrough;
            p.mic_volume = s.mic_volume;
            p.mic_gate_db = s.mic_gate_db;
            p.duck_mic = s.duck_mic;
        }
        if reopen_streams {
            let _ = self.cmd_tx.send(StreamCmd::Reconfigure {
                primary: s.primary_device.clone(),
                secondary: s.secondary_device.clone(),
                mic: s.mic_device.clone(),
                mic_passthrough: s.mic_passthrough,
            });
        }
    }

    pub fn play_sound(
        &self,
        item: &SoundItem,
        settings: &AppSettings,
        hold_mode: bool,
        triggered_by_hotkey: bool,
        offset_sec: f32,
    ) -> Result<(), String> {
        let (has_primary, has_secondary) = {
            let p = self.shared.params.lock().unwrap();
            (p.has_primary, p.has_secondary)
        };
        if !has_primary && !has_secondary {
            return Err("Нет активного устройства вывода".to_string());
        }

        let path = Path::new(&item.path);
        let decoded = self.cache.get_or_decode(path)?;
        let pcm = resolve_playback_pcm(
            &decoded,
            item,
            settings.auto_normalize_all,
            settings.normalize_target_db,
        );
        if pcm.is_empty() {
            return Err("Аудиофрагмент пуст".to_string());
        }

        let start_frame = ((offset_sec.max(0.0) * TARGET_SAMPLE_RATE as f32).round() as usize)
            .min((pcm.len() / 2).saturating_sub(1));
        let vid = self.shared.next_voice_id.fetch_add(1, Ordering::Relaxed) as u64;
        let voice = ActiveVoice {
            voice_id: vid,
            sound_id: item.id.clone(),
            title: item.title.clone(),
            pcm,
            pos_primary: start_frame as f64,
            pos_secondary: start_frame as f64,
            loop_play: item.loop_play,
            paused: false,
            done_primary: false,
            done_secondary: false,
            triggered_by_hotkey,
        };

        let mut voices = self.shared.voices.lock().unwrap();
        let mut held = self.shared.held_voices.lock().unwrap();
        if !settings.overlap_mode {
            voices.clear();
            held.clear();
        } else if voices.len() >= MAX_POLYPHONY {
            let evict = voices.len() + 1 - MAX_POLYPHONY;
            voices.drain(..evict);
            held.retain(|(_, id)| voices.iter().any(|v| v.voice_id == *id));
        }
        voices.push(voice);
        if hold_mode {
            held.push((item.id.clone(), vid));
        }
        Ok(())
    }

    pub fn stop_held_sound(&self, sound_id: &str) {
        let mut voices = self.shared.voices.lock().unwrap();
        let mut held = self.shared.held_voices.lock().unwrap();
        let mut stop_ids = Vec::new();
        held.retain(|(sid, vid)| {
            if sid == sound_id {
                stop_ids.push(*vid);
                false
            } else {
                true
            }
        });
        if !stop_ids.is_empty() {
            voices.retain(|v| !stop_ids.contains(&v.voice_id));
        }
    }

    pub fn stop_all(&self) {
        self.shared.voices.lock().unwrap().clear();
        self.shared.held_voices.lock().unwrap().clear();
    }

    pub fn toggle_pause(&self) -> bool {
        let mut voices = self.shared.voices.lock().unwrap();
        if voices.is_empty() {
            return false;
        }
        let target = !voices.iter().any(|v| v.paused);
        for v in voices.iter_mut() {
            v.paused = target;
        }
        target
    }

    pub fn seek(&self, sec: f32) {
        let mut voices = self.shared.voices.lock().unwrap();
        if let Some(last) = voices.last_mut() {
            let max_frame = (last.pcm.len() / 2).saturating_sub(1) as f64;
            let pos = ((sec.max(0.0) * TARGET_SAMPLE_RATE as f32) as f64).min(max_frame);
            last.pos_primary = pos;
            last.pos_secondary = pos;
            last.done_primary = false;
            last.done_secondary = false;
        }
    }

    pub fn start_recording(&self, device_name: String, loopback: bool, beep: bool) {
        let _ = self.cmd_tx.send(StreamCmd::StartRec {
            device_name,
            loopback,
            beep,
        });
    }

    pub fn stop_recording_to_dir(&self, recordings_dir: &Path) -> Result<PathBuf, String> {
        let (tx, rx) = mpsc::channel();
        self.cmd_tx
            .send(StreamCmd::StopRec { reply: tx })
            .map_err(|e| e.to_string())?;
        let pcm = rx
            .recv_timeout(Duration::from_secs(3))
            .map_err(|_| "Таймаут сохранения записи".to_string())??;
        if pcm.is_empty() {
            return Err("Запись пуста".to_string());
        }
        let stamp = Local::now().format("%Y%m%d_%H%M%S").to_string();
        let out_path = recordings_dir.join(format!("rec_{stamp}.wav"));
        write_wav_stereo(&out_path, &pcm)?;
        Ok(out_path)
    }

    pub fn start_voice_test(&self, mic_device: String) {
        let _ = self.cmd_tx.send(StreamCmd::StartVoiceTest { mic_device });
    }

    pub fn ptt_voice_active(&self, only_hotkey: bool) -> bool {
        let voices = self.shared.voices.lock().unwrap();
        if only_hotkey {
            voices.iter().any(|v| v.triggered_by_hotkey)
        } else {
            !voices.is_empty()
        }
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        let active_voices = {
            let voices = self.shared.voices.lock().unwrap();
            if let Ok(mut held) = self.shared.held_voices.try_lock() {
                held.retain(|(_, id)| voices.iter().any(|v| v.voice_id == *id));
            }
            voices
                .iter()
                .map(|v| {
                    let dur = (v.pcm.len() / 2) as f32 / TARGET_SAMPLE_RATE as f32;
                    let pos = (v.pos_primary as f32 / TARGET_SAMPLE_RATE as f32).min(dur);
                    ActiveVoiceInfo {
                        sound_id: v.sound_id.clone(),
                        title: v.title.clone(),
                        position_sec: pos,
                        duration_sec: dur,
                        paused: v.paused,
                    }
                })
                .collect::<Vec<_>>()
        };

        let mp = f32::from_bits(self.shared.meter_primary.load(Ordering::Relaxed));
        let ms = f32::from_bits(self.shared.meter_secondary.load(Ordering::Relaxed));
        let mm = f32::from_bits(self.shared.meter_mic.load(Ordering::Relaxed));

        let (rec_active, rec_elapsed) = {
            let r = self.shared.recording.lock().unwrap();
            (
                r.active,
                if r.active {
                    r.started_at.elapsed().as_secs_f32()
                } else {
                    0.0
                },
            )
        };

        let (vt_active, vt_progress, vt_result, vt_just_finished) = {
            let mut vt = self.shared.voice_test.lock().unwrap();
            let mut finished = false;
            if vt.active {
                let elapsed = vt.started_at.elapsed().as_secs_f32();
                if elapsed >= 3.0 {
                    vt.active = false;
                    let recorded = std::mem::take(&mut vt.samples);
                    vt.last_result_db = Some(compute_speech_rms_db(&recorded));
                    finished = true;
                }
            }
            let prog = if vt.active {
                (vt.started_at.elapsed().as_secs_f32() / 3.0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            (vt.active, prog, vt.last_result_db, finished)
        };
        if vt_just_finished {
            let _ = self.cmd_tx.send(StreamCmd::StopVoiceTest);
        }

        let warnings = self.shared.warnings.lock().unwrap().clone();
        let secondary_name = self.shared.secondary_name.lock().unwrap().clone();
        let secondary_active = self.shared.params.lock().unwrap().has_secondary;
        let mic_passthrough_active = self.shared.mic_active.load(Ordering::Relaxed);

        EngineSnapshot {
            active_voices,
            meter_primary: if mp.is_finite() { mp } else { 0.0 },
            meter_secondary: if ms.is_finite() { ms } else { 0.0 },
            meter_mic: if mm.is_finite() { mm } else { 0.0 },
            secondary_active,
            secondary_name,
            mic_passthrough_active,
            recording_active: rec_active,
            recording_elapsed: rec_elapsed,
            voice_test_active: vt_active,
            voice_test_progress: vt_progress,
            voice_test_result_db: vt_result,
            warnings,
        }
    }

    pub fn shutdown(&self) {
        self.stop_all();
        let _ = self.cmd_tx.send(StreamCmd::Shutdown);
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn compute_speech_rms_db(stereo: &[f32]) -> f32 {
    if stereo.is_empty() {
        return -18.0;
    }
    let frame_size = (TARGET_SAMPLE_RATE as usize / 20) * 2; // 50ms windows
    let mut loud_frames = Vec::new();
    for chunk in stereo.chunks(frame_size) {
        let (rms_db, _) = measure_loudness(chunk);
        if rms_db > -52.0 {
            loud_frames.push(rms_db);
        }
    }
    if loud_frames.is_empty() {
        return -18.0;
    }
    loud_frames.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p75 = loud_frames[(loud_frames.len() * 3) / 4];
    p75.clamp(-30.0, -6.0)
}

fn find_device(name: &str, want_output: bool) -> Option<Device> {
    let host = cpal::default_host();
    if name.is_empty() {
        return if want_output {
            host.default_output_device()
        } else {
            host.default_input_device()
        };
    }
    if want_output {
        host.output_devices()
            .ok()?
            .find(|d| d.name().ok().as_deref() == Some(name))
    } else {
        host.input_devices()
            .ok()?
            .find(|d| d.name().ok().as_deref() == Some(name))
    }
}

fn audio_manager_loop(shared: Arc<SharedAudio>, rx: mpsc::Receiver<StreamCmd>) {
    let mut _primary_stream: Option<Stream> = None;
    let mut _secondary_stream: Option<Stream> = None;
    let mut _mic_stream: Option<Stream> = None;
    let mut _rec_stream: Option<Stream> = None;
    let mut _vt_stream: Option<Stream> = None;

    while let Ok(cmd) = rx.recv() {
        match cmd {
            StreamCmd::Reconfigure {
                primary,
                secondary,
                mic,
                mic_passthrough,
            } => {
                _primary_stream = None;
                _secondary_stream = None;
                _mic_stream = None;
                shared.mic_ring.lock().unwrap().clear();

                let mut warns = Vec::new();
                let mut has_primary = false;
                let mut has_secondary = false;
                let mut active_sec_name = String::new();
                let mut mic_stream_ok = false;

                if let Some(dev) = find_device(&primary, true) {
                    match open_output_stream(&dev, Arc::clone(&shared), true) {
                        Ok(s) => {
                            let _ = s.play();
                            _primary_stream = Some(s);
                            has_primary = true;
                        }
                        Err(e) => warns.push(format!("Основной выход недоступен: {e}")),
                    }
                } else {
                    warns.push("Основное устройство вывода не найдено".to_string());
                }

                let vc_status = AudioEngine::detect_virtual_cable();
                let effective_sec = if !secondary.is_empty() {
                    secondary
                } else {
                    vc_status.virtual_render.clone().unwrap_or_default()
                };

                if !effective_sec.is_empty() {
                    let p_name = find_device(&primary, true)
                        .and_then(|d| d.name().ok())
                        .unwrap_or_default();
                    if effective_sec == p_name && !p_name.is_empty() {
                        warns.push("Второй выход совпадает с основным: трансляция отключена во избежание эха.".to_string());
                    } else if let Some(dev) = find_device(&effective_sec, true) {
                        match open_output_stream(&dev, Arc::clone(&shared), false) {
                            Ok(s) => {
                                let _ = s.play();
                                _secondary_stream = Some(s);
                                has_secondary = true;
                                active_sec_name = dev.name().unwrap_or(effective_sec);
                            }
                            Err(e) => warns.push(format!("Второй выход недоступен: {e}")),
                        }
                    }
                }

                let use_mic_pass = mic_passthrough || (!has_secondary && vc_status.virtual_render.is_some());
                if use_mic_pass && has_secondary {
                    // Prevent feedback loop when Windows default recording is set to CABLE Output.
                    let resolved_mic_dev = if mic.is_empty() {
                        vc_status
                            .hardware_mic
                            .as_deref()
                            .and_then(|hw| find_device(hw, false))
                            .or_else(|| find_device("", false))
                    } else {
                        find_device(&mic, false)
                    };
                    if let Some(dev) = resolved_mic_dev {
                        let dname = dev.name().unwrap_or_default();
                        if is_virtual_audio_name(&dname) && mic.is_empty() {
                            warns.push("Для микрофона выбран виртуальный кабель — выберите физический микрофон во избежание эха.".to_string());
                        } else {
                            match open_mic_stream(&dev, Arc::clone(&shared), MicTarget::Passthrough) {
                                Ok(s) => {
                                    let _ = s.play();
                                    _mic_stream = Some(s);
                                    mic_stream_ok = true;
                                }
                                Err(e) => warns.push(format!("Не удалось открыть микрофон: {e}")),
                            }
                        }
                    }
                }

                {
                    let mut p = shared.params.lock().unwrap();
                    p.has_primary = has_primary;
                    p.has_secondary = has_secondary;
                }
                *shared.secondary_name.lock().unwrap() = active_sec_name;
                shared.mic_active.store(mic_stream_ok, Ordering::Relaxed);
                *shared.warnings.lock().unwrap() = warns;
            }
            StreamCmd::StartRec {
                device_name,
                loopback,
                beep,
            } => {
                _rec_stream = None;
                {
                    let mut r = shared.recording.lock().unwrap();
                    r.chunks = VecDeque::new();
                    r.started_at = Instant::now();
                    r.beep_samples_left = if beep {
                        (TARGET_SAMPLE_RATE as usize * 90) / 1000 * TARGET_CHANNELS
                    } else {
                        0
                    };
                    r.active = true;
                }
                if beep {
                    shared.rec_beep_pos.store(0, Ordering::Relaxed);
                    shared.rec_beep_active.store(true, Ordering::Release);
                }

                let dev_opt = if loopback {
                    find_device(&device_name, true)
                } else {
                    find_device(&device_name, false)
                };
                if let Some(dev) = dev_opt {
                    if let Ok(s) = open_mic_stream(&dev, Arc::clone(&shared), MicTarget::Recording(loopback)) {
                        let _ = s.play();
                        _rec_stream = Some(s);
                    } else {
                        shared.recording.lock().unwrap().active = false;
                    }
                } else {
                    shared.recording.lock().unwrap().active = false;
                }
            }
            StreamCmd::StopRec { reply } => {
                _rec_stream = None;
                let mut r = shared.recording.lock().unwrap();
                r.active = false;
                let chunks = std::mem::take(&mut r.chunks);
                let data: Vec<f32> = chunks.into_iter().collect();
                let _ = reply.send(Ok(data));
            }
            StreamCmd::StartVoiceTest { mic_device } => {
                _vt_stream = None;
                {
                    let mut vt = shared.voice_test.lock().unwrap();
                    vt.samples = Vec::new();
                    vt.last_result_db = None;
                    vt.started_at = Instant::now();
                    vt.active = true;
                }
                if let Some(dev) = find_device(&mic_device, false) {
                    if let Ok(s) = open_mic_stream(&dev, Arc::clone(&shared), MicTarget::VoiceTest) {
                        let _ = s.play();
                        _vt_stream = Some(s);
                    } else {
                        shared.voice_test.lock().unwrap().active = false;
                    }
                } else {
                    shared.voice_test.lock().unwrap().active = false;
                }
            }
            StreamCmd::StopVoiceTest => {
                _vt_stream = None;
                let mut vt = shared.voice_test.lock().unwrap();
                vt.active = false;
                vt.samples = Vec::new();
            }
            StreamCmd::Shutdown => {
                _primary_stream = None;
                _secondary_stream = None;
                _mic_stream = None;
                _rec_stream = None;
                _vt_stream = None;
                break;
            }
        }
    }
}

#[derive(Clone, Copy)]
enum MicTarget {
    Passthrough,
    Recording(bool),
    VoiceTest,
}

fn open_output_stream(
    dev: &Device,
    shared: Arc<SharedAudio>,
    is_primary: bool,
) -> Result<Stream, String> {
    let default_cfg = dev.default_output_config().map_err(|e| e.to_string())?;
    let sample_format = default_cfg.sample_format();
    let cfg: StreamConfig = default_cfg.into();

    match sample_format {
        SampleFormat::F32 => build_out_typed::<f32>(dev, &cfg, shared, is_primary),
        SampleFormat::I16 => build_out_typed::<i16>(dev, &cfg, shared, is_primary),
        SampleFormat::U16 => build_out_typed::<u16>(dev, &cfg, shared, is_primary),
        other => Err(format!("Формат вывода {other:?} не поддерживается")),
    }
}

fn build_out_typed<T>(
    dev: &Device,
    cfg: &StreamConfig,
    shared: Arc<SharedAudio>,
    is_primary: bool,
) -> Result<Stream, String>
where
    T: SizedSample + cpal::FromSample<f32>,
{
    let out_sr = cfg.sample_rate.0;
    let out_ch = cfg.channels as usize;
    let mut mix: Vec<f32> = Vec::with_capacity(2048 * TARGET_CHANNELS);
    let mut mic_raw: Vec<f32> = Vec::with_capacity(2048 * TARGET_CHANNELS);
    let mut mic_buf: Vec<f32> = Vec::with_capacity(2048 * TARGET_CHANNELS);

    dev.build_output_stream(
        cfg,
        move |data: &mut [T], _| {
            let frames = data.len() / out_ch.max(1);
            mix.clear();
            mix.resize(frames * TARGET_CHANNELS, 0.0);
            let p = shared.params.lock().unwrap().clone();

            let route_enabled = if is_primary {
                p.play_mode.targets_speakers()
            } else {
                p.play_mode.targets_mic()
            };

            let mut any_playing = false;
            {
                let mut voices = shared.voices.lock().unwrap();
                for v in voices.iter_mut() {
                    if !v.paused {
                        let done = if is_primary {
                            v.done_primary
                        } else {
                            v.done_secondary
                        };
                        if !done {
                            any_playing = true;
                        }
                    }
                    pull_voice_stereo(v, is_primary, frames, out_sr, &mut mix, route_enabled);
                }
                voices.retain(|v| {
                    let dp = v.done_primary || !p.has_primary;
                    let ds = v.done_secondary || !p.has_secondary;
                    !(dp && ds)
                });
            }

            let vol = if is_primary {
                if p.primary_muted { 0.0 } else { p.primary_volume as f32 / 100.0 }
            } else {
                if p.secondary_muted { 0.0 } else { p.secondary_volume as f32 / 100.0 }
            };
            for s in &mut mix {
                *s *= vol;
            }

            // Add recording cue beep only to primary headphones output.
            if is_primary && shared.rec_beep_active.load(Ordering::Relaxed) {
                let beep = shared.rec_beep_pcm.lock().unwrap();
                let mut bpos = shared.rec_beep_pos.load(Ordering::Relaxed) as usize;
                for i in 0..frames {
                    if bpos + 1 < beep.len() {
                        mix[i * 2] += beep[bpos];
                        mix[i * 2 + 1] += beep[bpos + 1];
                        bpos += 2;
                    } else {
                        shared.rec_beep_active.store(false, Ordering::Release);
                        break;
                    }
                }
                shared.rec_beep_pos.store(bpos as u32, Ordering::Relaxed);
            }

            if !is_primary && p.mic_passthrough {
                if out_sr == TARGET_SAMPLE_RATE {
                    mic_buf.clear();
                    mic_buf.resize(frames * TARGET_CHANNELS, 0.0);
                    {
                        let mut ring = shared.mic_ring.lock().unwrap();
                        ring.pop_stereo(frames, &mut mic_buf);
                    }
                } else {
                    let src_frames = ((frames as f64) * (TARGET_SAMPLE_RATE as f64) / (out_sr as f64))
                        .round()
                        .max(1.0) as usize;
                    mic_raw.clear();
                    mic_raw.resize(src_frames * TARGET_CHANNELS, 0.0);
                    {
                        let mut ring = shared.mic_ring.lock().unwrap();
                        ring.pop_stereo(src_frames, &mut mic_raw);
                    }
                    resample_stereo_linear_into(&mic_raw, TARGET_SAMPLE_RATE, out_sr, &mut mic_buf);
                    mic_buf.resize(frames * TARGET_CHANNELS, 0.0);
                }
                if p.duck_mic && any_playing && route_enabled {
                    for s in &mut mic_buf {
                        *s *= 0.22;
                    }
                }
                for (m, &mc) in mix.iter_mut().zip(mic_buf.iter()) {
                    *m += mc;
                }
            }

            let mut sum_sq = 0.0f32;
            for s in &mut mix {
                *s = s.clamp(-1.0, 1.0);
                sum_sq += *s * *s;
            }
            let rms = if mix.is_empty() {
                0.0
            } else {
                (sum_sq / mix.len() as f32).sqrt()
            };
            let db = if rms > 1e-6 { 20.0 * rms.log10() } else { -90.0 };
            let meter = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
            if is_primary {
                shared.meter_primary.store(meter.to_bits(), Ordering::Relaxed);
            } else {
                shared.meter_secondary.store(meter.to_bits(), Ordering::Relaxed);
            }

            for f in 0..frames {
                let l = mix[f * 2];
                let r = mix[f * 2 + 1];
                if out_ch == 1 {
                    data[f] = T::from_sample((l + r) * 0.5);
                } else {
                    for c in 0..out_ch {
                        let val = if c == 0 { l } else if c == 1 { r } else { 0.0 };
                        data[f * out_ch + c] = T::from_sample(val);
                    }
                }
            }
        },
        |_| {},
        None,
    )
    .map_err(|e| e.to_string())
}

fn pull_voice_stereo(
    v: &mut ActiveVoice,
    is_primary: bool,
    out_frames: usize,
    stream_sr: u32,
    mix: &mut [f32],
    audible: bool,
) {
    let total = v.pcm.len() / TARGET_CHANNELS;
    if total == 0 || v.paused {
        return;
    }

    let ratio = TARGET_SAMPLE_RATE as f64 / stream_sr as f64;
    let mut pos = if is_primary {
        v.pos_primary
    } else {
        v.pos_secondary
    };
    let mut done = if is_primary {
        v.done_primary
    } else {
        v.done_secondary
    };

    if done {
        return;
    }

    for f in 0..out_frames {
        if !v.loop_play && pos >= total as f64 {
            done = true;
            break;
        }
        let wrapped = if v.loop_play {
            pos.rem_euclid(total as f64)
        } else {
            pos
        };
        let i0 = (wrapped.floor() as usize).min(total - 1);
        let i1 = if v.loop_play {
            (i0 + 1) % total
        } else {
            (i0 + 1).min(total - 1)
        };
        let frac = (wrapped - i0 as f64) as f32;
        if audible {
            let l = v.pcm[i0 * 2] * (1.0 - frac) + v.pcm[i1 * 2] * frac;
            let r = v.pcm[i0 * 2 + 1] * (1.0 - frac) + v.pcm[i1 * 2 + 1] * frac;
            mix[f * 2] += l;
            mix[f * 2 + 1] += r;
        }
        pos += ratio;
    }

    if v.loop_play {
        pos = pos.rem_euclid(total as f64);
    } else if pos >= total as f64 {
        pos = total as f64;
        done = true;
    }

    if is_primary {
        v.pos_primary = pos;
        v.done_primary = done;
    } else {
        v.pos_secondary = pos;
        v.done_secondary = done;
    }
}

fn open_mic_stream(
    dev: &Device,
    shared: Arc<SharedAudio>,
    target: MicTarget,
) -> Result<Stream, String> {
    let is_loopback_output = matches!(target, MicTarget::Recording(true));
    let default_cfg = if is_loopback_output {
        dev.default_output_config().map_err(|e| e.to_string())?
    } else {
        dev.default_input_config().map_err(|e| e.to_string())?
    };
    let sample_format = default_cfg.sample_format();
    let cfg: StreamConfig = default_cfg.into();

    match sample_format {
        SampleFormat::F32 => build_in_typed::<f32>(dev, &cfg, shared, target),
        SampleFormat::I16 => build_in_typed::<i16>(dev, &cfg, shared, target),
        SampleFormat::U16 => build_in_typed::<u16>(dev, &cfg, shared, target),
        other => Err(format!("Формат входа {other:?} не поддерживается")),
    }
}

fn build_in_typed<T>(
    dev: &Device,
    cfg: &StreamConfig,
    shared: Arc<SharedAudio>,
    target: MicTarget,
) -> Result<Stream, String>
where
    T: SizedSample,
    f32: cpal::FromSample<T>,
{
    let in_sr = cfg.sample_rate.0;
    let in_ch = cfg.channels as usize;
    let mut raw_stereo: Vec<f32> = Vec::with_capacity(2048 * TARGET_CHANNELS);
    let mut stereo: Vec<f32> = Vec::with_capacity(2048 * TARGET_CHANNELS);

    dev.build_input_stream(
        cfg,
        move |data: &[T], _| {
            let frames = data.len() / in_ch.max(1);
            raw_stereo.clear();
            let needed = frames * TARGET_CHANNELS;
            if raw_stereo.capacity() < needed {
                raw_stereo.reserve(needed - raw_stereo.capacity());
            }
            for f in 0..frames {
                let l = f32::from_sample(data[f * in_ch]);
                let r = if in_ch >= 2 {
                    f32::from_sample(data[f * in_ch + 1])
                } else {
                    l
                };
                raw_stereo.push(l);
                raw_stereo.push(r);
            }

            resample_stereo_linear_into(&raw_stereo, in_sr, TARGET_SAMPLE_RATE, &mut stereo);
            let (rms_db, _) = measure_loudness(&stereo);
            let meter = ((rms_db + 60.0) / 60.0).clamp(0.0, 1.0);
            shared.meter_mic.store(meter.to_bits(), Ordering::Relaxed);

            match target {
                MicTarget::Passthrough => {
                    let p = shared.params.lock().unwrap().clone();
                    if rms_db < p.mic_gate_db {
                        stereo.fill(0.0);
                    } else {
                        let g = p.mic_volume as f32 / 100.0;
                        if (g - 1.0).abs() > 1e-4 {
                            for s in &mut stereo {
                                *s *= g;
                            }
                        }
                    }
                    shared.mic_ring.lock().unwrap().push_stereo(&stereo);
                }
                MicTarget::Recording(_) => {
                    let mut rec = shared.recording.lock().unwrap();
                    if rec.active {
                        // Max 5 minutes safety bound.
                        let max_samples = TARGET_SAMPLE_RATE as usize * 300 * TARGET_CHANNELS;
                        for &s in &stereo {
                            if rec.beep_samples_left > 0 {
                                rec.beep_samples_left -= 1;
                                continue;
                            }
                            if rec.chunks.len() < max_samples {
                                rec.chunks.push_back(s);
                            }
                        }
                    }
                }
                MicTarget::VoiceTest => {
                    let mut vt = shared.voice_test.lock().unwrap();
                    let max_vt_samples = TARGET_SAMPLE_RATE as usize * 4 * TARGET_CHANNELS;
                    if vt.active && vt.samples.len() < max_vt_samples {
                        let avail = max_vt_samples - vt.samples.len();
                        let take = stereo.len().min(avail);
                        vt.samples.extend_from_slice(&stereo[..take]);
                    }
                }
            }
        },
        |_| {},
        None,
    )
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_device_detection_filters_real_hardware() {
        assert!(is_virtual_audio_name("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(is_virtual_audio_name("VoiceMeeter Aux Input"));
        assert!(is_virtual_audio_name("Стерео микшер (Realtek(R) Audio)"));
        assert!(!is_virtual_audio_name("Headset Microphone (HyperX)"));
        assert!(!is_virtual_audio_name("Realtek High Definition Audio"));
    }

    #[test]
    fn mic_ring_wraps_and_clamps_latency() {
        let cap = (TARGET_SAMPLE_RATE as usize) / 4;
        let mut ring = MicRing::new(cap);
        let max_latency_frames = (TARGET_SAMPLE_RATE as usize * 90) / 1000;

        let push_chunk = vec![0.5f32; (max_latency_frames + 1000) * TARGET_CHANNELS];
        ring.push_stereo(&push_chunk);
        assert_eq!(ring.avail_frames, max_latency_frames);

        let mut out = vec![0.0f32; 512 * TARGET_CHANNELS];
        ring.pop_stereo(512, &mut out);
        assert!((out[0] - 0.5).abs() < 1e-6);
        assert_eq!(ring.avail_frames, max_latency_frames - 512);

        ring.clear();
        assert_eq!(ring.avail_frames, 0);
    }

    #[test]
    fn pull_voice_respects_pause_loop_and_audible() {
        let pcm = Arc::new(vec![0.4f32, -0.4, 0.8, -0.8]); // 2 stereo frames at 48kHz
        let mut v = ActiveVoice {
            voice_id: 1,
            sound_id: "s1".to_string(),
            title: "t".to_string(),
            pcm,
            pos_primary: 0.0,
            pos_secondary: 0.0,
            loop_play: false,
            paused: true,
            done_primary: false,
            done_secondary: false,
            triggered_by_hotkey: false,
        };

        let mut mix = vec![0.0f32; 4 * TARGET_CHANNELS];
        pull_voice_stereo(&mut v, true, 2, TARGET_SAMPLE_RATE, &mut mix, true);
        assert_eq!(v.pos_primary, 0.0);
        assert!(!v.done_primary);

        v.paused = false;
        pull_voice_stereo(&mut v, true, 3, TARGET_SAMPLE_RATE, &mut mix, true);
        assert!(v.done_primary);
        assert!((mix[0] - 0.4).abs() < 1e-5);
        assert!((mix[2] - 0.8).abs() < 1e-5);

        let mut silent_mix = vec![0.0f32; 3 * TARGET_CHANNELS];
        v.loop_play = true;
        pull_voice_stereo(&mut v, false, 3, TARGET_SAMPLE_RATE, &mut silent_mix, false);
        assert!(!v.done_secondary);
        assert!(silent_mix.iter().all(|&s| s == 0.0));
        assert!((v.pos_secondary - 1.0).abs() < 1e-6);
    }

    #[test]
    fn speech_rms_estimator_handles_silence_and_speech() {
        assert_eq!(compute_speech_rms_db(&[]), -18.0);
        let silence = vec![0.0f32; TARGET_SAMPLE_RATE as usize];
        assert_eq!(compute_speech_rms_db(&silence), -18.0);

        let loud = vec![0.25f32; TARGET_SAMPLE_RATE as usize];
        let db = compute_speech_rms_db(&loud);
        assert!((-30.0..=-6.0).contains(&db));
    }
}
