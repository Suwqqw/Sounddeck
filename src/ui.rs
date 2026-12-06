use crate::audio_decode::{
    cut_selection_pcm, find_silence_bounds, silence_selection_pcm, write_wav_stereo, AudioCache,
    TARGET_SAMPLE_RATE,
};
use crate::audio_engine::{
    is_virtual_audio_name, AudioDeviceInfo, AudioEngine, EngineSnapshot, VirtualCableStatus,
};
use crate::model::{
    clean_win_path, export_portable_bundle, export_spl_string, import_from_installed_soundpad,
    import_spl_file, is_supported_audio, list_backups, load_library, new_short_id,
    restore_backup_file, save_library, AppSettings, AutoKeyMode, Category, LibraryData,
    LibraryPaths, PlayMode, SortColumn, SoundItem, ViewMode,
};
use crate::win32::{
    detect_installed_soundpad, download_and_launch_vbcable_installer, format_hotkey_compact,
    format_hotkey_human, hotkey_tooltip, is_foreground_elevated, is_process_elevated,
    normalize_hotkey, open_windows_recording_settings, relaunch_as_admin,
    set_windows_audio_routing, AutoKeyController, CapturePoll, GlobalHotkeyMonitor, HotkeyAction,
    HotkeyCaptureSession, HotkeyTable, TrayCommand, TrayController,
};
use eframe::egui;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidebarFilter {
    All,
    WithHotkeys,
    Category,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    Audio,
    Normalize,
    Hotkeys,
    RecorderBackup,
}

#[derive(Clone)]
enum CaptureTarget {
    Sound(String),
    CategoryRandom(String),
    AutoKeyPtt,
    SpecialStop,
    SpecialPause,
    SpecialNext,
    SpecialPrev,
    SpecialRandom,
    SpecialMode,
    SpecialToggleHk,
    SpecialToggleAutoKey,
    SpecialRecord,
    SpecialVolUp,
    SpecialVolDown,
}

struct MetaResult {
    sound_id: String,
    duration: f32,
    sample_rate: u32,
    channels: u16,
    format_name: String,
    file_size: u64,
    rms_db: f32,
    peak_db: f32,
    peaks: Vec<f32>,
    missing: bool,
}

#[derive(Clone)]
struct ThemeColors {
    bg_app: egui::Color32,
    bg_panel: egui::Color32,
    bg_elevated: egui::Color32,
    bg_hover: egui::Color32,
    border: egui::Color32,
    text_primary: egui::Color32,
    text_secondary: egui::Color32,
    text_muted: egui::Color32,
    accent: egui::Color32,
    accent_ink: egui::Color32,
    accent_soft: egui::Color32,
    live: egui::Color32,
    danger: egui::Color32,
}

impl ThemeColors {
    fn for_mode(dark: bool) -> Self {
        if dark {
            Self {
                bg_app: egui::Color32::from_rgb(17, 19, 23),
                bg_panel: egui::Color32::from_rgb(24, 27, 33),
                bg_elevated: egui::Color32::from_rgb(32, 36, 44),
                bg_hover: egui::Color32::from_rgb(42, 48, 59),
                border: egui::Color32::from_rgb(47, 53, 66),
                text_primary: egui::Color32::from_rgb(241, 243, 245),
                text_secondary: egui::Color32::from_rgb(176, 184, 199),
                text_muted: egui::Color32::from_rgb(132, 142, 159),
                accent: egui::Color32::from_rgb(240, 122, 46),
                accent_ink: egui::Color32::from_rgb(17, 19, 23),
                accent_soft: egui::Color32::from_rgba_unmultiplied(240, 122, 46, 42),
                live: egui::Color32::from_rgb(52, 179, 120),
                danger: egui::Color32::from_rgb(224, 85, 85),
            }
        } else {
            Self {
                bg_app: egui::Color32::from_rgb(238, 240, 244),
                bg_panel: egui::Color32::from_rgb(255, 255, 255),
                bg_elevated: egui::Color32::from_rgb(243, 245, 249),
                bg_hover: egui::Color32::from_rgb(229, 234, 242),
                border: egui::Color32::from_rgb(208, 215, 226),
                text_primary: egui::Color32::from_rgb(20, 23, 29),
                text_secondary: egui::Color32::from_rgb(67, 75, 92),
                text_muted: egui::Color32::from_rgb(94, 103, 122),
                accent: egui::Color32::from_rgb(184, 74, 11),
                accent_ink: egui::Color32::WHITE,
                accent_soft: egui::Color32::from_rgba_unmultiplied(184, 74, 11, 32),
                live: egui::Color32::from_rgb(27, 131, 82),
                danger: egui::Color32::from_rgb(198, 55, 55),
            }
        }
    }
}

#[derive(Clone)]
struct SharedPlaybackState {
    sounds: Vec<SoundItem>,
    categories: Vec<Category>,
    settings: AppSettings,
    visible_ids: Vec<String>,
    selected_id: Option<String>,
    filter_category_id: Option<String>,
}

enum UiSyncEvent {
    PlayedSound {
        id: String,
        select: bool,
    },
    MissingSound(String),
    PlayModeChanged(PlayMode),
    HotkeysToggled(bool),
    AutoKeysToggled(bool),
    PrimaryVolumeChanged(u16),
    ToggleRecord,
    ErrorToast(String),
}

fn build_hotkey_table(
    sounds: &[SoundItem],
    categories: &[Category],
    s: &AppSettings,
) -> HotkeyTable {
    HotkeyTable {
        enabled: s.hotkeys_enabled,
        sound_bindings: sounds
            .iter()
            .filter(|x| !x.hotkey.is_empty() && !x.missing)
            .map(|x| (x.id.clone(), x.hotkey.clone(), x.hotkey_hold))
            .collect(),
        category_bindings: categories
            .iter()
            .filter(|c| !c.hotkey.is_empty())
            .map(|c| (c.id.clone(), c.hotkey.clone()))
            .collect(),
        numpad_enabled: s.numpad_grid.enabled,
        numpad_modifier: s.numpad_grid.modifier.clone(),
        stop_all: s.special_hotkeys.stop_all.clone(),
        pause_resume: s.special_hotkeys.pause_resume.clone(),
        play_next: s.special_hotkeys.play_next.clone(),
        play_prev: s.special_hotkeys.play_prev.clone(),
        play_random: s.special_hotkeys.play_random.clone(),
        cycle_play_mode: s.special_hotkeys.cycle_play_mode.clone(),
        toggle_hotkeys: s.special_hotkeys.toggle_hotkeys.clone(),
        toggle_auto_keys: s.special_hotkeys.toggle_auto_keys.clone(),
        toggle_record: s.special_hotkeys.toggle_record.clone(),
        volume_up: s.special_hotkeys.volume_up.clone(),
        volume_down: s.special_hotkeys.volume_down.clone(),
    }
}

fn next_xorshift_index(seed: &mut u64, len: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    let mut x = *seed;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *seed = x;
    (x as usize) % len
}

fn play_background_sound(
    engine: &AudioEngine,
    state: &Arc<Mutex<SharedPlaybackState>>,
    ui_tx: &mpsc::Sender<UiSyncEvent>,
    id: &str,
    hold: bool,
    select: bool,
    last_played_id: &mut Option<String>,
) {
    let (item_opt, settings) = {
        let mut st = state.lock().unwrap();
        if select {
            st.selected_id = Some(id.to_string());
        }
        (
            st.sounds.iter().find(|s| s.id == id).cloned(),
            st.settings.clone(),
        )
    };
    let Some(item) = item_opt else {
        return;
    };
    match engine.play_sound(&item, &settings, hold, true, 0.0) {
        Ok(()) => {
            *last_played_id = Some(id.to_string());
            let _ = ui_tx.send(UiSyncEvent::PlayedSound {
                id: id.to_string(),
                select,
            });
        }
        Err(err) => {
            if !Path::new(&item.path).is_file() {
                let _ = ui_tx.send(UiSyncEvent::MissingSound(id.to_string()));
            }
            let _ = ui_tx.send(UiSyncEvent::ErrorToast(err));
        }
    }
}

fn process_background_hotkey(
    act: HotkeyAction,
    engine: &AudioEngine,
    hotkeys: &GlobalHotkeyMonitor,
    state: &Arc<Mutex<SharedPlaybackState>>,
    ui_tx: &mpsc::Sender<UiSyncEvent>,
    last_played_id: &mut Option<String>,
    rng_seed: &mut u64,
) {
    match act {
        HotkeyAction::PlaySound { id, hold } => {
            play_background_sound(engine, state, ui_tx, &id, hold, false, last_played_id);
        }
        HotkeyAction::StopHeldSound { id } => engine.stop_held_sound(&id),
        HotkeyAction::PlayCategoryRandom { category_id } => {
            let picked = {
                let st = state.lock().unwrap();
                let list: Vec<String> = st
                    .sounds
                    .iter()
                    .filter(|s| !s.missing && s.category_id == category_id)
                    .map(|s| s.id.clone())
                    .collect();
                if list.is_empty() {
                    None
                } else {
                    Some(list[next_xorshift_index(rng_seed, list.len())].clone())
                }
            };
            if let Some(id) = picked {
                play_background_sound(engine, state, ui_tx, &id, false, true, last_played_id);
            }
        }
        HotkeyAction::NumpadSlot { slot_1_to_9 } => {
            let sid = {
                let st = state.lock().unwrap();
                st.visible_ids.get(slot_1_to_9.saturating_sub(1)).cloned()
            };
            if let Some(id) = sid {
                play_background_sound(engine, state, ui_tx, &id, false, false, last_played_id);
            }
        }
        HotkeyAction::StopAll => engine.stop_all(),
        HotkeyAction::TogglePause => {
            engine.toggle_pause();
        }
        HotkeyAction::PlayNext | HotkeyAction::PlayPrev => {
            let delta: isize = if matches!(act, HotkeyAction::PlayNext) { 1 } else { -1 };
            let target_id = {
                let st = state.lock().unwrap();
                if st.visible_ids.is_empty() {
                    None
                } else {
                    let cur = last_played_id.as_deref().or(st.selected_id.as_deref());
                    let pos = cur
                        .and_then(|cid| st.visible_ids.iter().position(|x| x == cid))
                        .unwrap_or(0);
                    let next_pos =
                        ((pos as isize + delta).rem_euclid(st.visible_ids.len() as isize)) as usize;
                    st.visible_ids.get(next_pos).cloned()
                }
            };
            if let Some(id) = target_id {
                play_background_sound(engine, state, ui_tx, &id, false, true, last_played_id);
            }
        }
        HotkeyAction::PlayRandom => {
            let picked = {
                let st = state.lock().unwrap();
                let list: Vec<String> = st
                    .sounds
                    .iter()
                    .filter(|s| !s.missing)
                    .filter(|s| {
                        st.filter_category_id
                            .as_deref()
                            .map(|c| s.category_id == c)
                            .unwrap_or(true)
                    })
                    .map(|s| s.id.clone())
                    .collect();
                if list.is_empty() {
                    None
                } else {
                    Some(list[next_xorshift_index(rng_seed, list.len())].clone())
                }
            };
            if let Some(id) = picked {
                play_background_sound(engine, state, ui_tx, &id, false, true, last_played_id);
            }
        }
        HotkeyAction::CyclePlayMode => {
            let (new_mode, new_settings) = {
                let mut st = state.lock().unwrap();
                st.settings.play_mode = st.settings.play_mode.next();
                (st.settings.play_mode, st.settings.clone())
            };
            engine.sync_settings(&new_settings, false);
            let _ = ui_tx.send(UiSyncEvent::PlayModeChanged(new_mode));
        }
        HotkeyAction::ToggleHotkeys => {
            let (enabled, tbl) = {
                let mut st = state.lock().unwrap();
                st.settings.hotkeys_enabled = !st.settings.hotkeys_enabled;
                let tbl = build_hotkey_table(&st.sounds, &st.categories, &st.settings);
                (st.settings.hotkeys_enabled, tbl)
            };
            hotkeys.update_table(tbl);
            let _ = ui_tx.send(UiSyncEvent::HotkeysToggled(enabled));
        }
        HotkeyAction::ToggleAutoKeys => {
            let enabled = {
                let mut st = state.lock().unwrap();
                st.settings.auto_keys_enabled = !st.settings.auto_keys_enabled;
                st.settings.auto_keys_enabled
            };
            let _ = ui_tx.send(UiSyncEvent::AutoKeysToggled(enabled));
        }
        HotkeyAction::ToggleRecord => {
            let _ = ui_tx.send(UiSyncEvent::ToggleRecord);
        }
        HotkeyAction::VolumeUp | HotkeyAction::VolumeDown => {
            let (new_vol, new_settings) = {
                let mut st = state.lock().unwrap();
                st.settings.primary_volume = if matches!(act, HotkeyAction::VolumeUp) {
                    (st.settings.primary_volume + 10).min(200)
                } else {
                    st.settings.primary_volume.saturating_sub(10)
                };
                (st.settings.primary_volume, st.settings.clone())
            };
            engine.sync_settings(&new_settings, false);
            let _ = ui_tx.send(UiSyncEvent::PrimaryVolumeChanged(new_vol));
        }
    }
}

pub struct SounddeckApp {
    paths: LibraryPaths,
    data: LibraryData,
    cache: Arc<AudioCache>,
    engine: Arc<AudioEngine>,
    hotkeys: GlobalHotkeyMonitor,
    shared_state: Arc<Mutex<SharedPlaybackState>>,
    ui_sync_rx: mpsc::Receiver<UiSyncEvent>,
    executor_stop: Arc<AtomicBool>,
    tray: TrayController,
    tray_rx: mpsc::Receiver<TrayCommand>,
    is_admin: bool,
    elevated_game_detected: bool,
    last_elevation_poll: Instant,

    devices: Vec<AudioDeviceInfo>,
    snapshot: EngineSnapshot,
    filter: SidebarFilter,
    selected_category_id: String,
    search_query: String,
    sort_col: SortColumn,
    sort_asc: bool,
    selected_sound_id: Option<String>,
    inspector_open: bool,
    trim_drag_side: Option<bool>, // Some(true)=start, Some(false)=end

    settings_open: bool,
    settings_tab: SettingsTab,
    recorder_open: bool,
    rec_loopback: bool,
    rec_title: String,
    new_cat_open: bool,
    new_cat_name: String,
    new_cat_color: egui::Color32,
    rename_cat_id: Option<String>,
    rename_cat_buf: String,
    clear_confirm_open: bool,

    capture_target: Option<CaptureTarget>,
    capture_opened_at: Instant,
    capture_label: String,
    capture_session: HotkeyCaptureSession,
    capture_preview: String,
    soundpad_detected: bool,
    cable_status: VirtualCableStatus,
    vbcable_installing: bool,
    vbcable_rx: Option<mpsc::Receiver<Result<String, String>>>,
    mic_banner_dismissed: bool,
    last_cable_poll: Instant,
    default_mic_switched_to_cable: bool,

    meta_tx: mpsc::Sender<MetaResult>,
    meta_rx: mpsc::Receiver<MetaResult>,
    queued_meta_ids: HashSet<String>,

    toast_msg: Option<(String, bool, Instant)>,
    last_backup_at: Instant,
    last_random_seed: u64,
    last_theme_dark: Option<bool>,
    exiting: bool,
}

impl SounddeckApp {
    pub fn new(cc: &eframe::CreationContext<'_>, base_dir: PathBuf) -> Self {
        configure_windows_fonts(&cc.egui_ctx);

        let paths = LibraryPaths::resolve(base_dir);
        let data = load_library(&paths);
        let cache = Arc::new(AudioCache::new());
        let engine = Arc::new(AudioEngine::new(Arc::clone(&cache), &data.settings));
        let (hk_tx, hk_rx) = mpsc::channel();
        let hotkeys = GlobalHotkeyMonitor::start(hk_tx, cc.egui_ctx.clone());
        let (tray_tx, tray_rx) = mpsc::channel();
        let tray = TrayController::start(
            tray_tx,
            cc.egui_ctx.clone(),
            data.settings.hotkeys_enabled,
        );
        let (meta_tx, meta_rx) = mpsc::channel();
        let (ui_sync_tx, ui_sync_rx) = mpsc::channel();
        let executor_stop = Arc::new(AtomicBool::new(false));
        let shared_state = Arc::new(Mutex::new(SharedPlaybackState {
            sounds: data.sounds.clone(),
            categories: data.categories.clone(),
            settings: data.settings.clone(),
            visible_ids: data.sounds.iter().map(|s| s.id.clone()).collect(),
            selected_id: None,
            filter_category_id: None,
        }));

        // Execute hotkeys and 25ms PTT sync on a background thread so fullscreen/minimized games never pause them.
        let stop_exec = Arc::clone(&executor_stop);
        let engine_exec = Arc::clone(&engine);
        let hotkeys_exec = hotkeys.clone();
        let state_exec = Arc::clone(&shared_state);
        let ctx_exec = cc.egui_ctx.clone();
        std::thread::spawn(move || {
            let mut auto_key = AutoKeyController::new();
            let mut last_played_id: Option<String> = None;
            let mut rng_seed: u64 = 0x517c_c1b7_2722_0a95;
            while !stop_exec.load(Ordering::Relaxed) {
                match hk_rx.recv_timeout(Duration::from_millis(25)) {
                    Ok(act) => {
                        process_background_hotkey(
                            act,
                            &engine_exec,
                            &hotkeys_exec,
                            &state_exec,
                            &ui_sync_tx,
                            &mut last_played_id,
                            &mut rng_seed,
                        );
                        while let Ok(more) = hk_rx.try_recv() {
                            process_background_hotkey(
                                more,
                                &engine_exec,
                                &hotkeys_exec,
                                &state_exec,
                                &ui_sync_tx,
                                &mut last_played_id,
                                &mut rng_seed,
                            );
                        }
                        ctx_exec.request_repaint();
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }

                let ptt_cfg = {
                    let st = state_exec.lock().unwrap();
                    (
                        st.settings.auto_keys_enabled,
                        st.settings.auto_key_binding.clone(),
                        st.settings.auto_key_mode == AutoKeyMode::HoldDuringPlay,
                        st.settings.auto_key_only_mic_mode,
                        st.settings.auto_key_only_hotkey,
                        st.settings.play_mode.targets_mic(),
                    )
                };
                let (ak_enabled, ak_binding, hold_mode, only_mic, only_hk, targets_mic) = ptt_cfg;
                let should_ptt = ak_enabled
                    && !ak_binding.is_empty()
                    && (!only_mic || targets_mic)
                    && engine_exec.ptt_voice_active(only_hk);
                auto_key.sync(should_ptt, &ak_binding, hold_mode);
            }
            auto_key.release_all();
        });

        let mut app = Self {
            paths,
            data,
            cache,
            engine,
            hotkeys,
            shared_state,
            ui_sync_rx,
            executor_stop,
            tray,
            tray_rx,
            is_admin: is_process_elevated(),
            elevated_game_detected: false,
            last_elevation_poll: Instant::now(),
            devices: AudioEngine::list_devices(),
            snapshot: EngineSnapshot {
                active_voices: Vec::new(),
                meter_primary: 0.0,
                meter_secondary: 0.0,
                meter_mic: 0.0,
                secondary_active: false,
                secondary_name: String::new(),
                mic_passthrough_active: false,
                recording_active: false,
                recording_elapsed: 0.0,
                voice_test_active: false,
                voice_test_progress: 0.0,
                voice_test_result_db: None,
                warnings: Vec::new(),
            },
            filter: SidebarFilter::All,
            selected_category_id: "general".to_string(),
            search_query: String::new(),
            sort_col: SortColumn::Manual,
            sort_asc: true,
            selected_sound_id: None,
            inspector_open: false,
            trim_drag_side: None,
            settings_open: false,
            settings_tab: SettingsTab::Audio,
            recorder_open: false,
            rec_loopback: false,
            rec_title: String::new(),
            new_cat_open: false,
            new_cat_name: String::new(),
            new_cat_color: egui::Color32::from_rgb(240, 122, 46),
            rename_cat_id: None,
            rename_cat_buf: String::new(),
            clear_confirm_open: false,
            capture_target: None,
            capture_opened_at: Instant::now(),
            capture_label: String::new(),
            capture_session: HotkeyCaptureSession::new(),
            capture_preview: String::new(),
            soundpad_detected: detect_installed_soundpad().is_some(),
            cable_status: AudioEngine::detect_virtual_cable(),
            vbcable_installing: false,
            vbcable_rx: None,
            mic_banner_dismissed: false,
            last_cable_poll: Instant::now(),
            default_mic_switched_to_cable: false,
            meta_tx,
            meta_rx,
            queued_meta_ids: HashSet::new(),
            toast_msg: None,
            last_backup_at: Instant::now(),
            last_random_seed: 0x517c_c1b7_2722_0a95,
            last_theme_dark: None,
            exiting: false,
        };

        if app.data.settings.secondary_device.is_empty()
            && app.cable_status.virtual_render.is_some()
        {
            app.auto_bind_virtual_cable();
        }
        app.sync_hotkey_table();
        app.schedule_missing_metadata();
        app.apply_theme(&cc.egui_ctx);
        app
    }

    fn apply_theme(&mut self, ctx: &egui::Context) {
        let dark = self.data.settings.dark_theme;
        if self.last_theme_dark == Some(dark) {
            return;
        }
        self.last_theme_dark = Some(dark);
        let c = ThemeColors::for_mode(dark);

        let theme = if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        };
        ctx.set_theme(theme);

        let mut style = (*ctx.style_of(theme)).clone();
        let mut visuals = if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };

        visuals.panel_fill = c.bg_app;
        visuals.window_fill = c.bg_panel;
        visuals.extreme_bg_color = c.bg_elevated;
        visuals.faint_bg_color = c.bg_elevated;
        visuals.selection.bg_fill = c.accent_soft;
        visuals.selection.stroke = egui::Stroke::new(1.2, c.accent);
        visuals.window_stroke = egui::Stroke::new(1.0, c.border);
        visuals.window_corner_radius = egui::CornerRadius::same(10);

        visuals.widgets.noninteractive.bg_fill = c.bg_panel;
        visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, c.border);
        visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, c.text_primary);
        visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(6);

        visuals.widgets.inactive.bg_fill = c.bg_elevated;
        visuals.widgets.inactive.weak_bg_fill = c.bg_elevated;
        visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, c.border);
        visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, c.text_primary);
        visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(6);

        visuals.widgets.hovered.bg_fill = c.bg_hover;
        visuals.widgets.hovered.weak_bg_fill = c.bg_hover;
        visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, c.accent);
        visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0, c.text_primary);
        visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(6);

        visuals.widgets.active.bg_fill = c.accent_soft;
        visuals.widgets.active.bg_stroke = egui::Stroke::new(1.2, c.accent);
        visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0, c.text_primary);
        visuals.widgets.active.corner_radius = egui::CornerRadius::same(6);

        style.visuals = visuals;
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 5.0);
        ctx.set_style_of(theme, style);
    }

    fn show_toast(&mut self, msg: impl Into<String>, is_error: bool) {
        self.toast_msg = Some((msg.into(), is_error, Instant::now()));
    }

    fn save_now(&mut self, daily_backup: bool) {
        if let Err(e) = save_library(&self.paths, &self.data, daily_backup) {
            self.show_toast(format!("Ошибка сохранения: {e}"), true);
        }
        self.sync_hotkey_table();
    }

    fn sync_hotkey_table(&self) {
        let s = &self.data.settings;
        let table = build_hotkey_table(&self.data.sounds, &self.data.categories, s);
        self.hotkeys.update_table(table);
        self.tray.set_hotkeys_state(s.hotkeys_enabled);
        let visible_ids: Vec<String> = self
            .filtered_sound_indices()
            .into_iter()
            .map(|idx| self.data.sounds[idx].id.clone())
            .collect();
        let filter_cat = if self.filter == SidebarFilter::Category {
            Some(self.selected_category_id.clone())
        } else {
            None
        };
        let mut st = self.shared_state.lock().unwrap();
        st.sounds = self.data.sounds.clone();
        st.categories = self.data.categories.clone();
        st.settings = s.clone();
        st.visible_ids = visible_ids;
        st.selected_id = self.selected_sound_id.clone();
        st.filter_category_id = filter_cat;
    }

    fn sync_shared_view_only(&self) {
        let visible_ids: Vec<String> = self
            .filtered_sound_indices()
            .into_iter()
            .map(|idx| self.data.sounds[idx].id.clone())
            .collect();
        let filter_cat = if self.filter == SidebarFilter::Category {
            Some(self.selected_category_id.clone())
        } else {
            None
        };
        let mut st = self.shared_state.lock().unwrap();
        st.visible_ids = visible_ids;
        st.selected_id = self.selected_sound_id.clone();
        st.filter_category_id = filter_cat;
    }

    fn schedule_missing_metadata(&mut self) {
        for sound in &self.data.sounds {
            if self.queued_meta_ids.len() >= 4 {
                break;
            }
            if !sound.missing
                && (sound.duration <= 0.0 || sound.peaks.is_empty())
                && !self.queued_meta_ids.contains(&sound.id)
            {
                self.queued_meta_ids.insert(sound.id.clone());
                let sid = sound.id.clone();
                let path = PathBuf::from(&sound.path);
                let cache = Arc::clone(&self.cache);
                let tx = self.meta_tx.clone();
                std::thread::spawn(move || {
                    if !path.is_file() {
                        let _ = tx.send(MetaResult {
                            sound_id: sid,
                            duration: 0.0,
                            sample_rate: TARGET_SAMPLE_RATE,
                            channels: 2,
                            format_name: String::new(),
                            file_size: 0,
                            rms_db: -24.0,
                            peak_db: -1.0,
                            peaks: Vec::new(),
                            missing: true,
                        });
                        return;
                    }
                    match cache.get_or_decode(&path) {
                        Ok(decoded) => {
                            let _ = tx.send(MetaResult {
                                sound_id: sid,
                                duration: decoded.duration,
                                sample_rate: decoded.src_sample_rate,
                                channels: decoded.src_channels,
                                format_name: decoded.format_name,
                                file_size: decoded.file_size,
                                rms_db: decoded.measured_rms_db,
                                peak_db: decoded.measured_peak_db,
                                peaks: decoded.peaks,
                                missing: false,
                            });
                        }
                        Err(_) => {
                            let _ = tx.send(MetaResult {
                                sound_id: sid,
                                duration: 0.0,
                                sample_rate: TARGET_SAMPLE_RATE,
                                channels: 2,
                                format_name: String::new(),
                                file_size: 0,
                                rms_db: -24.0,
                                peak_db: -1.0,
                                peaks: Vec::new(),
                                missing: true,
                            });
                        }
                    }
                });
            }
        }
    }

    fn remove_sound_by_id(&mut self, id: &str) {
        let removed_path = self
            .data
            .sounds
            .iter()
            .find(|x| x.id == id)
            .map(|x| x.path.clone());
        self.engine.stop_held_sound(id);
        self.data.sounds.retain(|x| x.id != id);
        self.queued_meta_ids.remove(id);
        if let Some(path) = removed_path {
            let still_referenced = self
                .data
                .sounds
                .iter()
                .any(|x| x.path.eq_ignore_ascii_case(&path));
            if !still_referenced {
                self.cache.remove(Path::new(&path));
            }
        }
        if self.selected_sound_id.as_deref() == Some(id) {
            self.selected_sound_id = None;
            self.inspector_open = false;
        }
        self.save_now(false);
    }

    fn clear_all_sounds(&mut self) {
        self.engine.stop_all();
        self.data.sounds.clear();
        self.queued_meta_ids.clear();
        self.cache.clear();
        self.selected_sound_id = None;
        self.inspector_open = false;
        self.save_now(false);
    }

    fn active_target_category(&self) -> String {
        if self.filter == SidebarFilter::Category
            && self
                .data
                .categories
                .iter()
                .any(|c| c.id == self.selected_category_id)
        {
            return self.selected_category_id.clone();
        }
        self.data
            .categories
            .first()
            .map(|c| c.id.clone())
            .unwrap_or_else(|| "general".to_string())
    }

    fn add_paths(&mut self, paths: Vec<PathBuf>) {
        let mut expanded = Vec::new();
        for p in paths {
            if p.is_dir() {
                collect_dir_audio(&p, &mut expanded);
            } else if is_supported_audio(&p) {
                expanded.push(p);
            } else if p
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("spl"))
                .unwrap_or(false)
            {
                match import_spl_file(&p, &mut self.data) {
                    Ok(cnt) => self.show_toast(format!("Импортировано из .spl: {cnt}"), false),
                    Err(e) => self.show_toast(e, true),
                }
            }
        }

        let target_cat = self.active_target_category();
        let mut existing: HashSet<String> = self
            .data
            .sounds
            .iter()
            .map(|s| s.path.to_lowercase())
            .collect();
        let mut added = 0usize;

        for p in expanded {
            let resolved = fs::canonicalize(&p).unwrap_or(p);
            let p_str = clean_win_path(&resolved);
            if !existing.insert(p_str.to_lowercase()) {
                continue;
            }
            let title = resolved
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Звук")
                .to_string();
            self.data.sounds.push(SoundItem {
                id: new_short_id(),
                title,
                path: p_str,
                category_id: target_cat.clone(),
                ..SoundItem::default()
            });
            added += 1;
        }

        if added > 0 {
            self.save_now(false);
            self.schedule_missing_metadata();
            self.show_toast(format!("Добавлено звуков: {added}"), false);
        }
    }

    fn play_sound_by_id(
        &mut self,
        id: &str,
        hold_mode: bool,
        triggered_by_hotkey: bool,
        offset_sec: f32,
    ) {
        let idx = self.data.sounds.iter().position(|s| s.id == id);
        let Some(i) = idx else {
            return;
        };
        let item = self.data.sounds[i].clone();
        match self.engine.play_sound(
            &item,
            &self.data.settings,
            hold_mode,
            triggered_by_hotkey,
            offset_sec,
        ) {
            Ok(()) => {
                self.data.sounds[i].play_count += 1;
                self.data.sounds[i].missing = false;
                self.save_now(false);
            }
            Err(err) => {
                if !Path::new(&self.data.sounds[i].path).is_file() {
                    self.data.sounds[i].missing = true;
                }
                self.show_toast(err, true);
            }
        }
    }

    fn next_pseudo_random(&mut self, len: usize) -> usize {
        next_xorshift_index(&mut self.last_random_seed, len)
    }

    fn filtered_sound_indices(&self) -> Vec<usize> {
        let q = self.search_query.trim().to_lowercase();
        let mut idxs: Vec<usize> = self
            .data
            .sounds
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                match self.filter {
                    SidebarFilter::All => true,
                    SidebarFilter::WithHotkeys => !s.hotkey.is_empty(),
                    SidebarFilter::Category => s.category_id == self.selected_category_id,
                }
            })
            .filter(|(_, s)| {
                q.is_empty()
                    || s.title.to_lowercase().contains(&q)
                    || s.hotkey.to_lowercase().contains(&q)
            })
            .map(|(i, _)| i)
            .collect();

        if self.sort_col != SortColumn::Manual {
            let cat_names: std::collections::HashMap<&str, &str> = self
                .data
                .categories
                .iter()
                .map(|c| (c.id.as_str(), c.name.as_str()))
                .collect();

            idxs.sort_by(|&a, &b| {
                let sa = &self.data.sounds[a];
                let sb = &self.data.sounds[b];
                let ord = match self.sort_col {
                    SortColumn::Manual => std::cmp::Ordering::Equal,
                    SortColumn::Title => sa.title.to_lowercase().cmp(&sb.title.to_lowercase()),
                    SortColumn::Category => {
                        let ca = cat_names.get(sa.category_id.as_str()).copied().unwrap_or("");
                        let cb = cat_names.get(sb.category_id.as_str()).copied().unwrap_or("");
                        ca.to_lowercase().cmp(&cb.to_lowercase())
                    }
                    SortColumn::Duration => sa
                        .effective_duration()
                        .partial_cmp(&sb.effective_duration())
                        .unwrap_or(std::cmp::Ordering::Equal),
                    SortColumn::Hotkey => sa.hotkey.cmp(&sb.hotkey),
                    SortColumn::PlayCount => sa.play_count.cmp(&sb.play_count),
                };
                if self.sort_asc { ord } else { ord.reverse() }
            });
        }
        idxs
    }

    fn play_random_from(&mut self, category_filter: Option<&str>) {
        let candidates: Vec<String> = self
            .data
            .sounds
            .iter()
            .filter(|s| !s.missing)
            .filter(|s| category_filter.map(|c| s.category_id == c).unwrap_or(true))
            .map(|s| s.id.clone())
            .collect();
        if candidates.is_empty() {
            return;
        }
        let pick = self.next_pseudo_random(candidates.len());
        let id = candidates[pick].clone();
        self.selected_sound_id = Some(id.clone());
        self.play_sound_by_id(&id, false, true, 0.0);
    }

    fn toggle_recording(&mut self) {
        if self.snapshot.recording_active {
            match self.engine.stop_recording_to_dir(&self.paths.recordings_dir) {
                Ok(path) => {
                    let custom_title = self.rec_title.trim().to_string();
                    self.rec_title.clear();
                    self.add_paths(vec![path.clone()]);
                    if !custom_title.is_empty() {
                        let p_str = clean_win_path(&path);
                        if let Some(item) = self.data.sounds.iter_mut().find(|s| s.path == p_str) {
                            item.title = custom_title;
                        }
                        self.save_now(false);
                    }
                    self.show_toast("Запись сохранена в библиотеку", false);
                }
                Err(e) => self.show_toast(e, true),
            }
        } else {
            let dev = if self.rec_loopback {
                if !self.data.settings.rec_device.is_empty() {
                    self.data.settings.rec_device.clone()
                } else {
                    self.data.settings.primary_device.clone()
                }
            } else {
                if !self.data.settings.rec_device.is_empty() {
                    self.data.settings.rec_device.clone()
                } else {
                    self.data.settings.mic_device.clone()
                }
            };
            self.engine.start_recording(
                dev,
                self.rec_loopback,
                self.data.settings.rec_beep_enabled,
            );
        }
    }

    fn open_hotkey_capture(&mut self, target: CaptureTarget, label: impl Into<String>) {
        self.capture_target = Some(target);
        self.capture_opened_at = Instant::now();
        self.capture_label = label.into();
        self.capture_session.reset();
        self.capture_preview.clear();
        self.hotkeys.set_suspended(true);
    }

    fn finish_hotkey_capture(&mut self, hotkey: Option<String>) {
        self.capture_preview.clear();
        if let (Some(target), Some(hk)) = (self.capture_target.take(), hotkey) {
            let clean = normalize_hotkey(&hk);
            match target {
                CaptureTarget::Sound(id) => {
                    if let Some(s) = self.data.sounds.iter_mut().find(|s| s.id == id) {
                        s.hotkey = clean;
                    }
                }
                CaptureTarget::CategoryRandom(cid) => {
                    if let Some(c) = self.data.categories.iter_mut().find(|c| c.id == cid) {
                        c.hotkey = clean;
                    }
                }
                CaptureTarget::AutoKeyPtt => self.data.settings.auto_key_binding = clean,
                CaptureTarget::SpecialStop => self.data.settings.special_hotkeys.stop_all = clean,
                CaptureTarget::SpecialPause => self.data.settings.special_hotkeys.pause_resume = clean,
                CaptureTarget::SpecialNext => self.data.settings.special_hotkeys.play_next = clean,
                CaptureTarget::SpecialPrev => self.data.settings.special_hotkeys.play_prev = clean,
                CaptureTarget::SpecialRandom => self.data.settings.special_hotkeys.play_random = clean,
                CaptureTarget::SpecialMode => self.data.settings.special_hotkeys.cycle_play_mode = clean,
                CaptureTarget::SpecialToggleHk => self.data.settings.special_hotkeys.toggle_hotkeys = clean,
                CaptureTarget::SpecialToggleAutoKey => self.data.settings.special_hotkeys.toggle_auto_keys = clean,
                CaptureTarget::SpecialRecord => self.data.settings.special_hotkeys.toggle_record = clean,
                CaptureTarget::SpecialVolUp => self.data.settings.special_hotkeys.volume_up = clean,
                CaptureTarget::SpecialVolDown => self.data.settings.special_hotkeys.volume_down = clean,
            }
            self.save_now(false);
        } else {
            self.capture_target = None;
        }
        self.hotkeys.set_suspended(false);
    }

    fn import_from_soundpad(&mut self, apply_settings: bool) {
        match import_from_installed_soundpad(&mut self.data, apply_settings) {
            Ok(rep) => {
                if rep.settings_applied {
                    self.engine.sync_settings(&self.data.settings, true);
                }
                self.schedule_missing_metadata();
                self.save_now(false);
                self.show_toast(
                    format!(
                        "Из Soundpad перенесено: +{} зв., обновлено {}, настройки {}",
                        rep.sounds_added,
                        rep.sounds_updated,
                        if rep.settings_applied { "применены" } else { "не менялись" }
                    ),
                    false,
                );
            }
            Err(e) => self.show_toast(e, true),
        }
    }

    fn auto_bind_virtual_cable(&mut self) -> bool {
        self.devices = AudioEngine::list_devices();
        self.cable_status = AudioEngine::detect_virtual_cable();
        if let Some(vr) = self.cable_status.virtual_render.clone() {
            self.data.settings.secondary_device = vr;
            self.data.settings.mic_passthrough = true;
            if self.data.settings.mic_device.is_empty()
                || is_virtual_audio_name(&self.data.settings.mic_device)
            {
                if let Some(hw) = self.cable_status.hardware_mic.clone() {
                    self.data.settings.mic_device = hw;
                }
            }
            self.engine.sync_settings(&self.data.settings, true);
            self.save_now(false);
            return true;
        }
        false
    }

    fn start_vbcable_install(&mut self) {
        if self.vbcable_installing {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let dir = self.paths.data_dir.join("drivers").join("vbcable");
        self.vbcable_rx = Some(rx);
        self.vbcable_installing = true;
        self.show_toast("Загружаю VB-CABLE и запускаю установщик (подтвердите UAC)...", false);
        std::thread::spawn(move || {
            let res = download_and_launch_vbcable_installer(&dir);
            let _ = tx.send(res);
        });
    }

    fn pick_files_dialog(&mut self) {
        if let Some(files) = rfd::FileDialog::new()
            .set_title("Добавить аудиофайлы")
            .add_filter(
                "Аудиофайлы",
                &["mp3", "wav", "ogg", "flac", "m4a", "aac", "alac", "opus", "wma", "webm"],
            )
            .pick_files()
        {
            self.add_paths(files);
        }
    }

    fn pick_folder_dialog(&mut self) {
        if let Some(folder) = rfd::FileDialog::new()
            .set_title("Добавить папку со звуками")
            .pick_folder()
        {
            self.add_paths(vec![folder]);
        }
    }

    fn pick_import_spl(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Импорт плейлиста Soundpad (.spl)")
            .add_filter("Soundpad Soundlist", &["spl", "xml"])
            .pick_file()
        {
            self.add_paths(vec![path]);
        }
    }

    fn pick_export_spl(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Экспорт плейлиста Soundpad (.spl)")
            .set_file_name("soundlist.spl")
            .add_filter("Soundpad Soundlist", &["spl"])
            .save_file()
        {
            match export_spl_string(&self.data).and_then(|xml| fs::write(&path, xml).map_err(|e| e.to_string())) {
                Ok(()) => self.show_toast("Плейлист .spl сохранён", false),
                Err(e) => self.show_toast(e, true),
            }
        }
    }

    fn pick_export_bundle(&mut self) {
        if let Some(folder) = rfd::FileDialog::new()
            .set_title("Выберите пустую папку для переноса с файлами")
            .pick_folder()
        {
            match export_portable_bundle(&self.data, &folder) {
                Ok(n) => self.show_toast(format!("Экспортировано файлов: {n}"), false),
                Err(e) => self.show_toast(e, true),
            }
        }
    }
}

impl eframe::App for SounddeckApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.apply_theme(ctx);

        // Drain async audio metadata decoder results.
        let mut got_meta = false;
        while let Ok(res) = self.meta_rx.try_recv() {
            self.queued_meta_ids.remove(&res.sound_id);
            if let Some(item) = self.data.sounds.iter_mut().find(|s| s.id == res.sound_id) {
                item.duration = res.duration;
                item.sample_rate = res.sample_rate;
                item.channels = res.channels;
                item.format_name = res.format_name;
                item.file_size = res.file_size;
                item.measured_rms_db = res.rms_db;
                item.measured_peak_db = res.peak_db;
                item.peaks = res.peaks;
                item.missing = res.missing;
                got_meta = true;
            }
        }
        if got_meta {
            if !self.queued_meta_ids.is_empty() || self.data.sounds.iter().any(|s| !s.missing && s.peaks.is_empty()) {
                self.schedule_missing_metadata();
            }
            self.save_now(false);
        }

        // Sync UI metadata/settings changes produced on the background hotkey executor thread.
        let mut bg_save_needed = false;
        while let Ok(ev) = self.ui_sync_rx.try_recv() {
            match ev {
                UiSyncEvent::PlayedSound { id, select } => {
                    if let Some(item) = self.data.sounds.iter_mut().find(|s| s.id == id) {
                        item.play_count += 1;
                        item.missing = false;
                    }
                    if select {
                        self.selected_sound_id = Some(id);
                    }
                    bg_save_needed = true;
                }
                UiSyncEvent::MissingSound(id) => {
                    if let Some(item) = self.data.sounds.iter_mut().find(|s| s.id == id) {
                        item.missing = true;
                    }
                }
                UiSyncEvent::PlayModeChanged(mode) => {
                    self.data.settings.play_mode = mode;
                    bg_save_needed = true;
                }
                UiSyncEvent::HotkeysToggled(enabled) => {
                    self.data.settings.hotkeys_enabled = enabled;
                    self.tray.set_hotkeys_state(enabled);
                    bg_save_needed = true;
                }
                UiSyncEvent::AutoKeysToggled(enabled) => {
                    self.data.settings.auto_keys_enabled = enabled;
                    bg_save_needed = true;
                }
                UiSyncEvent::PrimaryVolumeChanged(vol) => {
                    self.data.settings.primary_volume = vol;
                    bg_save_needed = true;
                }
                UiSyncEvent::ToggleRecord => self.toggle_recording(),
                UiSyncEvent::ErrorToast(err) => self.show_toast(err, true),
            }
        }
        if bg_save_needed {
            self.save_now(false);
        }

        // Drain system tray commands.
        while let Ok(cmd) = self.tray_rx.try_recv() {
            match cmd {
                TrayCommand::OpenWindow => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayCommand::StopAll => self.engine.stop_all(),
                TrayCommand::ToggleHotkeys => {
                    self.data.settings.hotkeys_enabled = !self.data.settings.hotkeys_enabled;
                    self.save_now(false);
                }
                TrayCommand::ExitApp => {
                    self.exiting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        // Close-to-tray behavior.
        if ctx.input(|i| i.viewport().close_requested()) && !self.exiting {
            if self.data.settings.minimize_to_tray {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            } else {
                self.exiting = true;
            }
        }

        self.snapshot = self.engine.snapshot();
        self.sync_shared_view_only();

        if !self.is_admin && self.last_elevation_poll.elapsed() >= Duration::from_secs(2) {
            self.last_elevation_poll = Instant::now();
            if is_foreground_elevated() {
                self.elevated_game_detected = true;
            }
        }

        // Periodic 5-minute working backup just like Steam Soundpad.
        if self.last_backup_at.elapsed() >= Duration::from_secs(300) {
            self.last_backup_at = Instant::now();
            self.save_now(true);
        }

        // Handle Hotkey Capture modal polling.
        if self.capture_target.is_some()
            && self.capture_opened_at.elapsed() >= Duration::from_millis(180)
        {
            match self.capture_session.poll() {
                CapturePoll::Idle => {
                    self.capture_preview.clear();
                }
                CapturePoll::Holding { preview } => {
                    self.capture_preview = preview;
                }
                CapturePoll::Captured { hotkey } => {
                    self.finish_hotkey_capture(Some(hotkey));
                }
                CapturePoll::Cancelled => {
                    self.finish_hotkey_capture(None);
                }
            }
        }

        if let Some((_, _, t)) = &self.toast_msg {
            if t.elapsed() >= Duration::from_secs(3) {
                self.toast_msg = None;
            }
        }

        if let Some(rx) = &self.vbcable_rx {
            if let Ok(res) = rx.try_recv() {
                self.vbcable_installing = false;
                self.vbcable_rx = None;
                match res {
                    Ok(msg) => {
                        if self.auto_bind_virtual_cable() {
                            self.show_toast(
                                "VB-CABLE подключён! Выберите CABLE Output микрофоном в Discord / Windows.",
                                false,
                            );
                        } else {
                            self.show_toast(msg, false);
                        }
                    }
                    Err(e) => self.show_toast(e, true),
                }
            }
        }

        if !self.snapshot.secondary_active
            && self.data.settings.secondary_device.is_empty()
            && self.last_cable_poll.elapsed() >= Duration::from_secs(3)
        {
            self.last_cable_poll = Instant::now();
            let st = AudioEngine::detect_virtual_cable();
            if st.virtual_render.is_some() {
                self.auto_bind_virtual_cable();
            } else {
                self.cable_status = st;
            }
        }

        if !self.snapshot.active_voices.is_empty()
            || self.snapshot.recording_active
            || self.snapshot.voice_test_active
            || self.data.settings.mic_passthrough
            || self.capture_target.is_some()
        {
            ctx.request_repaint_after(Duration::from_millis(33));
        } else if !self.queued_meta_ids.is_empty() || self.toast_msg.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        } else {
            let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
            ctx.request_repaint_after(Duration::from_millis(if minimized { 1000 } else { 250 }));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let c = ThemeColors::for_mode(self.data.settings.dark_theme);

        // Handle Windows Explorer file drops onto the native window.
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            self.add_paths(dropped);
        }

        // Ctrl+F shortcut to focus search, plus keyboard controls when not editing text.
        let focus_search = ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::F));
        let modal_open = self.capture_target.is_some()
            || self.new_cat_open
            || self.rename_cat_id.is_some()
            || self.clear_confirm_open
            || self.settings_open
            || self.recorder_open;

        if !modal_open && !ctx.egui_wants_keyboard_input() {
            if ctx.input(|i| i.key_pressed(egui::Key::Space)) {
                self.engine.toggle_pause();
            } else if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                if let Some(sid) = self.selected_sound_id.clone() {
                    self.play_sound_by_id(&sid, false, false, 0.0);
                }
            } else if ctx.input(|i| i.key_pressed(egui::Key::Delete)) {
                if let Some(sid) = self.selected_sound_id.clone() {
                    self.remove_sound_by_id(&sid);
                }
            }
        }

        self.render_top_bar(ui, &c, focus_search);
        self.render_bottom_dock(ui, &c);
        self.render_sidebar(ui, &c);
        if self.inspector_open {
            self.render_inspector(ui, &c);
        }
        self.render_central(ui, &c);

        self.render_modals(&ctx, &c);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.default_mic_switched_to_cable {
            let _ = set_windows_audio_routing(false);
        }
        self.executor_stop.store(true, Ordering::Release);
        self.hotkeys.stop();
        self.engine.shutdown();
        self.tray.stop();
        let _ = save_library(&self.paths, &self.data, true);
    }
}

impl SounddeckApp {
    fn render_top_bar(&mut self, ui: &mut egui::Ui, c: &ThemeColors, focus_search: bool) {
        egui::Panel::top("top_bar")
            .frame(
                egui::Frame::new()
                    .fill(c.bg_panel)
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .stroke(egui::Stroke::new(1.0, c.border)),
            )
            .show(ui, |ui| {
                let avail_w = ui.available_width();
                let show_folder_btn = avail_w >= 880.0;
                let search_w = (avail_w - 690.0).clamp(130.0, 230.0);

                let mut l_files = false;
                let mut l_folder = false;
                let mut l_import_spl = false;
                let mut l_import_soundpad = false;
                let mut l_export_spl = false;
                let mut l_export_bundle = false;
                let mut l_backup_settings = false;
                let mut l_clear = false;
                let mut l_exit = false;

                let mut r_files = false;
                let mut r_folder = false;
                let mut r_toggle_theme = false;
                let mut r_settings = false;
                let mut r_recorder = false;
                let mut new_view_mode: Option<ViewMode> = None;

                let dark_theme = self.data.settings.dark_theme;
                let cur_view_mode = self.data.settings.view_mode;
                let rec_active = self.snapshot.recording_active;
                let rec_elapsed = self.snapshot.recording_elapsed;
                let search_query = &mut self.search_query;

                egui::Sides::new().spacing(10.0).show(
                    ui,
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;

                        ui.menu_button("Файл", |ui| {
                            if ui.button("Добавить файлы...").clicked() {
                                ui.close();
                                l_files = true;
                            }
                            if ui.button("Добавить папку...").clicked() {
                                ui.close();
                                l_folder = true;
                            }
                            ui.separator();
                            if ui.button("Импорт плейлиста (.spl)...").clicked() {
                                ui.close();
                                l_import_spl = true;
                            }
                            if ui.button("Импорт из установленного Soundpad").clicked() {
                                ui.close();
                                l_import_soundpad = true;
                            }
                            if ui.button("Экспорт плейлиста (.spl)...").clicked() {
                                ui.close();
                                l_export_spl = true;
                            }
                            if ui.button("Экспортировать с файлами в папку...").clicked() {
                                ui.close();
                                l_export_bundle = true;
                            }
                            ui.separator();
                            if ui.button("Настройки и резервные копии").clicked() {
                                ui.close();
                                l_backup_settings = true;
                            }
                            if ui.button("Очистить список звуков").clicked() {
                                ui.close();
                                l_clear = true;
                            }
                            ui.separator();
                            if ui.button("Выход").clicked() {
                                ui.close();
                                l_exit = true;
                            }
                        });

                        ui.separator();
                        ui.label(
                            egui::RichText::new("Sounddeck")
                                .strong()
                                .size(15.5)
                                .color(c.text_primary),
                        );

                        let search_resp = ui.add(
                            egui::TextEdit::singleline(search_query)
                                .hint_text("Поиск (Ctrl+F)")
                                .desired_width(search_w),
                        );
                        if focus_search {
                            search_resp.request_focus();
                        }
                        if !search_query.is_empty() && ui.small_button("×").clicked() {
                            search_query.clear();
                        }
                    },
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;

                        let theme_lbl = if dark_theme { "Светлая" } else { "Тёмная" };
                        if ui.button(theme_lbl).clicked() {
                            r_toggle_theme = true;
                        }

                        if ui.button("Настройки").clicked() {
                            r_settings = true;
                        }

                        let rec_txt = if rec_active {
                            format!("Стоп ({rec_elapsed:.1} с)")
                        } else {
                            "Запись".to_string()
                        };
                        let rec_btn = egui::Button::new(
                            egui::RichText::new(rec_txt).color(if rec_active {
                                egui::Color32::WHITE
                            } else {
                                c.text_primary
                            }),
                        )
                        .fill(if rec_active { c.danger } else { c.bg_elevated });
                        if ui.add(rec_btn).clicked() {
                            r_recorder = true;
                        }

                        if show_folder_btn && ui.button("+ Папка").clicked() {
                            r_folder = true;
                        }

                        let add_btn = egui::Button::new(
                            egui::RichText::new("+ Файлы").strong().color(c.accent_ink),
                        )
                        .fill(c.accent);
                        if ui.add(add_btn).clicked() {
                            r_files = true;
                        }

                        let is_grid = cur_view_mode == ViewMode::Grid;
                        if ui.selectable_label(is_grid, "Плитка").clicked() {
                            new_view_mode = Some(ViewMode::Grid);
                        }
                        if ui.selectable_label(!is_grid, "Список").clicked() {
                            new_view_mode = Some(ViewMode::Table);
                        }
                    },
                );

                if l_files || r_files {
                    self.pick_files_dialog();
                }
                if l_folder || r_folder {
                    self.pick_folder_dialog();
                }
                if l_import_spl {
                    self.pick_import_spl();
                }
                if l_import_soundpad {
                    self.import_from_soundpad(true);
                }
                if l_export_spl {
                    self.pick_export_spl();
                }
                if l_export_bundle {
                    self.pick_export_bundle();
                }
                if l_backup_settings {
                    self.devices = AudioEngine::list_devices();
                    self.settings_open = true;
                    self.settings_tab = SettingsTab::RecorderBackup;
                }
                if l_clear {
                    self.clear_confirm_open = true;
                }
                if l_exit {
                    self.exiting = true;
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
                if r_toggle_theme {
                    self.data.settings.dark_theme = !self.data.settings.dark_theme;
                    self.save_now(false);
                }
                if r_settings {
                    self.devices = AudioEngine::list_devices();
                    self.settings_open = true;
                }
                if r_recorder {
                    self.devices = AudioEngine::list_devices();
                    self.recorder_open = true;
                }
                if let Some(vm) = new_view_mode {
                    self.data.settings.view_mode = vm;
                    self.save_now(false);
                }
            });
    }

    fn render_sidebar(&mut self, ui: &mut egui::Ui, c: &ThemeColors) {
        egui::Panel::left("sidebar")
            .resizable(false)
            .exact_size(236.0)
            .frame(
                egui::Frame::new()
                    .fill(c.bg_panel)
                    .inner_margin(egui::Margin::same(12))
                    .stroke(egui::Stroke::new(1.0, c.border)),
            )
            .show(ui, |ui| {
                egui::Panel::bottom("sidebar_bottom")
                    .resizable(false)
                    .frame(egui::Frame::new().fill(c.bg_panel).inner_margin(egui::Margin::symmetric(0, 6)))
                    .show(ui, |ui| {
                        ui.separator();
                        ui.add_space(4.0);
                        let mut hk_on = self.data.settings.hotkeys_enabled;
                        if ui.checkbox(&mut hk_on, "Глобальные клавиши").changed() {
                            self.data.settings.hotkeys_enabled = hk_on;
                            self.save_now(false);
                        }
                        let mut ak_on = self.data.settings.auto_keys_enabled;
                        if ui.checkbox(&mut ak_on, "Auto Keys (PTT)").changed() {
                            self.data.settings.auto_keys_enabled = ak_on;
                            self.save_now(false);
                        }
                        let stop_lbl = if self.data.settings.special_hotkeys.stop_all.is_empty() {
                            "Стоп: не задан".to_string()
                        } else {
                            format!(
                                "Стоп: {}",
                                format_hotkey_compact(&self.data.settings.special_hotkeys.stop_all)
                            )
                        };
                        ui.label(egui::RichText::new(stop_lbl).small().color(c.text_muted))
                            .on_hover_text(hotkey_tooltip(&self.data.settings.special_hotkeys.stop_all));
                        if self.is_admin {
                            ui.label(
                                egui::RichText::new("Режим: Администратор")
                                    .small()
                                    .color(c.live),
                            );
                        } else if self.elevated_game_detected {
                            if ui
                                .small_button(
                                    egui::RichText::new("Перезапуск от админа (для игры)")
                                        .color(c.accent),
                                )
                                .on_hover_text("Обнаружено окно от администратора: перезапустите Sounddeck с правами администратора, чтобы бинды работали поверх него")
                                .clicked()
                            {
                                match relaunch_as_admin() {
                                    Ok(()) => {
                                        self.exiting = true;
                                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                                    }
                                    Err(e) => self.show_toast(e, true),
                                }
                            }
                        }
                    });

                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.label(egui::RichText::new("Библиотека").small().strong().color(c.text_muted));
                    ui.add_space(4.0);

                    let total_cnt = self.data.sounds.len();
                    let hk_cnt = self.data.sounds.iter().filter(|s| !s.hotkey.is_empty()).count();

                    if ui
                        .selectable_label(
                            self.filter == SidebarFilter::All,
                            format!("Все звуки ({total_cnt})"),
                        )
                        .clicked()
                    {
                        self.filter = SidebarFilter::All;
                    }
                    if ui
                        .selectable_label(
                            self.filter == SidebarFilter::WithHotkeys,
                            format!("С клавишами ({hk_cnt})"),
                        )
                        .clicked()
                    {
                        self.filter = SidebarFilter::WithHotkeys;
                    }

                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Категории").small().strong().color(c.text_muted));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("+").on_hover_text("Новая категория").clicked() {
                                self.new_cat_name.clear();
                                self.new_cat_open = true;
                            }
                        });
                    });
                    ui.add_space(4.0);

                    let mut action_cat_select: Option<String> = None;
                    let mut action_cat_random: Option<String> = None;
                    let mut action_cat_delete: Option<String> = None;
                    let mut action_cat_hk: Option<(String, String)> = None;
                    let mut action_cat_rename: Option<(String, String)> = None;

                    for cat in &self.data.categories {
                        let count = self
                            .data
                            .sounds
                            .iter()
                            .filter(|s| s.category_id == cat.id)
                            .count();
                        let active = self.filter == SidebarFilter::Category
                            && self.selected_category_id == cat.id;

                        ui.horizontal(|ui| {
                            let dot_color = parse_hex_color(&cat.color).unwrap_or(c.accent);
                            let (dot_slot, _) = ui.allocate_exact_size(egui::vec2(10.0, 18.0), egui::Sense::hover());
                            let square = egui::Rect::from_center_size(dot_slot.center(), egui::vec2(8.0, 8.0));
                            ui.painter().rect_filled(square, 2.0, dot_color);

                            let label = if cat.hotkey.is_empty() {
                                format!("{} ({count})", cat.name)
                            } else {
                                format!("{} ({count}) [{}]", cat.name, format_hotkey_compact(&cat.hotkey))
                            };
                            let mut resp = ui.selectable_label(active, label);
                            if !cat.hotkey.is_empty() {
                                resp = resp.on_hover_text(hotkey_tooltip(&cat.hotkey));
                            }
                            if resp.clicked() {
                                action_cat_select = Some(cat.id.clone());
                            }
                            resp.context_menu(|ui| {
                                if ui.button("Случайный звук из категории").clicked() {
                                    ui.close();
                                    action_cat_random = Some(cat.id.clone());
                                }
                                if ui.button("Клавиша случайного звука...").clicked() {
                                    ui.close();
                                    action_cat_hk = Some((cat.id.clone(), cat.name.clone()));
                                }
                                if ui.button("Переименовать").clicked() {
                                    ui.close();
                                    action_cat_rename = Some((cat.id.clone(), cat.name.clone()));
                                }
                                if cat.id != "general" && ui.button("Удалить категорию").clicked() {
                                    ui.close();
                                    action_cat_delete = Some(cat.id.clone());
                                }
                            });
                        });
                    }

                    if let Some(cid) = action_cat_select {
                        self.filter = SidebarFilter::Category;
                        self.selected_category_id = cid;
                    }

                    if let Some(cid) = action_cat_random {
                        self.play_random_from(Some(&cid));
                    }
                    if let Some((cid, cname)) = action_cat_hk {
                        self.open_hotkey_capture(
                            CaptureTarget::CategoryRandom(cid),
                            format!("Случайный звук: {cname}"),
                        );
                    }
                    if let Some((cid, cname)) = action_cat_rename {
                        self.rename_cat_id = Some(cid);
                        self.rename_cat_buf = cname;
                    }
                    if let Some(cid) = action_cat_delete {
                        self.data.categories.retain(|x| x.id != cid);
                        for s in &mut self.data.sounds {
                            if s.category_id == cid {
                                s.category_id = "general".to_string();
                            }
                        }
                        if self.selected_category_id == cid {
                            self.filter = SidebarFilter::All;
                        }
                        self.save_now(false);
                    }

                    if self.data.settings.numpad_grid.enabled {
                        ui.add_space(12.0);
                        let m = if self.data.settings.numpad_grid.modifier.is_empty() {
                            "Numpad 1-9".to_string()
                        } else {
                            format!("{} + Numpad 1-9", self.data.settings.numpad_grid.modifier)
                        };
                        ui.label(egui::RichText::new(format!("Сетка: {m}")).small().color(c.accent));
                    }
                });
            });
    }

    fn render_bottom_dock(&mut self, ui: &mut egui::Ui, c: &ThemeColors) {
        egui::Panel::bottom("transport_dock")
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(c.bg_panel)
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .stroke(egui::Stroke::new(1.0, c.border)),
            )
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;

                    // Transport controls.
                    let pause_lbl = if self.snapshot.active_voices.iter().any(|v| v.paused) {
                        "Продолжить"
                    } else {
                        "Пауза"
                    };
                    if ui.button(pause_lbl).clicked() {
                        self.engine.toggle_pause();
                    }
                    let stop_btn = egui::Button::new(
                        egui::RichText::new("Стоп").strong().color(egui::Color32::WHITE),
                    )
                    .fill(c.danger);
                    if ui.add(stop_btn).clicked() {
                        self.engine.stop_all();
                    }

                    // Active sound & custom painted seek bar.
                    ui.vertical(|ui| {
                        ui.set_width(210.0);
                        if let Some(lead) = self.snapshot.active_voices.last().cloned() {
                            let label = if self.snapshot.active_voices.len() > 1 {
                                format!(
                                    "{} (+{})  {} / {}",
                                    lead.title,
                                    self.snapshot.active_voices.len() - 1,
                                    fmt_time(lead.position_sec),
                                    fmt_time(lead.duration_sec)
                                )
                            } else {
                                format!(
                                    "{}  {} / {}",
                                    lead.title,
                                    fmt_time(lead.position_sec),
                                    fmt_time(lead.duration_sec)
                                )
                            };
                            ui.add(egui::Label::new(egui::RichText::new(label).strong()).truncate());
                            if let Some(new_pos) = draw_seek_bar(ui, 210.0, lead.position_sec, lead.duration_sec, true, c) {
                                self.engine.seek(new_pos);
                            }
                        } else {
                            ui.add(egui::Label::new(egui::RichText::new("Готово к воспроизведению").color(c.text_secondary)).truncate());
                            draw_seek_bar(ui, 210.0, 0.0, 1.0, false, c);
                        }
                    });

                    ui.separator();

                    // Play Mode switcher (Steam Soundpad's Speakers+Mic / Speakers / Mic status bar control).
                    ui.vertical(|ui| {
                        let mode_lbl = self.data.settings.play_mode.label();
                        if ui
                            .button(format!("Режим: {mode_lbl}"))
                            .on_hover_text("Нажмите, чтобы переключить режим вывода звука")
                            .clicked()
                        {
                            self.data.settings.play_mode = self.data.settings.play_mode.next();
                            self.engine.sync_settings(&self.data.settings, false);
                            self.save_now(false);
                        }
                        let mut overlap = self.data.settings.overlap_mode;
                        if ui.checkbox(&mut overlap, "Наложение звуков").changed() {
                            self.data.settings.overlap_mode = overlap;
                            self.save_now(false);
                        }
                    });

                    ui.separator();

                    // Dual Output Mixers + VU meters.
                    ui.vertical(|ui| {
                        ui.spacing_mut().slider_width = 88.0;
                        ui.horizontal(|ui| {
                            let muted = self.data.settings.primary_muted;
                            if ui.small_button(if muted { "Динамики (выкл)" } else { "Динамики" }).clicked() {
                                self.data.settings.primary_muted = !muted;
                                self.engine.sync_settings(&self.data.settings, false);
                                self.save_now(false);
                            }
                            let mut vol = self.data.settings.primary_volume as f32;
                            if ui
                                .add(egui::Slider::new(&mut vol, 0.0..=200.0).suffix("%"))
                                .changed()
                            {
                                self.data.settings.primary_volume = vol.round() as u16;
                                self.engine.sync_settings(&self.data.settings, false);
                                self.save_now(false);
                            }
                        });
                        draw_vu_bar_w(ui, 190.0, self.snapshot.meter_primary, c);
                    });

                    ui.vertical(|ui| {
                        ui.spacing_mut().slider_width = 88.0;
                        ui.horizontal(|ui| {
                            let muted = self.data.settings.secondary_muted;
                            let title = if !self.snapshot.secondary_active {
                                "Discord/Игры (выкл)"
                            } else if muted {
                                "Discord/Игры (mute)"
                            } else {
                                "Discord/Игры"
                            };
                            let sec_tip = if self.snapshot.secondary_active {
                                format!("Трансляция активна -> {}\nНажмите для Mute", self.snapshot.secondary_name)
                            } else {
                                "Виртуальный микрофон не подключён (звуки слышны только вам).\nНажмите, чтобы настроить VB-CABLE.".to_string()
                            };
                            if ui.small_button(title).on_hover_text(sec_tip).clicked() {
                                if !self.snapshot.secondary_active {
                                    self.devices = AudioEngine::list_devices();
                                    self.cable_status = AudioEngine::detect_virtual_cable();
                                    self.settings_open = true;
                                    self.settings_tab = SettingsTab::Audio;
                                } else {
                                    self.data.settings.secondary_muted = !muted;
                                    self.engine.sync_settings(&self.data.settings, false);
                                    self.save_now(false);
                                }
                            }
                            let mut vol = self.data.settings.secondary_volume as f32;
                            if ui
                                .add(egui::Slider::new(&mut vol, 0.0..=200.0).suffix("%"))
                                .changed()
                            {
                                self.data.settings.secondary_volume = vol.round() as u16;
                                self.engine.sync_settings(&self.data.settings, false);
                                self.save_now(false);
                            }
                        });
                        draw_vu_bar_w(ui, 190.0, self.snapshot.meter_secondary, c);
                    });
                });
            });
    }

    fn render_central(&mut self, ui: &mut egui::Ui, c: &ThemeColors) {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(c.bg_app).inner_margin(egui::Margin::same(14)))
            .show(ui, |ui| {
                // Warnings banner.
                if !self.snapshot.warnings.is_empty() {
                    egui::Frame::new()
                        .fill(egui::Color32::from_rgba_unmultiplied(224, 85, 85, 34))
                        .stroke(egui::Stroke::new(1.0, c.danger))
                        .corner_radius(8)
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.label(self.snapshot.warnings.join("  "));
                        });
                    ui.add_space(8.0);
                }

                // Toast message.
                if let Some((msg, is_err, _)) = &self.toast_msg {
                    let stroke = if *is_err { c.danger } else { c.live };
                    egui::Frame::new()
                        .fill(c.bg_elevated)
                        .stroke(egui::Stroke::new(1.0, stroke))
                        .corner_radius(6)
                        .inner_margin(egui::Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.label(msg);
                        });
                    ui.add_space(6.0);
                }

                // Virtual Mic / Discord & Games setup banner when secondary output is missing.
                if self.data.settings.play_mode.targets_mic()
                    && !self.snapshot.secondary_active
                    && !self.mic_banner_dismissed
                {
                    let has_vc = self.cable_status.virtual_render.is_some();
                    egui::Frame::new()
                        .fill(c.accent_soft)
                        .stroke(egui::Stroke::new(1.0, c.accent))
                        .corner_radius(8)
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                if has_vc {
                                    let vc_name = self.cable_status.virtual_render.as_deref().unwrap_or("VB-CABLE");
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "Найден виртуальный кабель ({vc_name}), но микширование для Discord/игр ещё не подключено."
                                        ))
                                        .color(c.text_primary),
                                    );
                                    if ui.button("Подключить микрофон").clicked() {
                                        if self.auto_bind_virtual_cable() {
                                            self.show_toast("Виртуальный кабель подключён! Выберите CABLE Output в Discord.", false);
                                        }
                                    }
                                } else {
                                    ui.label(
                                        egui::RichText::new(
                                            "Discord и игры сейчас не слышат звуки: Windows изолирует микрофон от обычных программ. Установите бесплатный виртуальный драйвер VB-CABLE:",
                                        )
                                        .color(c.text_primary),
                                    );
                                    let btn_lbl = if self.vbcable_installing {
                                        "Идёт установка VB-CABLE..."
                                    } else {
                                        "Установить VB-CABLE (1 клик)"
                                    };
                                    let install_btn = egui::Button::new(
                                        egui::RichText::new(btn_lbl).strong().color(c.accent_ink),
                                    )
                                    .fill(c.accent);
                                    if ui
                                        .add_enabled(!self.vbcable_installing, install_btn)
                                        .clicked()
                                    {
                                        self.start_vbcable_install();
                                    }
                                }
                                if ui.button("Настроить аудио").clicked() {
                                    self.devices = AudioEngine::list_devices();
                                    self.cable_status = AudioEngine::detect_virtual_cable();
                                    self.settings_open = true;
                                    self.settings_tab = SettingsTab::Audio;
                                }
                                if ui.small_button("×").on_hover_text("Скрыть подсказку").clicked() {
                                    self.mic_banner_dismissed = true;
                                }
                            });
                        });
                    ui.add_space(8.0);
                }

                let visible_indices = self.filtered_sound_indices();
                let header_title = match self.filter {
                    SidebarFilter::All => "Все звуки".to_string(),
                    SidebarFilter::WithHotkeys => "С горячими клавишами".to_string(),
                    SidebarFilter::Category => self
                        .data
                        .categories
                        .iter()
                        .find(|x| x.id == self.selected_category_id)
                        .map(|x| x.name.clone())
                        .unwrap_or_else(|| "Категория".to_string()),
                };

                ui.horizontal(|ui| {
                    ui.heading(header_title);
                    ui.label(
                        egui::RichText::new(format!("({} шт.)", visible_indices.len()))
                            .color(c.text_muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.sort_col != SortColumn::Manual && ui.small_button("Сброс сортировки").clicked() {
                            self.sort_col = SortColumn::Manual;
                        }
                        if ui.small_button("Случайный звук").clicked() {
                            let cf = if self.filter == SidebarFilter::Category {
                                Some(self.selected_category_id.clone())
                            } else {
                                None
                            };
                            self.play_random_from(cf.as_deref());
                        }
                    });
                });
                ui.add_space(6.0);

                if visible_indices.is_empty() {
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            ui.add_space(60.0);
                            let empty_title = if !self.search_query.trim().is_empty() {
                                "По запросу ничего не найдено"
                            } else {
                                "Список звуков пуст"
                            };
                            ui.label(egui::RichText::new(empty_title).size(17.0).strong());
                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new(
                                    "Перетащите аудиофайлы, папки или плейлист .spl в окно, либо добавьте их через кнопки выше.",
                                )
                                .color(c.text_secondary),
                            );
                            ui.add_space(12.0);
                            let row_w = if self.soundpad_detected { 392.0 } else { 268.0 };
                            ui.allocate_ui(egui::vec2(row_w, 34.0), |ui| {
                                ui.horizontal(|ui| {
                                    let add_btn = egui::Button::new(
                                        egui::RichText::new("+ Добавить файлы").strong().color(c.accent_ink),
                                    )
                                    .fill(c.accent);
                                    if ui.add_sized([140.0, 30.0], add_btn).clicked() {
                                        self.pick_files_dialog();
                                    }
                                    if ui.add_sized([116.0, 30.0], egui::Button::new("Импорт .spl")).clicked() {
                                        self.pick_import_spl();
                                    }
                                    if self.soundpad_detected
                                        && ui
                                            .add_sized([116.0, 30.0], egui::Button::new("Из Soundpad"))
                                            .on_hover_text("Перенести все звуки, клавиши и настройки из установленного Soundpad")
                                            .clicked()
                                    {
                                        self.import_from_soundpad(true);
                                    }
                                });
                            });
                        });
                    });
                    return;
                }

                match self.data.settings.view_mode {
                    ViewMode::Table => self.render_sound_table(ui, c, &visible_indices),
                    ViewMode::Grid => self.render_pad_grid(ui, c, &visible_indices),
                }
            });
    }

    fn render_sound_table(&mut self, ui: &mut egui::Ui, c: &ThemeColors, visible: &[usize]) {
        let avail_w = ui.available_width();
        let show_cat = avail_w >= 640.0;
        let show_plays = avail_w >= 730.0;
        let fixed_w = 32.0 + 32.0 + 60.0 + 128.0 + 96.0 + if show_cat { 104.0 } else { 0.0 } + if show_plays { 60.0 } else { 0.0 };
        let title_w = (avail_w - fixed_w - 28.0).max(110.0);

        // Sortable header row.
        ui.horizontal(|ui| {
            ui.add_sized([30.0, 24.0], egui::Label::new(egui::RichText::new("#").small().color(c.text_muted)));
            let mut cols: Vec<(&str, SortColumn, f32)> = vec![
                ("Название", SortColumn::Title, title_w + 34.0),
            ];
            if show_cat {
                cols.push(("Категория", SortColumn::Category, 100.0));
            }
            cols.push(("Время", SortColumn::Duration, 58.0));
            cols.push(("Клавиша", SortColumn::Hotkey, 128.0));
            if show_plays {
                cols.push(("Повторы", SortColumn::PlayCount, 58.0));
            }

            for (lbl, col, w) in cols {
                let arrow = if self.sort_col == col {
                    if self.sort_asc { " ^" } else { " v" }
                } else {
                    ""
                };
                if ui
                    .add_sized([w, 24.0], egui::Button::new(format!("{lbl}{arrow}")).frame(false))
                    .clicked()
                {
                    if self.sort_col == col {
                        self.sort_asc = !self.sort_asc;
                    } else {
                        self.sort_col = col;
                        self.sort_asc = true;
                    }
                }
            }
            ui.label(egui::RichText::new("Действия").small().color(c.text_muted));
        });
        ui.separator();

        let playing_set: HashSet<&str> = self
            .snapshot
            .active_voices
            .iter()
            .map(|v| v.sound_id.as_str())
            .collect();

        let mut req_select: Option<String> = None;
        let mut req_play: Option<String> = None;
        let mut req_stop = false;
        let mut req_edit: Option<String> = None;
        let mut req_del: Option<String> = None;
        let mut req_hk: Option<(String, String)> = None;
        let mut req_move_cat: Option<(String, String)> = None;
        let mut req_shift: Option<(String, isize)> = None;
        let mut req_reveal: Option<String> = None;

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for (row_num, &idx) in visible.iter().enumerate() {
                let sound = &self.data.sounds[idx];
                let is_playing = playing_set.contains(sound.id.as_str());
                let is_selected = self.selected_sound_id.as_deref() == Some(sound.id.as_str());

                let bg = if is_playing {
                    c.accent_soft
                } else if is_selected {
                    c.bg_elevated
                } else {
                    c.bg_panel
                };

                let frame_resp = egui::Frame::new()
                    .fill(bg)
                    .corner_radius(6)
                    .inner_margin(egui::Margin::symmetric(8, 5))
                    .stroke(egui::Stroke::new(
                        if is_playing { 1.0 } else { 0.5 },
                        if is_playing { c.accent } else { c.border },
                    ))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.add_sized(
                                [26.0, 26.0],
                                egui::Label::new(
                                    egui::RichText::new(format!("{}", row_num + 1))
                                        .monospace()
                                        .color(c.text_muted),
                                ),
                            );

                            let play_btn_lbl = if is_playing { "■" } else { "▶" };
                            if ui.add_sized([28.0, 26.0], egui::Button::new(play_btn_lbl)).clicked() {
                                if is_playing {
                                    req_stop = true;
                                } else {
                                    req_play = Some(sound.id.clone());
                                }
                            }

                            let title_str = if sound.missing {
                                format!("{} (нет файла)", sound.title)
                            } else {
                                sound.title.clone()
                            };
                            let title_resp = ui.add_sized(
                                [title_w, 26.0],
                                egui::Label::new(egui::RichText::new(title_str).strong().color(
                                    if sound.missing { c.danger } else { c.text_primary },
                                ))
                                .truncate()
                                .sense(egui::Sense::click()),
                            );
                            if title_resp.clicked() {
                                req_select = Some(sound.id.clone());
                            }
                            if title_resp.double_clicked() {
                                req_play = Some(sound.id.clone());
                            }

                            if show_cat {
                                let cat_name = self
                                    .data
                                    .categories
                                    .iter()
                                    .find(|x| x.id == sound.category_id)
                                    .map(|x| x.name.as_str())
                                    .unwrap_or("Общие");
                                ui.add_sized(
                                    [98.0, 26.0],
                                    egui::Label::new(egui::RichText::new(cat_name).color(c.text_secondary))
                                        .truncate(),
                                );
                            }

                            ui.add_sized(
                                [56.0, 26.0],
                                egui::Label::new(
                                    egui::RichText::new(fmt_time(sound.effective_duration())).monospace(),
                                ),
                            );

                            let hk_lbl = if sound.hotkey.is_empty() {
                                "Назначить".to_string()
                            } else {
                                format_hotkey_compact(&sound.hotkey)
                            };
                            let hk_btn = egui::Button::new(
                                egui::RichText::new(hk_lbl).color(if sound.hotkey.is_empty() {
                                    c.text_muted
                                } else {
                                    c.text_primary
                                }),
                            )
                            .truncate();
                            if ui
                                .add_sized([124.0, 26.0], hk_btn)
                                .on_hover_text(hotkey_tooltip(&sound.hotkey))
                                .clicked()
                            {
                                req_hk = Some((sound.id.clone(), sound.title.clone()));
                            }

                            if show_plays {
                                ui.add_sized(
                                    [54.0, 26.0],
                                    egui::Label::new(
                                        egui::RichText::new(format!("{}", sound.play_count))
                                            .monospace()
                                            .color(c.text_muted),
                                    ),
                                );
                            }

                            if ui.small_button("Ред.").on_hover_text("Редактор звука").clicked() {
                                req_edit = Some(sound.id.clone());
                            }
                            if ui.small_button("Уд.").on_hover_text("Удалить из списка").clicked() {
                                req_del = Some(sound.id.clone());
                            }
                        });
                    });

                frame_resp.response.context_menu(|ui| {
                    if ui.button(if is_playing { "Остановить" } else { "Воспроизвести" }).clicked() {
                        ui.close();
                        if is_playing {
                            req_stop = true;
                        } else {
                            req_play = Some(sound.id.clone());
                        }
                    }
                    if ui.button("Назначить клавишу...").clicked() {
                        ui.close();
                        req_hk = Some((sound.id.clone(), sound.title.clone()));
                    }
                    if ui.button("Редактировать звук").clicked() {
                        ui.close();
                        req_edit = Some(sound.id.clone());
                    }
                    ui.separator();
                    if ui.button("Переместить вверх").clicked() {
                        ui.close();
                        req_shift = Some((sound.id.clone(), -1));
                    }
                    if ui.button("Переместить вниз").clicked() {
                        ui.close();
                        req_shift = Some((sound.id.clone(), 1));
                    }
                    ui.menu_button("Переместить в категорию", |ui| {
                        for cat in &self.data.categories {
                            if ui.button(&cat.name).clicked() {
                                ui.close();
                                req_move_cat = Some((sound.id.clone(), cat.id.clone()));
                            }
                        }
                    });
                    ui.separator();
                    if ui.button("Открыть файл в Проводнике").clicked() {
                        ui.close();
                        req_reveal = Some(sound.path.clone());
                    }
                    if ui.button("Удалить из списка").clicked() {
                        ui.close();
                        req_del = Some(sound.id.clone());
                    }
                });
                ui.add_space(4.0);
            }
        });

        if let Some(id) = req_select {
            self.selected_sound_id = Some(id);
        }
        if req_stop {
            self.engine.stop_all();
        }
        if let Some(id) = req_play {
            self.selected_sound_id = Some(id.clone());
            self.play_sound_by_id(&id, false, false, 0.0);
        }
        if let Some(id) = req_edit {
            self.selected_sound_id = Some(id);
            self.inspector_open = true;
        }
        if let Some((id, title)) = req_hk {
            self.open_hotkey_capture(CaptureTarget::Sound(id), format!("Клавиша для: {title}"));
        }
        if let Some((id, cid)) = req_move_cat {
            if let Some(s) = self.data.sounds.iter_mut().find(|x| x.id == id) {
                s.category_id = cid;
                self.save_now(false);
            }
        }
        if let Some((id, dir)) = req_shift {
            if let Some(i) = self.data.sounds.iter().position(|x| x.id == id) {
                let target = (i as isize + dir).clamp(0, (self.data.sounds.len() - 1) as isize) as usize;
                if target != i {
                    self.data.sounds.swap(i, target);
                    self.sort_col = SortColumn::Manual;
                    self.save_now(false);
                }
            }
        }
        if let Some(path) = req_reveal {
            reveal_in_explorer(&path);
        }
        if let Some(id) = req_del {
            self.remove_sound_by_id(&id);
        }
    }

    fn render_pad_grid(&mut self, ui: &mut egui::Ui, c: &ThemeColors, visible: &[usize]) {
        let playing_set: HashSet<&str> = self
            .snapshot
            .active_voices
            .iter()
            .map(|v| v.sound_id.as_str())
            .collect();
        let cols = ((ui.available_width() / 185.0).floor() as usize).max(1);

        let mut req_play: Option<String> = None;
        let mut req_edit: Option<String> = None;

        egui::ScrollArea::vertical().show(ui, |ui| {
            for row_chunk in visible.chunks(cols) {
                ui.horizontal(|ui| {
                    for &idx in row_chunk {
                        let sound = &self.data.sounds[idx];
                        let is_playing = playing_set.contains(sound.id.as_str());
                        let cat_color = self
                            .data
                            .categories
                            .iter()
                            .find(|x| x.id == sound.category_id)
                            .and_then(|x| parse_hex_color(&x.color))
                            .unwrap_or(c.accent);
                        let bar_color = parse_hex_color(&sound.color).unwrap_or(cat_color);

                        let pad_w = ((ui.available_width() - 8.0 * (cols - 1) as f32) / cols as f32).max(140.0);
                        let frame = egui::Frame::new()
                            .fill(if is_playing { c.accent_soft } else { c.bg_panel })
                            .stroke(egui::Stroke::new(
                                if is_playing { 1.5 } else { 1.0 },
                                if is_playing { c.accent } else { c.border },
                            ))
                            .corner_radius(10)
                            .inner_margin(egui::Margin::same(10));

                        frame.show(ui, |ui| {
                            ui.set_width(pad_w - 20.0);
                            ui.set_min_height(90.0);
                            ui.horizontal(|ui| {
                                let (bar_r, _) = ui.allocate_exact_size(egui::vec2(26.0, 4.0), egui::Sense::hover());
                                ui.painter().rect_filled(bar_r, 2.0, bar_color);
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.small_button("···").clicked() {
                                        req_edit = Some(sound.id.clone());
                                    }
                                    ui.label(
                                        egui::RichText::new(fmt_time(sound.effective_duration()))
                                            .small()
                                            .monospace()
                                            .color(c.text_muted),
                                    );
                                });
                            });
                            ui.add_space(4.0);
                            let btn = ui.add_sized(
                                [pad_w - 22.0, 42.0],
                                egui::Button::new(egui::RichText::new(&sound.title).strong()).frame(false),
                            );
                            if btn.clicked() {
                                req_play = Some(sound.id.clone());
                            }
                            let hk_text = if sound.hotkey.is_empty() {
                                "Без клавиши".to_string()
                            } else {
                                format_hotkey_compact(&sound.hotkey)
                            };
                            ui.label(egui::RichText::new(hk_text).small().monospace().color(c.text_muted))
                                .on_hover_text(hotkey_tooltip(&sound.hotkey));
                        });
                    }
                });
                ui.add_space(8.0);
            }
        });

        if let Some(id) = req_play {
            self.selected_sound_id = Some(id.clone());
            self.play_sound_by_id(&id, false, false, 0.0);
        }
        if let Some(id) = req_edit {
            self.selected_sound_id = Some(id);
            self.inspector_open = true;
        }
    }

    fn render_inspector(&mut self, ui: &mut egui::Ui, c: &ThemeColors) {
        let Some(sid) = self.selected_sound_id.clone() else {
            self.inspector_open = false;
            return;
        };
        let Some(pos) = self.data.sounds.iter().position(|s| s.id == sid) else {
            self.inspector_open = false;
            return;
        };

        egui::Panel::right("inspector")
            .resizable(false)
            .exact_size(344.0)
            .frame(
                egui::Frame::new()
                    .fill(c.bg_panel)
                    .inner_margin(egui::Margin::same(14))
                    .stroke(egui::Stroke::new(1.0, c.border)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Редактор звука").size(15.0).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("×").clicked() {
                            self.inspector_open = false;
                        }
                    });
                });
                ui.separator();

                let mut changed = false;
                let mut do_auto_trim = false;
                let mut do_cut_sel = false;
                let mut do_silence_sel = false;
                let mut do_export_wav = false;
                let mut do_preview_at: Option<f32> = None;
                let mut do_delete = false;
                let mut do_hotkey = false;

                egui::ScrollArea::vertical().show(ui, |ui| {
                    let sound = &mut self.data.sounds[pos];
                    let play_pos_sec = self
                        .snapshot
                        .active_voices
                        .iter()
                        .find(|v| v.sound_id == sound.id)
                        .map(|v| v.position_sec);

                    // Interactive waveform canvas.
                    egui::Frame::new()
                        .fill(c.bg_elevated)
                        .stroke(egui::Stroke::new(1.0, c.border))
                        .corner_radius(8)
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            let (rect, resp) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 86.0),
                                egui::Sense::click_and_drag(),
                            );
                            let painter = ui.painter();
                            painter.rect_filled(rect, 4.0, c.bg_app);

                            let dur = sound.duration.max(0.01);
                            let start = sound.trim_start.clamp(0.0, dur);
                            let end = if sound.trim_end > 0.0 {
                                sound.trim_end.clamp(start + 0.02, dur)
                            } else {
                                dur
                            };

                            if resp.drag_started() {
                                if let Some(p) = resp.interact_pointer_pos() {
                                    let ratio = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                                    let sec = ratio * dur;
                                    let ds = (sec - start).abs();
                                    let de = (sec - end).abs();
                                    let thresh = dur * 0.1;
                                    if ds <= thresh && ds <= de {
                                        self.trim_drag_side = Some(true);
                                    } else if de <= thresh {
                                        self.trim_drag_side = Some(false);
                                    }
                                }
                            }
                            if resp.dragged() {
                                if let (Some(side), Some(p)) = (self.trim_drag_side, resp.interact_pointer_pos()) {
                                    let ratio = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                                    let sec = (ratio * dur * 100.0).round() / 100.0;
                                    if side {
                                        sound.trim_start = sec.clamp(0.0, (end - 0.05).max(0.0));
                                    } else {
                                        sound.trim_end = sec.clamp((start + 0.05).min(dur), dur);
                                    }
                                }
                            }
                            if resp.drag_stopped() && self.trim_drag_side.is_some() {
                                self.trim_drag_side = None;
                                changed = true;
                            } else if resp.clicked() && self.trim_drag_side.is_none() {
                                if let Some(p) = resp.interact_pointer_pos() {
                                    let ratio = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                                    do_preview_at = Some((ratio * dur - start).max(0.0));
                                }
                            }

                            let cur_start = sound.trim_start.clamp(0.0, dur);
                            let cur_end = if sound.trim_end > 0.0 {
                                sound.trim_end.clamp(cur_start + 0.02, dur)
                            } else {
                                dur
                            };
                            let x_start = rect.left() + (cur_start / dur) * rect.width();
                            let x_end = rect.left() + (cur_end / dur) * rect.width();

                            let peaks = &sound.peaks;
                            let n = peaks.len().max(1);
                            let bar_w = rect.width() / n as f32;
                            for (i, &pk) in peaks.iter().enumerate() {
                                let x = rect.left() + i as f32 * bar_w;
                                let bh = (pk * (rect.height() - 12.0)).max(2.0);
                                let y = rect.center().y - bh * 0.5;
                                let in_sel = x >= x_start && x <= x_end;
                                painter.rect_filled(
                                    egui::Rect::from_min_size(
                                        egui::pos2(x + 0.5, y),
                                        egui::vec2((bar_w - 1.0).max(1.0), bh),
                                    ),
                                    1.0,
                                    if in_sel { c.accent } else { c.text_muted },
                                );
                            }

                            // Shade cut areas and draw handles.
                            let shade = egui::Color32::from_rgba_unmultiplied(0, 0, 0, 95);
                            painter.rect_filled(
                                egui::Rect::from_min_max(rect.min, egui::pos2(x_start, rect.max.y)),
                                0.0,
                                shade,
                            );
                            painter.rect_filled(
                                egui::Rect::from_min_max(egui::pos2(x_end, rect.min.y), rect.max),
                                0.0,
                                shade,
                            );
                            painter.line_segment(
                                [egui::pos2(x_start, rect.top()), egui::pos2(x_start, rect.bottom())],
                                egui::Stroke::new(2.0, egui::Color32::WHITE),
                            );
                            painter.line_segment(
                                [egui::pos2(x_end, rect.top()), egui::pos2(x_end, rect.bottom())],
                                egui::Stroke::new(2.0, egui::Color32::WHITE),
                            );
                            if let Some(pp) = play_pos_sec {
                                let abs_t = (cur_start + pp).min(cur_end);
                                let xp = rect.left() + (abs_t / dur) * rect.width();
                                painter.line_segment(
                                    [egui::pos2(xp, rect.top()), egui::pos2(xp, rect.bottom())],
                                    egui::Stroke::new(2.0, c.live),
                                );
                            }

                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(format!("{cur_start:.2} с")).small().monospace());
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.label(egui::RichText::new(format!("{cur_end:.2} с")).small().monospace());
                                });
                            });
                            ui.horizontal(|ui| {
                                if ui.small_button("Обрезать тишину").clicked() {
                                    do_auto_trim = true;
                                }
                                if ui.small_button("Сбросить").clicked() {
                                    sound.trim_start = 0.0;
                                    sound.trim_end = 0.0;
                                    changed = true;
                                }
                            });
                            ui.horizontal(|ui| {
                                if ui.small_button("Вырезать участок").clicked() {
                                    do_cut_sel = true;
                                }
                                if ui.small_button("Заглушить участок").clicked() {
                                    do_silence_sel = true;
                                }
                            });
                        });

                    ui.add_space(8.0);
                    let info_line = format!(
                        "{} | {} Гц | {} кан. | {} КБ | RMS {:.1} dB | Пик {:.1} dB",
                        if sound.format_name.is_empty() { "AUDIO" } else { &sound.format_name },
                        sound.sample_rate,
                        sound.channels,
                        (sound.file_size / 1024).max(1),
                        sound.measured_rms_db,
                        sound.measured_peak_db
                    );
                    ui.label(egui::RichText::new(info_line).small().color(c.text_muted));
                    ui.add_space(8.0);

                    ui.label("Название");
                    if ui.text_edit_singleline(&mut sound.title).changed() {
                        changed = true;
                    }

                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label("Категория");
                            let cur_cat_name = self
                                .data
                                .categories
                                .iter()
                                .find(|x| x.id == sound.category_id)
                                .map(|x| x.name.clone())
                                .unwrap_or_else(|| "Общие".to_string());
                            egui::ComboBox::from_id_salt("insp_cat")
                                .selected_text(cur_cat_name)
                                .show_ui(ui, |ui| {
                                    for cat in &self.data.categories {
                                        if ui
                                            .selectable_value(&mut sound.category_id, cat.id.clone(), &cat.name)
                                            .changed()
                                        {
                                            changed = true;
                                        }
                                    }
                                });
                        });
                        ui.vertical(|ui| {
                            ui.label("Цвет пэда");
                            let mut col = parse_hex_color(&sound.color).unwrap_or(c.accent);
                            if ui.color_edit_button_srgba(&mut col).changed() {
                                sound.color = format!("#{:02X}{:02X}{:02X}", col.r(), col.g(), col.b());
                                changed = true;
                            }
                        });
                    });

                    ui.add_space(6.0);
                    ui.label("Горячая клавиша");
                    ui.horizontal(|ui| {
                        let hk_txt = if sound.hotkey.is_empty() {
                            "Назначить клавишу".to_string()
                        } else {
                            format_hotkey_human(&sound.hotkey)
                        };
                        if ui
                            .button(hk_txt)
                            .on_hover_text(hotkey_tooltip(&sound.hotkey))
                            .clicked()
                        {
                            do_hotkey = true;
                        }
                        if ui.small_button("Сброс").clicked() {
                            sound.hotkey.clear();
                            changed = true;
                        }
                    });
                    if ui
                        .checkbox(&mut sound.hotkey_hold, "Играть только пока зажата клавиша")
                        .changed()
                    {
                        changed = true;
                    }

                    ui.add_space(6.0);
                    ui.label("Громкость клипа");
                    let mut v = sound.volume_pct as f32;
                    if ui.add(egui::Slider::new(&mut v, 0.0..=200.0).suffix("%")).changed() {
                        sound.volume_pct = v.round() as u16;
                        changed = true;
                    }
                    if ui
                        .checkbox(&mut sound.normalize, "Нормализовать громкость")
                        .changed()
                    {
                        changed = true;
                    }

                    ui.label("Скорость");
                    if ui
                        .add(egui::Slider::new(&mut sound.speed, 0.5..=2.0).suffix("x"))
                        .changed()
                    {
                        changed = true;
                    }

                    ui.horizontal(|ui| {
                        ui.label("Fade In (мс):");
                        if ui
                            .add(egui::DragValue::new(&mut sound.fade_in_ms).range(0..=5000).speed(25))
                            .changed()
                        {
                            changed = true;
                        }
                        ui.label("Out:");
                        if ui
                            .add(egui::DragValue::new(&mut sound.fade_out_ms).range(0..=5000).speed(25))
                            .changed()
                        {
                            changed = true;
                        }
                    });

                    if ui.checkbox(&mut sound.loop_play, "Повторять по кругу (Loop)").changed() {
                        changed = true;
                    }

                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Прослушать").clicked() {
                            do_preview_at = Some(0.0);
                        }
                        if ui.button("Сохранить WAV").clicked() {
                            do_export_wav = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        if ui.button("Показать файл").clicked() {
                            reveal_in_explorer(&sound.path);
                        }
                        if ui
                            .button(egui::RichText::new("Удалить").color(c.danger))
                            .clicked()
                        {
                            do_delete = true;
                        }
                    });
                });

                if changed {
                    self.save_now(false);
                }
                if let Some(offset) = do_preview_at {
                    self.play_sound_by_id(&sid, false, false, offset);
                }
                if do_hotkey {
                    let title = self.data.sounds[pos].title.clone();
                    self.open_hotkey_capture(CaptureTarget::Sound(sid.clone()), format!("Клавиша: {title}"));
                }
                if do_auto_trim {
                    let path = PathBuf::from(&self.data.sounds[pos].path);
                    if let Ok(dec) = self.cache.get_or_decode(&path) {
                        let (s_sec, e_sec) = find_silence_bounds(&dec.pcm, -42.0);
                        self.data.sounds[pos].trim_start = s_sec;
                        self.data.sounds[pos].trim_end = if e_sec < dec.duration { e_sec } else { 0.0 };
                        self.save_now(false);
                        self.show_toast("Тишина по краям обрезана", false);
                    }
                }
                if do_cut_sel || do_silence_sel {
                    let s_obj = self.data.sounds[pos].clone();
                    let path = PathBuf::from(&s_obj.path);
                    if let Ok(dec) = self.cache.get_or_decode(&path) {
                        let start = s_obj.trim_start;
                        let end = if s_obj.trim_end > 0.0 { s_obj.trim_end } else { dec.duration };
                        let out_pcm = if do_cut_sel {
                            cut_selection_pcm(&dec, start, end)
                        } else {
                            silence_selection_pcm(&dec, start, end)
                        };
                        let stamp = new_short_id();
                        let tag = if do_cut_sel { "cut" } else { "muted" };
                        let out_path = self.paths.exports_dir.join(format!("{}_{tag}_{stamp}.wav", sanitize_filename(&s_obj.title)));
                        if write_wav_stereo(&out_path, &out_pcm).is_ok() {
                            self.add_paths(vec![out_path]);
                            self.show_toast("Отредактированная WAV-копия добавлена в список", false);
                        }
                    }
                }
                if do_export_wav {
                    let s_obj = self.data.sounds[pos].clone();
                    let path = PathBuf::from(&s_obj.path);
                    if let Ok(dec) = self.cache.get_or_decode(&path) {
                        let out_pcm = crate::audio_decode::apply_processing(
                            &dec,
                            &s_obj,
                            self.data.settings.auto_normalize_all,
                            self.data.settings.normalize_target_db,
                        );
                        let stamp = new_short_id();
                        let out_path = self.paths.exports_dir.join(format!("{}_edited_{stamp}.wav", sanitize_filename(&s_obj.title)));
                        match write_wav_stereo(&out_path, &out_pcm) {
                            Ok(()) => {
                                self.add_paths(vec![out_path]);
                                self.show_toast("Обработанный WAV сохранён", false);
                            }
                            Err(e) => self.show_toast(e, true),
                        }
                    }
                }
                if do_delete {
                    self.remove_sound_by_id(&sid);
                }
            });
    }

    fn render_modals(&mut self, ctx: &egui::Context, c: &ThemeColors) {
        if self.settings_open {
            let mut open = self.settings_open;
            egui::Window::new("Настройки Sounddeck")
                .open(&mut open)
                .default_width(560.0)
                .resizable(true)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.settings_tab, SettingsTab::Audio, "Аудио и Discord");
                        ui.selectable_value(&mut self.settings_tab, SettingsTab::Normalize, "Нормализация");
                        ui.selectable_value(&mut self.settings_tab, SettingsTab::Hotkeys, "Клавиши и Auto Keys");
                        ui.selectable_value(&mut self.settings_tab, SettingsTab::RecorderBackup, "Запись и бэкапы");
                    });
                    ui.separator();

                    match self.settings_tab {
                        SettingsTab::Audio => self.render_settings_audio(ui, c),
                        SettingsTab::Normalize => self.render_settings_normalize(ui, c),
                        SettingsTab::Hotkeys => self.render_settings_hotkeys(ui),
                        SettingsTab::RecorderBackup => self.render_settings_backup(ui, c),
                    }
                });
            self.settings_open = open;
        }

        if self.recorder_open {
            let mut open = self.recorder_open;
            egui::Window::new("Запись звука")
                .open(&mut open)
                .default_width(400.0)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        let prev = self.rec_loopback;
                        ui.selectable_value(&mut self.rec_loopback, false, "С микрофона");
                        ui.selectable_value(&mut self.rec_loopback, true, "Системный звук (Loopback)");
                        if self.rec_loopback != prev {
                            let valid = self.devices.iter().any(|d| {
                                d.name == self.data.settings.rec_device
                                    && if self.rec_loopback { d.is_output } else { d.is_input }
                            });
                            if !valid {
                                self.data.settings.rec_device.clear();
                            }
                        }
                    });
                    ui.add_space(6.0);

                    let cur_dev = if self.data.settings.rec_device.is_empty() {
                        "По умолчанию".to_string()
                    } else {
                        self.data.settings.rec_device.clone()
                    };
                    let mut rec_dev_changed = false;
                    egui::ComboBox::from_label("Источник")
                        .selected_text(cur_dev)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_value(&mut self.data.settings.rec_device, String::new(), "По умолчанию")
                                .changed()
                            {
                                rec_dev_changed = true;
                            }
                            for dev in &self.devices {
                                let matches = if self.rec_loopback { dev.is_output } else { dev.is_input };
                                if matches
                                    && ui
                                        .selectable_value(&mut self.data.settings.rec_device, dev.name.clone(), &dev.name)
                                        .changed()
                                {
                                    rec_dev_changed = true;
                                }
                            }
                        });
                    if rec_dev_changed {
                        self.save_now(false);
                    }

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label("Название клипа:");
                        ui.text_edit_singleline(&mut self.rec_title);
                    });
                    ui.checkbox(&mut self.data.settings.rec_beep_enabled, "Звуковой сигнал перед записью");
                    ui.add_space(6.0);
                    draw_vu_bar(ui, self.snapshot.meter_mic, c);
                    ui.label(
                        egui::RichText::new(format!("Время записи: {:.1} с", self.snapshot.recording_elapsed))
                            .monospace(),
                    );
                    ui.add_space(8.0);
                    let btn_txt = if self.snapshot.recording_active {
                        "Остановить и сохранить в библиотеку"
                    } else {
                        "Начать запись"
                    };
                    if ui.button(btn_txt).clicked() {
                        self.toggle_recording();
                    }
                });
            self.recorder_open = open;
        }

        if self.new_cat_open {
            egui::Modal::new(egui::Id::unique("new_cat_modal")).show(ctx, |ui| {
                ui.set_width(300.0);
                ui.heading("Новая категория");
                ui.add_space(6.0);
                ui.label("Название:");
                ui.text_edit_singleline(&mut self.new_cat_name);
                ui.horizontal(|ui| {
                    ui.label("Цвет:");
                    ui.color_edit_button_srgba(&mut self.new_cat_color);
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Создать").clicked() && !self.new_cat_name.trim().is_empty() {
                        let cid = format!("cat_{}", new_short_id());
                        let col = format!(
                            "#{:02X}{:02X}{:02X}",
                            self.new_cat_color.r(),
                            self.new_cat_color.g(),
                            self.new_cat_color.b()
                        );
                        self.data.categories.push(Category {
                            id: cid.clone(),
                            name: self.new_cat_name.trim().to_string(),
                            color: col,
                            hotkey: String::new(),
                        });
                        self.filter = SidebarFilter::Category;
                        self.selected_category_id = cid;
                        self.new_cat_open = false;
                        self.save_now(false);
                    }
                    if ui.button("Отмена").clicked() {
                        self.new_cat_open = false;
                    }
                });
            });
        }

        if let Some(cid) = self.rename_cat_id.clone() {
            egui::Modal::new(egui::Id::unique("rename_cat_modal")).show(ctx, |ui| {
                ui.set_width(300.0);
                ui.heading("Переименовать категорию");
                ui.text_edit_singleline(&mut self.rename_cat_buf);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Сохранить").clicked() && !self.rename_cat_buf.trim().is_empty() {
                        if let Some(cat) = self.data.categories.iter_mut().find(|c| c.id == cid) {
                            cat.name = self.rename_cat_buf.trim().to_string();
                        }
                        self.rename_cat_id = None;
                        self.save_now(false);
                    }
                    if ui.button("Отмена").clicked() {
                        self.rename_cat_id = None;
                    }
                });
            });
        }

        if self.clear_confirm_open {
            egui::Modal::new(egui::Id::unique("clear_confirm_modal")).show(ctx, |ui| {
                ui.set_width(340.0);
                ui.heading("Очистить список звуков?");
                ui.label("Ссылки на звуки будут удалены из Sounddeck. Оригинальные файлы на диске останутся нетронутыми.");
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Очистить").clicked() {
                        self.clear_all_sounds();
                        self.clear_confirm_open = false;
                    }
                    if ui.button("Отмена").clicked() {
                        self.clear_confirm_open = false;
                    }
                });
            });
        }

        if let Some(target) = self.capture_target.clone() {
            let current_raw = match &target {
                CaptureTarget::Sound(id) => self
                    .data
                    .sounds
                    .iter()
                    .find(|s| s.id == *id)
                    .map(|s| s.hotkey.as_str())
                    .unwrap_or(""),
                CaptureTarget::CategoryRandom(cid) => self
                    .data
                    .categories
                    .iter()
                    .find(|c| c.id == *cid)
                    .map(|c| c.hotkey.as_str())
                    .unwrap_or(""),
                CaptureTarget::AutoKeyPtt => self.data.settings.auto_key_binding.as_str(),
                CaptureTarget::SpecialStop => self.data.settings.special_hotkeys.stop_all.as_str(),
                CaptureTarget::SpecialPause => self.data.settings.special_hotkeys.pause_resume.as_str(),
                CaptureTarget::SpecialNext => self.data.settings.special_hotkeys.play_next.as_str(),
                CaptureTarget::SpecialPrev => self.data.settings.special_hotkeys.play_prev.as_str(),
                CaptureTarget::SpecialRandom => self.data.settings.special_hotkeys.play_random.as_str(),
                CaptureTarget::SpecialMode => self.data.settings.special_hotkeys.cycle_play_mode.as_str(),
                CaptureTarget::SpecialToggleHk => self.data.settings.special_hotkeys.toggle_hotkeys.as_str(),
                CaptureTarget::SpecialToggleAutoKey => self.data.settings.special_hotkeys.toggle_auto_keys.as_str(),
                CaptureTarget::SpecialRecord => self.data.settings.special_hotkeys.toggle_record.as_str(),
                CaptureTarget::SpecialVolUp => self.data.settings.special_hotkeys.volume_up.as_str(),
                CaptureTarget::SpecialVolDown => self.data.settings.special_hotkeys.volume_down.as_str(),
            }
            .to_string();

            egui::Modal::new(egui::Id::unique("hk_capture_modal")).show(ctx, |ui| {
                ui.set_width(430.0);
                ui.heading(&self.capture_label);
                ui.add_space(4.0);
                let cur_label = if current_raw.is_empty() {
                    "не назначена".to_string()
                } else {
                    format_hotkey_human(&current_raw)
                };
                ui.label(egui::RichText::new(format!("Сейчас: {cur_label}")).color(c.text_secondary));
                ui.add_space(6.0);
                ui.label("Нажмите любую клавишу (буквы, цифры, F1-F24, символы, Numpad, Ctrl/Shift/Alt, Win, CapsLock, медиа-клавиши), кнопку мыши (Mouse3-5) или комбинацию. Esc отменяет окно.");

                if !self.capture_preview.is_empty() {
                    ui.add_space(6.0);
                    egui::Frame::new()
                        .fill(c.accent_soft)
                        .corner_radius(6)
                        .inner_margin(egui::Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "Удерживается: {} (нажмите клавишу или отпустите модификатор)",
                                    self.capture_preview
                                ))
                                .strong()
                                .color(c.accent),
                            );
                        });
                }

                ui.add_space(8.0);
                ui.label(egui::RichText::new("Быстрый выбор:").small().color(c.text_muted));
                let mut quick_pick: Option<String> = None;
                ui.horizontal_wrapped(|ui| {
                    for (code, lbl) in [
                        ("Esc", "Esc"),
                        ("Mouse4", "Мышь 4"),
                        ("Mouse5", "Мышь 5"),
                        ("Mouse3", "Колёсико"),
                        ("CapsLock", "Caps Lock"),
                        ("Pause", "Pause"),
                        ("LShift", "Левый Shift"),
                        ("LCtrl", "Левый Ctrl"),
                    ] {
                        if ui.small_button(lbl).clicked() {
                            quick_pick = Some(code.to_string());
                        }
                    }
                });
                if let Some(hk) = quick_pick {
                    self.finish_hotkey_capture(Some(hk));
                    return;
                }

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Очистить").clicked() {
                        self.finish_hotkey_capture(Some(String::new()));
                    }
                    if ui.button("Отмена").clicked() {
                        self.finish_hotkey_capture(None);
                    }
                });
            });
        }
    }

    fn render_settings_audio(&mut self, ui: &mut egui::Ui, c: &ThemeColors) {
        let mut reopen = false;
        let mut sync = false;

        let p_label = if self.data.settings.primary_device.is_empty() {
            "По умолчанию (Windows)".to_string()
        } else {
            self.data.settings.primary_device.clone()
        };
        egui::ComboBox::from_label("Основной выход (наушники)")
            .selected_text(p_label)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_value(&mut self.data.settings.primary_device, String::new(), "По умолчанию (Windows)")
                    .changed()
                {
                    reopen = true;
                }
                for dev in &self.devices {
                    if dev.is_output {
                        let lbl = if dev.is_virtual {
                            format!("{} [Виртуальный]", dev.name)
                        } else {
                            dev.name.clone()
                        };
                        if ui
                            .selectable_value(&mut self.data.settings.primary_device, dev.name.clone(), lbl)
                            .changed()
                        {
                            reopen = true;
                        }
                    }
                }
            });

        let sec_label = if self.data.settings.secondary_device.is_empty() {
            "Отключен".to_string()
        } else {
            self.data.settings.secondary_device.clone()
        };
        egui::ComboBox::from_label("Второй выход (Discord / кабель)")
            .selected_text(sec_label)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_value(&mut self.data.settings.secondary_device, String::new(), "Отключен")
                    .changed()
                {
                    reopen = true;
                }
                for dev in &self.devices {
                    if dev.is_output {
                        let lbl = if dev.is_virtual {
                            format!("{} [Виртуальный]", dev.name)
                        } else {
                            dev.name.clone()
                        };
                        if ui
                            .selectable_value(&mut self.data.settings.secondary_device, dev.name.clone(), lbl)
                            .changed()
                        {
                            reopen = true;
                        }
                    }
                }
            });

        ui.add_space(6.0);
        let status_stroke = if self.snapshot.secondary_active {
            c.live
        } else {
            c.accent
        };
        egui::Frame::new()
            .fill(c.bg_elevated)
            .stroke(egui::Stroke::new(1.0, status_stroke))
            .corner_radius(8)
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                if self.snapshot.secondary_active {
                    ui.label(
                        egui::RichText::new(format!(
                            "Трансляция активна -> {}",
                            self.snapshot.secondary_name
                        ))
                        .strong()
                        .color(c.live),
                    );
                    let mic_state = if self.snapshot.mic_passthrough_active {
                        "Ваш микрофон микшируется с звуками."
                    } else {
                        "Внимание: включите микшер микрофона ниже, чтобы в Discord слышали и ваш голос!"
                    };
                    ui.label(egui::RichText::new(mic_state).small().color(c.text_primary));
                } else if let Some(vr) = &self.cable_status.virtual_render {
                    ui.label(
                        egui::RichText::new(format!("Найден кабель: {vr} (не подключён)"))
                            .strong()
                            .color(c.accent),
                    );
                } else {
                    ui.label(
                        egui::RichText::new("Виртуальный микрофон (VB-CABLE) не установлен")
                            .strong()
                            .color(c.accent),
                    );
                }
                ui.add_space(4.0);
                let out_cap = self
                    .cable_status
                    .virtual_capture
                    .as_deref()
                    .unwrap_or("CABLE Output (VB-Audio Virtual Cable)");
                ui.label(
                    egui::RichText::new(format!(
                        "Как настроить для Discord и любых игр:\n1. Установите официальный драйвер VB-CABLE (кнопка ниже, потребуется UAC) и при запросе перезагрузите ПК.\n2. Sounddeck автоматически отправит звуки + ваш голос в виртуальный вход.\n3. В Discord (Голос и видео -> Устройство ввода) и в Windows (Звук -> Запись по умолчанию для игр) выберите «{out_cap}»."
                    ))
                    .small()
                    .color(c.text_secondary),
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    let lbl = if self.vbcable_installing {
                        "Установка VB-CABLE..."
                    } else {
                        "Установить VB-CABLE (1 клик)"
                    };
                    if ui.add_enabled(!self.vbcable_installing, egui::Button::new(lbl)).clicked() {
                        self.start_vbcable_install();
                    }
                    if self.cable_status.virtual_render.is_some()
                        && ui.button("Автонастроить кабель").clicked()
                    {
                        if self.auto_bind_virtual_cable() {
                            self.show_toast("Виртуальный кабель подключён и микшер включён", false);
                        }
                    }
                    if self.cable_status.virtual_capture.is_some()
                        && ui
                            .button("Для игр: CABLE Output по умолчанию")
                            .on_hover_text("Назначит CABLE Output микрофоном по умолчанию в Windows (наушники сохраняются, при выходе из Sounddeck вернётся ваш обычный микрофон)")
                            .clicked()
                    {
                        match set_windows_audio_routing(true) {
                            Ok(msg) => {
                                self.default_mic_switched_to_cable = true;
                                self.show_toast(msg, false);
                            }
                            Err(e) => self.show_toast(e, true),
                        }
                    }
                    if ui
                        .button("Восстановить микрофон в Windows")
                        .on_hover_text("Вернёт ваши основные наушники/динамики и аппаратный микрофон по умолчанию в Windows")
                        .clicked()
                    {
                        match set_windows_audio_routing(false) {
                            Ok(msg) => {
                                self.default_mic_switched_to_cable = false;
                                self.show_toast(msg, false);
                            }
                            Err(e) => self.show_toast(e, true),
                        }
                    }
                    if ui.button("Звук Windows (Запись)").clicked() {
                        open_windows_recording_settings();
                    }
                });
            });

        ui.separator();
        if ui
            .checkbox(&mut self.data.settings.mic_passthrough, "Микшер: передавать мой микрофон во второй выход")
            .changed()
        {
            reopen = true;
        }

        let m_label = if self.data.settings.mic_device.is_empty() {
            "Микрофон по умолчанию".to_string()
        } else {
            self.data.settings.mic_device.clone()
        };
        egui::ComboBox::from_label("Ваш микрофон")
            .selected_text(m_label)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_value(&mut self.data.settings.mic_device, String::new(), "Микрофон по умолчанию")
                    .changed()
                {
                    reopen = true;
                }
                for dev in &self.devices {
                    if dev.is_input
                        && ui
                            .selectable_value(&mut self.data.settings.mic_device, dev.name.clone(), &dev.name)
                            .changed()
                    {
                        reopen = true;
                    }
                }
            });

        let mut mvol = self.data.settings.mic_volume as f32;
        if ui.add(egui::Slider::new(&mut mvol, 0.0..=200.0).text("Громкость микрофона").suffix("%")).changed() {
            self.data.settings.mic_volume = mvol.round() as u16;
            sync = true;
        }
        if ui
            .add(egui::Slider::new(&mut self.data.settings.mic_gate_db, -80.0..=-15.0).text("Шумоподавление (Gate)").suffix(" dB"))
            .changed()
        {
            sync = true;
        }
        if ui
            .checkbox(&mut self.data.settings.duck_mic, "Приглушать голос во время проигрывания звука")
            .changed()
        {
            sync = true;
        }
        if ui.button("Обновить список аудиоустройств").clicked() {
            self.devices = AudioEngine::list_devices();
            self.cable_status = AudioEngine::detect_virtual_cable();
        }

        if reopen || sync {
            self.engine.sync_settings(&self.data.settings, reopen);
            self.save_now(false);
        }
    }

    fn render_settings_normalize(&mut self, ui: &mut egui::Ui, c: &ThemeColors) {
        let mut changed = false;
        if ui
            .checkbox(
                &mut self.data.settings.auto_normalize_all,
                "Динамически выравнивать громкость всех звуков под голос",
            )
            .changed()
        {
            changed = true;
        }
        if ui
            .add(
                egui::Slider::new(&mut self.data.settings.normalize_target_db, -30.0..=-6.0)
                    .text("Целевой уровень громкости")
                    .suffix(" dB"),
            )
            .changed()
        {
            changed = true;
        }

        ui.separator();
        ui.label(egui::RichText::new("Калибровка по вашему голосу (как в Steam Soundpad)").strong());
        ui.label(
            egui::RichText::new(
                "Нажмите «Начать тест» и поговорите в микрофон обычным голосом 3 секунды.",
            )
            .small()
            .color(c.text_secondary),
        );
        ui.add_space(6.0);

        if self.snapshot.voice_test_active {
            ui.add(egui::ProgressBar::new(self.snapshot.voice_test_progress).text("Идёт замер голоса..."));
            draw_vu_bar(ui, self.snapshot.meter_mic, c);
        } else {
            if ui.button("Начать тест громкости голоса (3 сек)").clicked() {
                self.engine.start_voice_test(self.data.settings.mic_device.clone());
            }
            if let Some(db) = self.snapshot.voice_test_result_db {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(format!("Измеренный уровень речи: {db:.1} dB"));
                    if ui.button("Применить как цель").clicked() {
                        self.data.settings.normalize_target_db = db;
                        self.data.settings.auto_normalize_all = true;
                        changed = true;
                    }
                });
            }
        }

        if changed {
            self.save_now(false);
        }
    }

    fn render_settings_hotkeys(&mut self, ui: &mut egui::Ui) {
        let c = ThemeColors::for_mode(self.data.settings.dark_theme);
        egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
            ui.label(egui::RichText::new("Специальные горячие клавиши").strong());
            ui.add_space(4.0);

            let special_items: &[(&str, &str, CaptureTarget)] = &[
                ("Остановить всё", &self.data.settings.special_hotkeys.stop_all.clone(), CaptureTarget::SpecialStop),
                ("Пауза / Продолжить", &self.data.settings.special_hotkeys.pause_resume.clone(), CaptureTarget::SpecialPause),
                ("Следующий звук", &self.data.settings.special_hotkeys.play_next.clone(), CaptureTarget::SpecialNext),
                ("Предыдущий звук", &self.data.settings.special_hotkeys.play_prev.clone(), CaptureTarget::SpecialPrev),
                ("Случайный звук", &self.data.settings.special_hotkeys.play_random.clone(), CaptureTarget::SpecialRandom),
                ("Сменить режим вывода", &self.data.settings.special_hotkeys.cycle_play_mode.clone(), CaptureTarget::SpecialMode),
                ("Вкл/Выкл хоткеи", &self.data.settings.special_hotkeys.toggle_hotkeys.clone(), CaptureTarget::SpecialToggleHk),
                ("Вкл/Выкл Auto Keys", &self.data.settings.special_hotkeys.toggle_auto_keys.clone(), CaptureTarget::SpecialToggleAutoKey),
                ("Старт/Стоп записи", &self.data.settings.special_hotkeys.toggle_record.clone(), CaptureTarget::SpecialRecord),
                ("Громче (+10%)", &self.data.settings.special_hotkeys.volume_up.clone(), CaptureTarget::SpecialVolUp),
                ("Тише (-10%)", &self.data.settings.special_hotkeys.volume_down.clone(), CaptureTarget::SpecialVolDown),
            ];

            for (label, val, target) in special_items {
                ui.horizontal(|ui| {
                    ui.add_sized([180.0, 22.0], egui::Label::new(*label));
                    let btn_txt = if val.is_empty() {
                        "Назначить".to_string()
                    } else {
                        format_hotkey_human(val)
                    };
                    if ui
                        .add_sized([175.0, 24.0], egui::Button::new(btn_txt).truncate())
                        .on_hover_text(hotkey_tooltip(val))
                        .clicked()
                    {
                        self.open_hotkey_capture(target.clone(), format!("Хоткей: {label}"));
                    }
                });
            }

            ui.separator();
            ui.label(egui::RichText::new("Сетка Numpad 1..9 (быстрый запуск первых 9 звуков)").strong());
            let mut np_changed = false;
            if ui
                .checkbox(&mut self.data.settings.numpad_grid.enabled, "Включить Numpad-сетку")
                .changed()
            {
                np_changed = true;
            }
            egui::ComboBox::from_label("Модификатор Numpad")
                .selected_text(if self.data.settings.numpad_grid.modifier.is_empty() {
                    "Без модификатора"
                } else {
                    &self.data.settings.numpad_grid.modifier
                })
                .show_ui(ui, |ui| {
                    for (m, lbl) in [
                        ("", "Без модификатора"),
                        ("Alt", "Alt + Numpad"),
                        ("Ctrl", "Ctrl + Numpad"),
                        ("Shift", "Shift + Numpad"),
                    ] {
                        if ui
                            .selectable_value(&mut self.data.settings.numpad_grid.modifier, m.to_string(), lbl)
                            .changed()
                        {
                            np_changed = true;
                        }
                    }
                });
            if np_changed {
                self.save_now(false);
            }

            ui.separator();
            ui.label(egui::RichText::new("Auto Keys (авто-нажатие Push-to-Talk в играх/Discord)").strong());
            let mut ak_changed = false;
            if ui
                .checkbox(&mut self.data.settings.auto_keys_enabled, "Автоматически нажимать клавишу Push-to-Talk")
                .changed()
            {
                ak_changed = true;
            }
            ui.horizontal(|ui| {
                ui.label("Клавиша PTT:");
                let ptt_lbl = if self.data.settings.auto_key_binding.is_empty() {
                    "Выбрать клавишу".to_string()
                } else {
                    format_hotkey_human(&self.data.settings.auto_key_binding)
                };
                if ui
                    .button(ptt_lbl)
                    .on_hover_text(hotkey_tooltip(&self.data.settings.auto_key_binding))
                    .clicked()
                {
                    self.open_hotkey_capture(CaptureTarget::AutoKeyPtt, "Клавиша Push-to-Talk");
                }
            });
            egui::ComboBox::from_label("Режим нажатия PTT")
                .selected_text(self.data.settings.auto_key_mode.label())
                .show_ui(ui, |ui| {
                    for mode in [AutoKeyMode::HoldDuringPlay, AutoKeyMode::TapBeforeAndAfter] {
                        if ui
                            .selectable_value(&mut self.data.settings.auto_key_mode, mode, mode.label())
                            .changed()
                        {
                            ak_changed = true;
                        }
                    }
                });
            if ui
                .checkbox(&mut self.data.settings.auto_key_only_hotkey, "Только при запуске через горячую клавишу")
                .changed()
            {
                ak_changed = true;
            }
            if ui
                .checkbox(&mut self.data.settings.auto_key_only_mic_mode, "Только когда режим вывода включает микрофон")
                .changed()
            {
                ak_changed = true;
            }

            ui.separator();
            ui.label(egui::RichText::new("Захват клавиш поверх игр (Raw Input + права)").strong());
            ui.horizontal(|ui| {
                if self.is_admin {
                    ui.label(
                        egui::RichText::new("Запущено от администратора: захват работает поверх любых игр")
                            .color(c.live),
                    );
                } else {
                    ui.label(
                        egui::RichText::new("Права: обычные (игры от админа могут блокировать бинды)")
                            .color(c.text_muted),
                    );
                    if ui
                        .button("Перезапустить от администратора")
                        .clicked()
                    {
                        match relaunch_as_admin() {
                            Ok(()) => {
                                self.exiting = true;
                                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                            Err(e) => self.show_toast(e, true),
                        }
                    }
                }
            });

            ui.separator();
            if ui
                .checkbox(&mut self.data.settings.minimize_to_tray, "Сворачивать в системный трей при закрытии окна")
                .changed()
            {
                ak_changed = true;
            }
            if ak_changed {
                self.save_now(false);
            }
        });
    }

    fn render_settings_backup(&mut self, ui: &mut egui::Ui, c: &ThemeColors) {
        ui.label(egui::RichText::new("Автоматические резервные копии списка звуков").strong());
        let backups = list_backups(&self.paths);
        if backups.is_empty() {
            ui.label(egui::RichText::new("Резервных копий пока нет.").color(c.text_muted));
        } else {
            egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                for bp in backups.iter().take(12) {
                    let name = bp.file_name().and_then(|n| n.to_str()).unwrap_or("backup");
                    ui.horizontal(|ui| {
                        ui.label(name);
                        if ui.small_button("Восстановить").clicked() {
                            match restore_backup_file(&self.paths, bp) {
                                Ok(restored) => {
                                    self.data = restored;
                                    self.sync_hotkey_table();
                                    self.schedule_missing_metadata();
                                    self.show_toast("Список звуков восстановлен из бэкапа", false);
                                }
                                Err(e) => self.show_toast(e, true),
                            }
                        }
                    });
                }
            });
        }

        ui.separator();
        ui.horizontal(|ui| {
            if ui
                .button("Импорт из установленного Soundpad")
                .on_hover_text("Загрузить список звуков, категории, статистику и настройки из Steam Soundpad")
                .clicked()
            {
                self.import_from_soundpad(true);
            }
            if ui.button("Открыть папку данных").clicked() {
                reveal_in_explorer(&self.paths.data_dir.to_string_lossy());
            }
            if ui
                .button(egui::RichText::new("Полностью завершить программу").color(c.danger))
                .clicked()
            {
                self.exiting = true;
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });
    }
}

fn draw_vu_bar(ui: &mut egui::Ui, level: f32, c: &ThemeColors) {
    draw_vu_bar_w(ui, 130.0, level, c);
}

fn draw_vu_bar_w(ui: &mut egui::Ui, width: f32, level: f32, c: &ThemeColors) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 5.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 2.0, c.bg_elevated);
    let fill_w = rect.width() * level.clamp(0.0, 1.0);
    if fill_w > 0.5 {
        let fill_color = if level > 0.88 { c.danger } else { c.live };
        ui.painter().rect_filled(
            egui::Rect::from_min_size(rect.min, egui::vec2(fill_w, rect.height())),
            2.0,
            fill_color,
        );
    }
}

fn draw_seek_bar(
    ui: &mut egui::Ui,
    width: f32,
    pos: f32,
    duration: f32,
    active: bool,
    c: &ThemeColors,
) -> Option<f32> {
    let sense = if active {
        egui::Sense::click_and_drag()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, 16.0), sense);
    let track = egui::Rect::from_center_size(rect.center(), egui::vec2(width, 4.0));
    ui.painter().rect_filled(track, 2.0, c.border);

    if active && duration > 0.01 {
        let ratio = (pos / duration).clamp(0.0, 1.0);
        let fill = egui::Rect::from_min_size(track.min, egui::vec2(track.width() * ratio, 4.0));
        ui.painter().rect_filled(fill, 2.0, c.accent);
        let thumb_x = track.left() + track.width() * ratio;
        ui.painter().circle_filled(
            egui::pos2(thumb_x, track.center().y),
            5.5,
            c.text_primary,
        );

        if resp.clicked() || resp.dragged() {
            if let Some(p) = resp.interact_pointer_pos() {
                let r = ((p.x - track.left()) / track.width()).clamp(0.0, 1.0);
                return Some(r * duration);
            }
        }
    }
    None
}

fn fmt_time(sec: f32) -> String {
    let safe = sec.max(0.0);
    let m = (safe / 60.0).floor() as u32;
    let s = (safe % 60.0).floor() as u32;
    format!("{m:02}:{s:02}")
}

fn parse_hex_color(hex: &str) -> Option<egui::Color32> {
    let h = hex.trim().strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&h[0..2], 16).ok()?;
    let g = u8::from_str_radix(&h[2..4], 16).ok()?;
    let b = u8::from_str_radix(&h[4..6], 16).ok()?;
    Some(egui::Color32::from_rgb(r, g, b))
}

fn collect_dir_audio(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut list: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    list.sort();
    for path in list {
        if path.is_dir() {
            collect_dir_audio(&path, out);
        } else if is_supported_audio(&path) {
            out.push(path);
        }
    }
}

fn sanitize_filename(name: &str) -> String {
    let out: String = name
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = out.trim_matches([' ', '.']).to_string();
    if trimmed.is_empty() {
        "sound".to_string()
    } else {
        trimmed
    }
}

fn reveal_in_explorer(path_str: &str) {
    let p = Path::new(path_str);
    if p.is_file() {
        let _ = Command::new("explorer").arg("/select,").arg(p).spawn();
    } else if p.is_dir() {
        let _ = Command::new("explorer").arg(p).spawn();
    }
}

fn configure_windows_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let segoe_path = Path::new(r"C:\Windows\Fonts\segoeui.ttf");
    let consola_path = Path::new(r"C:\Windows\Fonts\consola.ttf");

    if let Ok(bytes) = fs::read(segoe_path) {
        fonts
            .font_data
            .insert("segoe_ui".to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe_ui".to_owned());
    }
    if let Ok(bytes) = fs::read(consola_path) {
        fonts
            .font_data
            .insert("consolas".to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .insert(0, "consolas".to_owned());
    }
    ctx.set_fonts(fonts);
}
