use chrono::Local;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, Event};
use quick_xml::{Reader, Writer};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    "mp3", "wav", "ogg", "flac", "m4a", "aac", "alac", "aiff", "aif", "opus", "wma", "webm",
];

pub const DEFAULT_CAT_COLORS: &[&str] = &[
    "#F07A2E", "#34B378", "#4B7BEC", "#D49A2A", "#D95375", "#8B74E8",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PlayMode {
    #[default]
    SpeakersAndMic,
    SpeakersOnly,
    MicOnly,
}

impl PlayMode {
    pub fn label(self) -> &'static str {
        match self {
            PlayMode::SpeakersAndMic => "Динамики и Микрофон",
            PlayMode::SpeakersOnly => "Только динамики",
            PlayMode::MicOnly => "Только микрофон",
        }
    }

    pub fn next(self) -> Self {
        match self {
            PlayMode::SpeakersAndMic => PlayMode::SpeakersOnly,
            PlayMode::SpeakersOnly => PlayMode::MicOnly,
            PlayMode::MicOnly => PlayMode::SpeakersAndMic,
        }
    }

    pub fn targets_speakers(self) -> bool {
        matches!(self, PlayMode::SpeakersAndMic | PlayMode::SpeakersOnly)
    }

    pub fn targets_mic(self) -> bool {
        matches!(self, PlayMode::SpeakersAndMic | PlayMode::MicOnly)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AutoKeyMode {
    #[default]
    HoldDuringPlay,
    TapBeforeAndAfter,
}

impl AutoKeyMode {
    pub fn label(self) -> &'static str {
        match self {
            AutoKeyMode::HoldDuringPlay => "Удерживать пока играет звук",
            AutoKeyMode::TapBeforeAndAfter => "Нажать до начала и после окончания",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SortColumn {
    #[default]
    Manual,
    Title,
    Category,
    Duration,
    Hotkey,
    PlayCount,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ViewMode {
    #[default]
    Table,
    Grid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Category {
    pub id: String,
    pub name: String,
    pub color: String,
    pub hotkey: String,
}

impl Default for Category {
    fn default() -> Self {
        Self {
            id: "general".to_string(),
            name: "Общие".to_string(),
            color: "#F07A2E".to_string(),
            hotkey: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundItem {
    pub id: String,
    pub title: String,
    pub path: String,
    pub category_id: String,
    pub hotkey: String,
    pub hotkey_hold: bool,
    pub volume_pct: u16,
    pub normalize: bool,
    pub measured_rms_db: f32,
    pub measured_peak_db: f32,
    pub trim_start: f32,
    pub trim_end: f32,
    pub fade_in_ms: u32,
    pub fade_out_ms: u32,
    pub speed: f32,
    pub loop_play: bool,
    pub color: String,
    pub play_count: u32,
    pub duration: f32,
    pub sample_rate: u32,
    pub channels: u16,
    pub format_name: String,
    pub file_size: u64,
    pub peaks: Vec<f32>,
    pub missing: bool,
}

impl Default for SoundItem {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            path: String::new(),
            category_id: "general".to_string(),
            hotkey: String::new(),
            hotkey_hold: false,
            volume_pct: 100,
            normalize: false,
            measured_rms_db: -24.0,
            measured_peak_db: -1.0,
            trim_start: 0.0,
            trim_end: 0.0,
            fade_in_ms: 0,
            fade_out_ms: 0,
            speed: 1.0,
            loop_play: false,
            color: String::new(),
            play_count: 0,
            duration: 0.0,
            sample_rate: 48000,
            channels: 2,
            format_name: String::new(),
            file_size: 0,
            peaks: Vec::new(),
            missing: false,
        }
    }
}

impl SoundItem {
    pub fn effective_duration(&self) -> f32 {
        let start = self.trim_start.max(0.0);
        let end = if self.trim_end > 0.0 {
            self.trim_end.min(self.duration)
        } else {
            self.duration
        };
        ((end - start).max(0.0)) / self.speed.clamp(0.5, 2.0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SpecialHotkeys {
    pub stop_all: String,
    pub pause_resume: String,
    pub play_next: String,
    pub play_prev: String,
    pub play_random: String,
    pub cycle_play_mode: String,
    pub toggle_hotkeys: String,
    pub toggle_auto_keys: String,
    pub toggle_record: String,
    pub volume_up: String,
    pub volume_down: String,
}

impl Default for SpecialHotkeys {
    fn default() -> Self {
        Self {
            stop_all: "Pause".to_string(),
            pause_resume: String::new(),
            play_next: String::new(),
            play_prev: String::new(),
            play_random: String::new(),
            cycle_play_mode: String::new(),
            toggle_hotkeys: String::new(),
            toggle_auto_keys: String::new(),
            toggle_record: String::new(),
            volume_up: String::new(),
            volume_down: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NumpadGridConfig {
    pub enabled: bool,
    pub modifier: String,
}

impl Default for NumpadGridConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            modifier: "Alt".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub primary_device: String,
    pub secondary_device: String,
    pub mic_device: String,
    pub rec_device: String,
    pub play_mode: PlayMode,
    pub primary_volume: u16,
    pub secondary_volume: u16,
    pub primary_muted: bool,
    pub secondary_muted: bool,
    pub mic_passthrough: bool,
    pub mic_volume: u16,
    pub mic_gate_db: f32,
    pub duck_mic: bool,
    pub auto_normalize_all: bool,
    pub normalize_target_db: f32,
    pub overlap_mode: bool,
    pub hotkeys_enabled: bool,
    pub auto_keys_enabled: bool,
    pub auto_key_binding: String,
    pub auto_key_mode: AutoKeyMode,
    pub auto_key_only_hotkey: bool,
    pub auto_key_only_mic_mode: bool,
    pub rec_beep_enabled: bool,
    pub minimize_to_tray: bool,
    pub dark_theme: bool,
    pub view_mode: ViewMode,
    pub special_hotkeys: SpecialHotkeys,
    pub numpad_grid: NumpadGridConfig,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            primary_device: String::new(),
            secondary_device: String::new(),
            mic_device: String::new(),
            rec_device: String::new(),
            play_mode: PlayMode::SpeakersAndMic,
            primary_volume: 100,
            secondary_volume: 100,
            primary_muted: false,
            secondary_muted: false,
            mic_passthrough: false,
            mic_volume: 100,
            mic_gate_db: -50.0,
            duck_mic: false,
            auto_normalize_all: false,
            normalize_target_db: -16.0,
            overlap_mode: false,
            hotkeys_enabled: true,
            auto_keys_enabled: false,
            auto_key_binding: String::new(),
            auto_key_mode: AutoKeyMode::HoldDuringPlay,
            auto_key_only_hotkey: false,
            auto_key_only_mic_mode: true,
            rec_beep_enabled: true,
            minimize_to_tray: true,
            dark_theme: true,
            view_mode: ViewMode::Table,
            special_hotkeys: SpecialHotkeys::default(),
            numpad_grid: NumpadGridConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct LibraryData {
    pub categories: Vec<Category>,
    pub sounds: Vec<SoundItem>,
    pub settings: AppSettings,
}

pub struct LibraryPaths {
    pub data_dir: PathBuf,
    pub backups_dir: PathBuf,
    pub recordings_dir: PathBuf,
    pub exports_dir: PathBuf,
    pub db_path: PathBuf,
}

impl LibraryPaths {
    pub fn resolve(base_dir: PathBuf) -> Self {
        let data_dir = base_dir.join("data");
        let backups_dir = data_dir.join("backups");
        let lib_dir = base_dir.join("library");
        let recordings_dir = lib_dir.join("recordings");
        let exports_dir = lib_dir.join("exports");
        let db_path = data_dir.join("library.json");
        for dir in [&data_dir, &backups_dir, &recordings_dir, &exports_dir] {
            let _ = fs::create_dir_all(dir);
        }
        Self {
            data_dir,
            backups_dir,
            recordings_dir,
            exports_dir,
            db_path,
        }
    }
}

pub fn new_short_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:x}", nanos & 0xFFFF_FFFF_FFFF)
}

pub fn is_supported_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| SUPPORTED_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

pub fn default_categories() -> Vec<Category> {
    vec![
        Category {
            id: "general".to_string(),
            name: "Общие".to_string(),
            color: "#F07A2E".to_string(),
            hotkey: String::new(),
        },
        Category {
            id: "reactions".to_string(),
            name: "Реакции".to_string(),
            color: "#34B378".to_string(),
            hotkey: String::new(),
        },
        Category {
            id: "effects".to_string(),
            name: "Эффекты".to_string(),
            color: "#4B7BEC".to_string(),
            hotkey: String::new(),
        },
    ]
}

pub fn load_library(paths: &LibraryPaths) -> LibraryData {
    if paths.db_path.is_file() {
        if let Ok(text) = fs::read_to_string(&paths.db_path) {
            if let Ok(mut data) = serde_json::from_str::<LibraryData>(&text) {
                if data.categories.is_empty() {
                    data.categories = default_categories();
                }
                refresh_missing_flags(&mut data.sounds);
                return data;
            }
        }
    }

    // Start cleanly with zero pre-loaded sounds.
    let data = LibraryData {
        categories: default_categories(),
        sounds: Vec::new(),
        settings: AppSettings::default(),
    };
    let _ = save_library(paths, &data, true);
    data
}

pub fn save_library(
    paths: &LibraryPaths,
    data: &LibraryData,
    create_daily_backup: bool,
) -> Result<(), String> {
    let json = serde_json::to_string_pretty(data).map_err(|e| e.to_string())?;
    let tmp = paths.db_path.with_extension("tmp");
    fs::write(&tmp, &json).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &paths.db_path).map_err(|e| e.to_string())?;

    let working_copy = paths.backups_dir.join("working_copy.json");
    let _ = fs::write(&working_copy, &json);

    if create_daily_backup {
        let day = Local::now().format("%Y-%m-%d").to_string();
        let daily_path = paths.backups_dir.join(format!("soundlist_{day}.json"));
        if !daily_path.exists() {
            let _ = fs::write(&daily_path, &json);
        }
    }
    Ok(())
}

pub fn list_backups(paths: &LibraryPaths) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(&paths.backups_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("json") {
                out.push(p);
            }
        }
    }
    out.sort();
    out.reverse();
    out
}

pub fn restore_backup_file(paths: &LibraryPaths, backup_path: &Path) -> Result<LibraryData, String> {
    let text = fs::read_to_string(backup_path).map_err(|e| e.to_string())?;
    let mut data: LibraryData = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    if data.categories.is_empty() {
        data.categories = default_categories();
    }
    refresh_missing_flags(&mut data.sounds);
    save_library(paths, &data, false)?;
    Ok(data)
}

pub fn refresh_missing_flags(sounds: &mut [SoundItem]) {
    for s in sounds {
        s.missing = !Path::new(&s.path).is_file();
    }
}

#[derive(Debug, Clone, Default)]
pub struct SoundpadImportReport {
    pub sounds_added: usize,
    pub sounds_updated: usize,
    pub categories_added: usize,
    pub settings_applied: bool,
}

fn load_soundpad_stats(spl_path: &Path) -> HashMap<String, u32> {
    let mut stats = HashMap::new();
    let Some(parent) = spl_path.parent() else {
        return stats;
    };
    let stats_path = parent.join("stats.spl");
    let Ok(xml) = fs::read_to_string(&stats_path) else {
        return stats;
    };
    let mut reader = Reader::from_str(&xml);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if String::from_utf8_lossy(e.name().as_ref()).eq_ignore_ascii_case("Sound") {
                    let mut hash = String::new();
                    let mut count = 0u32;
                    for attr in e.attributes().flatten() {
                        let k = String::from_utf8_lossy(attr.key.as_ref());
                        let v = attr.unescape_value().unwrap_or_default();
                        if k.eq_ignore_ascii_case("hash") {
                            hash = v.trim().to_string();
                        } else if k.eq_ignore_ascii_case("playCount") {
                            count = v.trim().parse::<u32>().unwrap_or(0);
                        }
                    }
                    if !hash.is_empty() && count > 0 {
                        stats.insert(hash, count);
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    stats
}

pub fn import_spl_file(spl_path: &Path, data: &mut LibraryData) -> Result<usize, String> {
    let (added, _, _) = import_spl_detailed(spl_path, data, false)?;
    Ok(added)
}

fn import_spl_detailed(
    spl_path: &Path,
    data: &mut LibraryData,
    overwrite_hotkeys: bool,
) -> Result<(usize, usize, usize), String> {
    let xml = fs::read_to_string(spl_path).map_err(|e| e.to_string())?;
    let stats_by_hash = load_soundpad_stats(spl_path);
    let mut reader = Reader::from_str(&xml);
    reader.config_mut().trim_text(true);

    let mut cat_by_name: HashMap<String, String> = data
        .categories
        .iter()
        .map(|c| (c.name.to_lowercase(), c.id.clone()))
        .collect();
    let mut spl_cat_map: HashMap<String, String> = HashMap::new();
    let mut path_to_sound_idx: HashMap<String, usize> = data
        .sounds
        .iter()
        .enumerate()
        .map(|(idx, s)| (s.path.to_lowercase(), idx))
        .collect();
    let mut spl_sound_indices: Vec<usize> = Vec::new();

    let mut imported = 0usize;
    let mut updated = 0usize;
    let mut cats_added = 0usize;
    let base_dir = spl_path.parent().unwrap_or_else(|| Path::new("."));
    let mut buf = Vec::new();
    let mut in_categories = false;
    let mut current_cat_id: Option<String> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if name.eq_ignore_ascii_case("Categories") {
                    in_categories = true;
                } else if name.eq_ignore_ascii_case("Category") {
                    current_cat_id = handle_spl_category(
                        &e,
                        data,
                        &mut cat_by_name,
                        &mut spl_cat_map,
                        &mut cats_added,
                    );
                } else if name.eq_ignore_ascii_case("Sound") {
                    handle_spl_sound(
                        &e,
                        data,
                        base_dir,
                        in_categories,
                        current_cat_id.as_deref(),
                        &spl_cat_map,
                        &stats_by_hash,
                        &mut path_to_sound_idx,
                        &mut spl_sound_indices,
                        overwrite_hotkeys,
                        &mut imported,
                        &mut updated,
                    );
                }
            }
            Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if name.eq_ignore_ascii_case("Category") {
                    let _ = handle_spl_category(
                        &e,
                        data,
                        &mut cat_by_name,
                        &mut spl_cat_map,
                        &mut cats_added,
                    );
                } else if name.eq_ignore_ascii_case("Sound") {
                    handle_spl_sound(
                        &e,
                        data,
                        base_dir,
                        in_categories,
                        current_cat_id.as_deref(),
                        &spl_cat_map,
                        &stats_by_hash,
                        &mut path_to_sound_idx,
                        &mut spl_sound_indices,
                        overwrite_hotkeys,
                        &mut imported,
                        &mut updated,
                    );
                }
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if name.eq_ignore_ascii_case("Categories") {
                    in_categories = false;
                    current_cat_id = None;
                } else if name.eq_ignore_ascii_case("Category") {
                    current_cat_id = None;
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("Ошибка чтения .spl: {e}")),
            _ => {}
        }
        buf.clear();
    }

    Ok((imported, updated, cats_added))
}

fn handle_spl_category(
    e: &BytesStart<'_>,
    data: &mut LibraryData,
    cat_by_name: &mut HashMap<String, String>,
    spl_cat_map: &mut HashMap<String, String>,
    cats_added: &mut usize,
) -> Option<String> {
    let mut cid = String::new();
    let mut cname = String::new();
    let mut hidden = false;
    let mut cat_type = String::new();

    for attr in e.attributes().flatten() {
        let k = String::from_utf8_lossy(attr.key.as_ref());
        let v = attr.unescape_value().unwrap_or_default().to_string();
        if k.eq_ignore_ascii_case("id") {
            cid = v;
        } else if k.eq_ignore_ascii_case("name") {
            cname = v.trim().to_string();
        } else if k.eq_ignore_ascii_case("hidden") {
            hidden = v.eq_ignore_ascii_case("true") || v == "1";
        } else if k.eq_ignore_ascii_case("type") {
            cat_type = v.trim().to_string();
        }
    }

    if hidden || cat_type == "1" || cname.is_empty() {
        return None;
    }

    let target_id = if let Some(existing) = cat_by_name.get(&cname.to_lowercase()) {
        existing.clone()
    } else {
        let new_id = format!("cat_{}", new_short_id());
        let color = DEFAULT_CAT_COLORS[data.categories.len() % DEFAULT_CAT_COLORS.len()].to_string();
        data.categories.push(Category {
            id: new_id.clone(),
            name: cname.clone(),
            color,
            hotkey: String::new(),
        });
        cat_by_name.insert(cname.to_lowercase(), new_id.clone());
        *cats_added += 1;
        new_id
    };

    if !cid.is_empty() {
        spl_cat_map.insert(cid, target_id.clone());
    }
    Some(target_id)
}

#[allow(clippy::too_many_arguments)]
fn handle_spl_sound(
    e: &BytesStart<'_>,
    data: &mut LibraryData,
    base_dir: &Path,
    in_categories: bool,
    current_cat_id: Option<&str>,
    spl_cat_map: &HashMap<String, String>,
    stats_by_hash: &HashMap<String, u32>,
    path_to_sound_idx: &mut HashMap<String, usize>,
    spl_sound_indices: &mut Vec<usize>,
    overwrite_hotkeys: bool,
    imported: &mut usize,
    updated: &mut usize,
) {
    let mut url = String::new();
    let mut title = String::new();
    let mut hotkey = String::new();
    let mut key_mods: u32 = 0;
    let mut key_vk: u16 = 0;
    let mut volume: u16 = 100;
    let mut cat_ref = String::new();
    let mut hash = String::new();
    let mut elem_id = String::new();
    let mut play_count: u32 = 0;
    let mut loop_play = false;

    for attr in e.attributes().flatten() {
        let k = String::from_utf8_lossy(attr.key.as_ref());
        let v = attr.unescape_value().unwrap_or_default().to_string();
        if k.eq_ignore_ascii_case("url") {
            url = v.trim().to_string();
        } else if k.eq_ignore_ascii_case("title") {
            title = v.trim().to_string();
        } else if k.eq_ignore_ascii_case("hotkey") {
            hotkey = crate::win32::normalize_hotkey(v.trim());
        } else if k.eq_ignore_ascii_case("keyModifiers") {
            key_mods = v.trim().parse::<u32>().unwrap_or(0);
        } else if k.eq_ignore_ascii_case("key") {
            key_vk = v.trim().parse::<u16>().unwrap_or(0);
        } else if k.eq_ignore_ascii_case("volume") {
            if let Ok(parsed) = v.parse::<f32>() {
                volume = parsed.round().clamp(0.0, 250.0) as u16;
            }
        } else if k.eq_ignore_ascii_case("category") {
            cat_ref = v.trim().to_string();
        } else if k.eq_ignore_ascii_case("hash") {
            hash = v.trim().to_string();
        } else if k.eq_ignore_ascii_case("id") {
            elem_id = v.trim().to_string();
        } else if k.eq_ignore_ascii_case("playCount") {
            play_count = v.trim().parse::<u32>().unwrap_or(0);
        } else if k.eq_ignore_ascii_case("repeat") || k.eq_ignore_ascii_case("loop") {
            loop_play = v.eq_ignore_ascii_case("true") || v == "1";
        }
    }

    if url.is_empty() && in_categories {
        if let (Some(cat_id), Ok(rel_idx)) = (current_cat_id, elem_id.parse::<usize>()) {
            if let Some(&sound_idx) = spl_sound_indices.get(rel_idx) {
                if let Some(item) = data.sounds.get_mut(sound_idx) {
                    if item.category_id == "general" {
                        item.category_id = cat_id.to_string();
                    }
                }
            }
        }
        return;
    }

    if url.is_empty() {
        return;
    }

    if hotkey.is_empty() && key_vk > 0 {
        hotkey = crate::win32::soundpad_vk_to_hotkey(key_mods, key_vk);
    }
    if play_count == 0 && !hash.is_empty() {
        play_count = stats_by_hash.get(&hash).copied().unwrap_or(0);
    }

    let p = PathBuf::from(&url);
    let abs = if p.is_absolute() { p } else { base_dir.join(p) };
    let resolved = fs::canonicalize(&abs).unwrap_or(abs);
    let resolved_str = clean_win_path(&resolved);
    let key_lower = resolved_str.to_lowercase();

    if let Some(&existing_idx) = path_to_sound_idx.get(&key_lower) {
        spl_sound_indices.push(existing_idx);
        let item = &mut data.sounds[existing_idx];
        let mut changed = false;
        if !hotkey.is_empty() && (item.hotkey.is_empty() || (overwrite_hotkeys && item.hotkey != hotkey)) {
            item.hotkey = hotkey;
            changed = true;
        }
        if play_count > item.play_count {
            item.play_count = play_count;
            changed = true;
        }
        if changed {
            *updated += 1;
        }
        return;
    }

    let fallback_title = resolved
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Звук")
        .to_string();
    let category_id = spl_cat_map
        .get(&cat_ref)
        .cloned()
        .unwrap_or_else(|| "general".to_string());
    let missing = !resolved.is_file();
    let new_idx = data.sounds.len();
    data.sounds.push(SoundItem {
        id: new_short_id(),
        title: if title.is_empty() { fallback_title } else { title },
        path: resolved_str,
        category_id,
        hotkey,
        volume_pct: volume,
        play_count,
        loop_play,
        missing,
        ..SoundItem::default()
    });
    path_to_sound_idx.insert(key_lower, new_idx);
    spl_sound_indices.push(new_idx);
    *imported += 1;
}

pub fn import_from_installed_soundpad(
    data: &mut LibraryData,
    apply_settings: bool,
) -> Result<SoundpadImportReport, String> {
    let Some(cfg) = crate::win32::detect_installed_soundpad() else {
        return Err("Установленный Soundpad не найден в системе (%APPDATA%\\Leppsoft / Registry).".to_string());
    };

    let mut report = SoundpadImportReport::default();

    if apply_settings {
        if let Some(pm) = cfg.play_mode {
            data.settings.play_mode = match pm {
                1 => PlayMode::SpeakersOnly,
                2 => PlayMode::MicOnly,
                _ => PlayMode::SpeakersAndMic,
            };
        }
        if let Some(vol) = cfg.play_volume {
            let v = vol.clamp(0, 200) as u16;
            data.settings.primary_volume = v;
            data.settings.secondary_volume = v;
        }
        if let Some(hk) = cfg.hotkeys_enabled {
            data.settings.hotkeys_enabled = hk;
        }
        if let Some(ak) = cfg.auto_keys_enabled {
            data.settings.auto_keys_enabled = ak;
        }
        if let Some(auto_stop) = cfg.auto_stop_by_hotkey {
            data.settings.overlap_mode = !auto_stop;
        }
        if let Some(norm) = cfg.normalize_volume {
            data.settings.auto_normalize_all = norm;
        }
        if let Some(tdb) = cfg.normalize_target_decibel {
            data.settings.normalize_target_db = (tdb as f32 - 103.0).clamp(-30.0, -6.0);
        }
        if let Some(tray) = cfg.minimize_to_tray {
            data.settings.minimize_to_tray = tray;
        }
        if let Some(dark) = cfg.dark_theme {
            data.settings.dark_theme = dark;
        }
        if let Some(np) = cfg.numpad_enabled {
            data.settings.numpad_grid.enabled = np;
        }
        if let Some(np_mod) = cfg.numpad_modifier {
            data.settings.numpad_grid.modifier = match np_mod {
                2 => "Ctrl".to_string(),
                4 => "Shift".to_string(),
                0 => String::new(),
                _ => "Alt".to_string(),
            };
        }

        for (slot, val) in &cfg.special_bindings {
            match slot.as_str() {
                "stop" => data.settings.special_hotkeys.stop_all = val.clone(),
                "pause" => data.settings.special_hotkeys.pause_resume = val.clone(),
                "next" => data.settings.special_hotkeys.play_next = val.clone(),
                "prev" => data.settings.special_hotkeys.play_prev = val.clone(),
                "rand" => data.settings.special_hotkeys.play_random = val.clone(),
                "mode" => data.settings.special_hotkeys.cycle_play_mode = val.clone(),
                "toggle_hk" => data.settings.special_hotkeys.toggle_hotkeys = val.clone(),
                "toggle_ak" => data.settings.special_hotkeys.toggle_auto_keys = val.clone(),
                "rec" => data.settings.special_hotkeys.toggle_record = val.clone(),
                "vol_up" => data.settings.special_hotkeys.volume_up = val.clone(),
                "vol_down" => data.settings.special_hotkeys.volume_down = val.clone(),
                _ => {}
            }
        }
        report.settings_applied = true;
    }

    if let Some(spl_path) = cfg.spl_path {
        let (added, updated, cats_added) = import_spl_detailed(&spl_path, data, apply_settings)?;
        report.sounds_added = added;
        report.sounds_updated = updated;
        report.categories_added = cats_added;
    }

    Ok(report)
}

pub fn export_spl_string(data: &LibraryData) -> Result<String, String> {
    let mut writer = Writer::new_with_indent(Cursor::new(Vec::new()), b' ', 2);
    writer
        .write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))
        .map_err(|e| e.to_string())?;
    writer
        .write_event(Event::Start(BytesStart::new("Soundlist")))
        .map_err(|e| e.to_string())?;

    writer
        .write_event(Event::Start(BytesStart::new("Categories")))
        .map_err(|e| e.to_string())?;
    let mut cat_id_map = HashMap::new();
    for (idx, cat) in data.categories.iter().enumerate() {
        let num = (idx + 1).to_string();
        cat_id_map.insert(cat.id.clone(), num.clone());
        let mut el = BytesStart::new("Category");
        el.push_attribute(("id", num.as_str()));
        el.push_attribute(("name", cat.name.as_str()));
        writer
            .write_event(Event::Empty(el))
            .map_err(|e| e.to_string())?;
    }
    writer
        .write_event(Event::End(BytesEnd::new("Categories")))
        .map_err(|e| e.to_string())?;

    for s in &data.sounds {
        let mut el = BytesStart::new("Sound");
        el.push_attribute(("url", s.path.as_str()));
        el.push_attribute(("title", s.title.as_str()));
        let vol = s.volume_pct.to_string();
        el.push_attribute(("volume", vol.as_str()));
        let cat_idx = cat_id_map
            .get(&s.category_id)
            .map(|x| x.as_str())
            .unwrap_or("1");
        el.push_attribute(("category", cat_idx));
        if !s.hotkey.is_empty() {
            el.push_attribute(("hotkey", s.hotkey.as_str()));
        }
        writer
            .write_event(Event::Empty(el))
            .map_err(|e| e.to_string())?;
    }

    writer
        .write_event(Event::End(BytesEnd::new("Soundlist")))
        .map_err(|e| e.to_string())?;

    let bytes = writer.into_inner().into_inner();
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

pub fn export_portable_bundle(data: &LibraryData, dest_dir: &Path) -> Result<usize, String> {
    let audio_dir = dest_dir.join("sounds");
    fs::create_dir_all(&audio_dir).map_err(|e| e.to_string())?;
    let mut cloned = data.clone();
    let mut copied = 0usize;
    let mut used_names: HashSet<String> = HashSet::new();

    for sound in &mut cloned.sounds {
        let src = Path::new(&sound.path);
        if !src.is_file() {
            continue;
        }
        let orig_name = src
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("clip.wav")
            .to_string();
        let mut target_name = orig_name.clone();
        let mut idx = 1usize;
        while used_names.contains(&target_name.to_lowercase()) {
            let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("clip");
            let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("wav");
            target_name = format!("{stem}_{idx}.{ext}");
            idx += 1;
        }
        used_names.insert(target_name.to_lowercase());
        let target = audio_dir.join(&target_name);
        if fs::copy(src, &target).is_ok() {
            sound.path = format!("sounds/{target_name}");
            copied += 1;
        }
    }

    let spl_xml = export_spl_string(&cloned)?;
    fs::write(dest_dir.join("soundlist.spl"), spl_xml).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(&cloned).map_err(|e| e.to_string())?;
    fs::write(dest_dir.join("library.json"), json).map_err(|e| e.to_string())?;
    Ok(copied)
}

pub fn clean_win_path(p: &Path) -> String {
    let s = p.to_string_lossy().to_string();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("sounddeck_test_{tag}_{nanos}"));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn library_starts_empty_and_backups_restore() {
        let dir = temp_dir("empty");
        let paths = LibraryPaths::resolve(dir.clone());
        let mut lib = load_library(&paths);
        assert!(lib.sounds.is_empty(), "Fresh library must contain 0 sounds");
        assert_eq!(lib.settings.play_mode, PlayMode::SpeakersAndMic);
        assert_eq!(lib.settings.play_mode.next(), PlayMode::SpeakersOnly);

        lib.sounds.push(SoundItem {
            id: "s1".to_string(),
            title: "Clip".to_string(),
            path: dir.join("clip.wav").to_string_lossy().to_string(),
            hotkey: "F7".to_string(),
            volume_pct: 120,
            ..SoundItem::default()
        });
        save_library(&paths, &lib, true).unwrap();
        let backups = list_backups(&paths);
        assert!(!backups.is_empty());

        let restored = restore_backup_file(&paths, &backups[0]).unwrap();
        assert_eq!(restored.sounds.len(), 1);
        assert_eq!(restored.sounds[0].hotkey, "F7");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn spl_xml_roundtrip() {
        let dir = temp_dir("spl");
        let dummy_wav = dir.join("test_sound.wav");
        fs::write(&dummy_wav, b"RIFF").unwrap();

        let mut data = LibraryData {
            categories: default_categories(),
            sounds: vec![SoundItem {
                id: "id1".to_string(),
                title: "Сигнал".to_string(),
                path: clean_win_path(&dummy_wav),
                category_id: "effects".to_string(),
                hotkey: "Ctrl+1".to_string(),
                volume_pct: 85,
                ..SoundItem::default()
            }],
            settings: AppSettings::default(),
        };
        let xml = export_spl_string(&data).unwrap();
        let spl_path = dir.join("list.spl");
        fs::write(&spl_path, xml).unwrap();

        data.sounds.clear();
        let imported = import_spl_file(&spl_path, &mut data).unwrap();
        assert_eq!(imported, 1);
        assert_eq!(data.sounds[0].title, "Сигнал");
        assert_eq!(data.sounds[0].hotkey, "Ctrl+1");
        assert_eq!(data.sounds[0].volume_pct, 85);

        let steam_spl = dir.join("steam_soundlist.spl");
        let url = clean_win_path(&dummy_wav);
        let steam_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Soundlist>
  <Sound hash="abc-123" url="{url}" title="sample_clip" keyModifiers="0" key="33"/>
  <Categories>
    <Category type="1" hidden="true"/>
    <Category name="Мои звуки">
      <Sound id="0"/>
    </Category>
  </Categories>
</Soundlist>"#
        );
        fs::write(&steam_spl, steam_xml).unwrap();
        data.sounds.clear();
        let cnt = import_spl_file(&steam_spl, &mut data).unwrap();
        assert_eq!(cnt, 1);
        assert_eq!(data.sounds[0].hotkey, "PageUp");
        assert!(data.categories.iter().any(|c| c.id == data.sounds[0].category_id && c.name == "Мои звуки"));

        let bundle_dir = dir.join("bundle");
        let copied = export_portable_bundle(&data, &bundle_dir).unwrap();
        assert_eq!(copied, 1);
        assert!(bundle_dir.join("library.json").is_file());
        assert!(bundle_dir.join("soundlist.spl").is_file());
        assert!(bundle_dir.join("sounds").join("test_sound.wav").is_file());

        let mut timed = SoundItem {
            duration: 10.0,
            trim_start: 1.5,
            trim_end: 5.5,
            speed: 2.0,
            ..SoundItem::default()
        };
        assert!((timed.effective_duration() - 2.0).abs() < 1e-4);
        timed.speed = 0.1;
        assert!((timed.effective_duration() - 8.0).abs() < 1e-4);

        let _ = fs::remove_dir_all(&dir);
    }
}
