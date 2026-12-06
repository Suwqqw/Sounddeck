use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::mem::size_of;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
    REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyNameTextW, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD,
    INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC,
    MAPVK_VSC_TO_VK_EX, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_XDOWN,
    MOUSEEVENTF_XUP, MOUSEINPUT,
};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RIDEV_INPUTSINK, RID_INPUT, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
};
use windows_sys::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIcon, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos, GetForegroundWindow,
    GetMessageW, GetWindowLongPtrW, GetWindowThreadProcessId, KillTimer, PostMessageW,
    PostQuitMessage, RegisterClassW, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    ShowWindow, TrackPopupMenu, TranslateMessage, CW_USEDEFAULT, GWLP_USERDATA, HICON,
    HWND_MESSAGE, MF_SEPARATOR, MF_STRING, MSG, SW_RESTORE, SW_SHOW, TPM_LEFTALIGN, WM_CLOSE,
    WM_COMMAND, WM_DESTROY, WM_INPUT, WM_LBUTTONDBLCLK, WM_NULL, WM_RBUTTONUP, WM_TIMER, WM_USER,
    WNDCLASSW,
};

#[derive(Debug, Clone)]
pub enum HotkeyAction {
    PlaySound { id: String, hold: bool },
    StopHeldSound { id: String },
    PlayCategoryRandom { category_id: String },
    NumpadSlot { slot_1_to_9: usize },
    StopAll,
    TogglePause,
    PlayNext,
    PlayPrev,
    PlayRandom,
    CyclePlayMode,
    ToggleHotkeys,
    ToggleAutoKeys,
    ToggleRecord,
    VolumeUp,
    VolumeDown,
}

#[derive(Debug, Clone)]
pub struct HotkeyTable {
    pub enabled: bool,
    pub sound_bindings: Vec<(String, String, bool)>, // (sound_id, hotkey, hold)
    pub category_bindings: Vec<(String, String)>,    // (category_id, hotkey)
    pub numpad_enabled: bool,
    pub numpad_modifier: String,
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

impl Default for HotkeyTable {
    fn default() -> Self {
        Self {
            enabled: true,
            sound_bindings: Vec::new(),
            category_bindings: Vec::new(),
            numpad_enabled: false,
            numpad_modifier: "Alt".to_string(),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedHotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub vk: u16,
}

const KEY_TABLE: &[(&str, u16)] = &[
    ("A", 0x41), ("B", 0x42), ("C", 0x43), ("D", 0x44), ("E", 0x45), ("F", 0x46),
    ("G", 0x47), ("H", 0x48), ("I", 0x49), ("J", 0x4A), ("K", 0x4B), ("L", 0x4C),
    ("M", 0x4D), ("N", 0x4E), ("O", 0x4F), ("P", 0x50), ("Q", 0x51), ("R", 0x52),
    ("S", 0x53), ("T", 0x54), ("U", 0x55), ("V", 0x56), ("W", 0x57), ("X", 0x58),
    ("Y", 0x59), ("Z", 0x5A),
    ("0", 0x30), ("1", 0x31), ("2", 0x32), ("3", 0x33), ("4", 0x34),
    ("5", 0x35), ("6", 0x36), ("7", 0x37), ("8", 0x38), ("9", 0x39),
    ("F1", 0x70), ("F2", 0x71), ("F3", 0x72), ("F4", 0x73), ("F5", 0x74), ("F6", 0x75),
    ("F7", 0x76), ("F8", 0x77), ("F9", 0x78), ("F10", 0x79), ("F11", 0x7A), ("F12", 0x7B),
    ("F13", 0x7C), ("F14", 0x7D), ("F15", 0x7E), ("F16", 0x7F), ("F17", 0x80), ("F18", 0x81),
    ("F19", 0x82), ("F20", 0x83), ("F21", 0x84), ("F22", 0x85), ("F23", 0x86), ("F24", 0x87),
    ("Numpad0", 0x60), ("Numpad1", 0x61), ("Numpad2", 0x62), ("Numpad3", 0x63),
    ("Numpad4", 0x64), ("Numpad5", 0x65), ("Numpad6", 0x66), ("Numpad7", 0x67),
    ("Numpad8", 0x68), ("Numpad9", 0x69),
    ("Num*", 0x6A), ("Num+", 0x6B), ("Num-", 0x6D), ("Num.", 0x6E), ("Num/", 0x6F),
    ("Space", 0x20), ("Enter", 0x0D), ("Tab", 0x09), ("Esc", 0x1B), ("Backspace", 0x08),
    ("Insert", 0x2D), ("Delete", 0x2E), ("Home", 0x24), ("End", 0x23),
    ("PageUp", 0x21), ("PageDown", 0x22), ("Pause", 0x13), ("CapsLock", 0x14),
    ("NumLock", 0x90), ("PrintScreen", 0x2C), ("ScrollLock", 0x91),
    ("Apps", 0x5D), ("LWin", 0x5B), ("RWin", 0x5C),
    ("Left", 0x25), ("Up", 0x26), ("Right", 0x27), ("Down", 0x28),
    ("Mouse3", 0x04), ("Mouse4", 0x05), ("Mouse5", 0x06),
    ("BrowserBack", 0xA6), ("BrowserForward", 0xA7),
    ("VolMute", 0xAD), ("VolDown", 0xAE), ("VolUp", 0xAF),
    ("MediaNext", 0xB0), ("MediaPrev", 0xB1), ("MediaStop", 0xB2), ("MediaPlay", 0xB3),
    (";", 0xBA), ("=", 0xBB), (",", 0xBC), ("-", 0xBD), (".", 0xBE), ("/", 0xBF),
    ("`", 0xC0), ("[", 0xDB), ("\\", 0xDC), ("]", 0xDD), ("'", 0xDE), ("Oem102", 0xE2),
    ("LShift", 0xA0), ("RShift", 0xA1), ("LCtrl", 0xA2), ("RCtrl", 0xA3),
    ("LAlt", 0xA4), ("RAlt", 0xA5),
];

fn is_modifier_vk(vk: u16) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

fn vk_to_canonical(vk: u16) -> String {
    if let Some(&(name, _)) = KEY_TABLE.iter().find(|(_, code)| *code == vk) {
        return name.to_string();
    }
    match vk {
        0x10 => "LShift".to_string(),
        0x11 => "LCtrl".to_string(),
        0x12 => "LAlt".to_string(),
        _ => format!("VK_{vk}"),
    }
}

pub fn parse_hotkey(s: &str) -> Option<ParsedHotkey> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut win = false;
    let mut vk: Option<u16> = None;

    let raw_parts: Vec<&str> = trimmed
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if raw_parts.is_empty() {
        return None;
    }

    for (idx, &part) in raw_parts.iter().enumerate() {
        let is_last = idx + 1 == raw_parts.len();
        if (part.eq_ignore_ascii_case("ctrl") || part.eq_ignore_ascii_case("control")) && !is_last
        {
            ctrl = true;
        } else if part.eq_ignore_ascii_case("alt") && !is_last {
            alt = true;
        } else if part.eq_ignore_ascii_case("shift") && !is_last {
            shift = true;
        } else if (part.eq_ignore_ascii_case("win") || part.eq_ignore_ascii_case("super")) && !is_last
        {
            win = true;
        } else if part.eq_ignore_ascii_case("ctrl") || part.eq_ignore_ascii_case("control") {
            vk = Some(0x11);
        } else if part.eq_ignore_ascii_case("alt") {
            vk = Some(0x12);
        } else if part.eq_ignore_ascii_case("shift") {
            vk = Some(0x10);
        } else if part.eq_ignore_ascii_case("win") || part.eq_ignore_ascii_case("super") {
            vk = Some(0x5B);
        } else if let Some(&(_, code)) = KEY_TABLE.iter().find(|(n, _)| n.eq_ignore_ascii_case(part))
        {
            vk = Some(code);
        } else if let Some(rest) = part
            .strip_prefix("VK_")
            .or_else(|| part.strip_prefix("vk_"))
            .or_else(|| part.strip_prefix("VK"))
            .or_else(|| part.strip_prefix("vk"))
        {
            let parsed = if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
                u16::from_str_radix(hex, 16).ok()
            } else {
                rest.parse::<u16>().ok()
            };
            match parsed {
                Some(code) if (0x04..=0xFE).contains(&code) => vk = Some(code),
                _ => return None,
            }
        } else {
            return None;
        }
    }

    vk.map(|v| ParsedHotkey {
        ctrl,
        alt,
        shift,
        win,
        vk: v,
    })
}

pub fn format_hotkey(parsed: ParsedHotkey) -> String {
    let mut parts: Vec<String> = Vec::new();
    if parsed.ctrl {
        parts.push("Ctrl".to_string());
    }
    if parsed.alt {
        parts.push("Alt".to_string());
    }
    if parsed.shift {
        parts.push("Shift".to_string());
    }
    if parsed.win {
        parts.push("Win".to_string());
    }
    parts.push(vk_to_canonical(parsed.vk));
    parts.join("+")
}

pub fn normalize_hotkey(s: &str) -> String {
    parse_hotkey(s).map(format_hotkey).unwrap_or_default()
}

pub fn soundpad_vk_to_hotkey(modifiers: u32, vk: u16) -> String {
    if !(0x04..=0xFE).contains(&vk) {
        return String::new();
    }
    format_hotkey(ParsedHotkey {
        ctrl: (modifiers & 2) != 0,
        alt: (modifiers & 1) != 0,
        shift: (modifiers & 4) != 0,
        win: (modifiers & 8) != 0,
        vk,
    })
}

fn win32_vk_label(vk: u16) -> Option<String> {
    unsafe {
        let mut scan = MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC);
        if scan == 0 {
            return None;
        }
        if matches!(vk, 0x21..=0x28 | 0x2D | 0x2E | 0x5B | 0x5C | 0x5D | 0x6F | 0x90 | 0xA3 | 0xA5)
        {
            scan |= 0x100;
        }
        let lparam = ((scan & 0x1FF) << 16) as i32;
        let mut buf = [0u16; 64];
        let len = GetKeyNameTextW(lparam, buf.as_mut_ptr(), buf.len() as i32);
        if len > 0 {
            let name = String::from_utf16_lossy(&buf[..len as usize]).trim().to_string();
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    None
}

fn human_vk_label(vk: u16) -> String {
    match vk {
        0x04 => "Колёсико (Mouse3)".to_string(),
        0x05 => "Мышь 4 (Назад)".to_string(),
        0x06 => "Мышь 5 (Вперёд)".to_string(),
        0x08 => "Backspace".to_string(),
        0x09 => "Tab".to_string(),
        0x0D => "Enter".to_string(),
        0x10 => "Shift".to_string(),
        0x11 => "Ctrl".to_string(),
        0x12 => "Alt".to_string(),
        0x13 => "Pause".to_string(),
        0x14 => "Caps Lock".to_string(),
        0x1B => "Esc".to_string(),
        0x20 => "Пробел (Space)".to_string(),
        0x21 => "Page Up".to_string(),
        0x22 => "Page Down".to_string(),
        0x23 => "End".to_string(),
        0x24 => "Home".to_string(),
        0x25 => "Стрелка ←".to_string(),
        0x26 => "Стрелка ↑".to_string(),
        0x27 => "Стрелка →".to_string(),
        0x28 => "Стрелка ↓".to_string(),
        0x2C => "Print Screen".to_string(),
        0x2D => "Insert".to_string(),
        0x2E => "Delete".to_string(),
        0x5B => "Левый Win".to_string(),
        0x5C => "Правый Win".to_string(),
        0x5D => "Меню (Apps)".to_string(),
        0x60..=0x69 => format!("Num {}", vk - 0x60),
        0x6A => "Num *".to_string(),
        0x6B => "Num +".to_string(),
        0x6D => "Num -".to_string(),
        0x6E => "Num .".to_string(),
        0x6F => "Num /".to_string(),
        0x90 => "Num Lock".to_string(),
        0x91 => "Scroll Lock".to_string(),
        0xA0 => "Левый Shift".to_string(),
        0xA1 => "Правый Shift".to_string(),
        0xA2 => "Левый Ctrl".to_string(),
        0xA3 => "Правый Ctrl".to_string(),
        0xA4 => "Левый Alt".to_string(),
        0xA5 => "Правый Alt".to_string(),
        0xA6 => "Браузер Назад".to_string(),
        0xA7 => "Браузер Вперёд".to_string(),
        0xAD => "Звук Выкл (Медиа)".to_string(),
        0xAE => "Звук Тише (Медиа)".to_string(),
        0xAF => "Звук Громче (Медиа)".to_string(),
        0xB0 => "След. трек (Медиа)".to_string(),
        0xB1 => "Пред. трек (Медиа)".to_string(),
        0xB2 => "Стоп (Медиа)".to_string(),
        0xB3 => "Пауза/Плей (Медиа)".to_string(),
        0xBA => "; (Ж)".to_string(),
        0xBB => "= (Равно)".to_string(),
        0xBC => ", (Б)".to_string(),
        0xBD => "- (Минус)".to_string(),
        0xBE => ". (Ю)".to_string(),
        0xBF => "/ (Слэш)".to_string(),
        0xC0 => "` (Ё)".to_string(),
        0xDB => "[ (Х)".to_string(),
        0xDC => "\\ (Обратный слэш)".to_string(),
        0xDD => "] (Ъ)".to_string(),
        0xDE => "' (Э)".to_string(),
        0xE2 => "< > (Доп. клавиша)".to_string(),
        0x41 => "A (Ф)".to_string(),
        0x42 => "B (И)".to_string(),
        0x43 => "C (С)".to_string(),
        0x44 => "D (В)".to_string(),
        0x45 => "E (У)".to_string(),
        0x46 => "F (А)".to_string(),
        0x47 => "G (П)".to_string(),
        0x48 => "H (Р)".to_string(),
        0x49 => "I (Ш)".to_string(),
        0x4A => "J (О)".to_string(),
        0x4B => "K (Л)".to_string(),
        0x4C => "L (Д)".to_string(),
        0x4D => "M (Ь)".to_string(),
        0x4E => "N (Т)".to_string(),
        0x4F => "O (Щ)".to_string(),
        0x50 => "P (З)".to_string(),
        0x51 => "Q (Й)".to_string(),
        0x52 => "R (К)".to_string(),
        0x53 => "S (Ы)".to_string(),
        0x54 => "T (Е)".to_string(),
        0x55 => "U (Г)".to_string(),
        0x56 => "V (М)".to_string(),
        0x57 => "W (Ц)".to_string(),
        0x58 => "X (Ч)".to_string(),
        0x59 => "Y (Н)".to_string(),
        0x5A => "Z (Я)".to_string(),
        _ => {
            if let Some(&(name, _)) = KEY_TABLE.iter().find(|(_, code)| *code == vk) {
                name.to_string()
            } else if let Some(lbl) = win32_vk_label(vk) {
                lbl
            } else {
                format!("Клавиша VK {vk}")
            }
        }
    }
}

pub fn format_hotkey_human(s: &str) -> String {
    let Some(p) = parse_hotkey(s) else {
        return String::new();
    };
    let mut parts: Vec<String> = Vec::new();
    if p.ctrl {
        parts.push("Ctrl".to_string());
    }
    if p.alt {
        parts.push("Alt".to_string());
    }
    if p.shift {
        parts.push("Shift".to_string());
    }
    if p.win {
        parts.push("Win".to_string());
    }
    parts.push(human_vk_label(p.vk));
    parts.join(" + ")
}

pub fn format_hotkey_compact(s: &str) -> String {
    let Some(p) = parse_hotkey(s) else {
        return String::new();
    };
    let mut parts: Vec<String> = Vec::new();
    if p.ctrl {
        parts.push("Ctrl".to_string());
    }
    if p.alt {
        parts.push("Alt".to_string());
    }
    if p.shift {
        parts.push("Shift".to_string());
    }
    if p.win {
        parts.push("Win".to_string());
    }
    let key = match p.vk {
        0x04 => "Колёсико".to_string(),
        0x05 => "Мышь 4".to_string(),
        0x06 => "Мышь 5".to_string(),
        0xDC => "\\ (Слэш)".to_string(),
        0x20 => "Пробел".to_string(),
        _ => human_vk_label(p.vk),
    };
    parts.push(key);
    parts.join("+")
}

pub fn hotkey_tooltip(s: &str) -> String {
    let Some(p) = parse_hotkey(s) else {
        return "Горячая клавиша не назначена. Нажмите, чтобы выбрать любую клавишу или кнопку мыши.".to_string();
    };
    format!(
        "Назначено: {}\nСистемный код: {} (VK {})\nНажмите, чтобы изменить",
        format_hotkey_human(s),
        format_hotkey(p),
        p.vk
    )
}

fn is_vk_down(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

fn current_mods() -> (bool, bool, bool, bool) {
    let ctrl = is_vk_down(0x11) || is_vk_down(0xA2) || is_vk_down(0xA3);
    let alt = is_vk_down(0x12) || is_vk_down(0xA4) || is_vk_down(0xA5);
    let shift = is_vk_down(0x10) || is_vk_down(0xA0) || is_vk_down(0xA1);
    let win = is_vk_down(0x5B) || is_vk_down(0x5C);
    (ctrl, alt, shift, win)
}

pub fn hotkey_matches_state(
    p: ParsedHotkey,
    ctrl: bool,
    alt: bool,
    shift: bool,
    win: bool,
    vk_down: bool,
) -> bool {
    if !vk_down {
        return false;
    }
    let is_ctrl_vk = matches!(p.vk, 0x11 | 0xA2 | 0xA3);
    let is_alt_vk = matches!(p.vk, 0x12 | 0xA4 | 0xA5);
    let is_shift_vk = matches!(p.vk, 0x10 | 0xA0 | 0xA1);
    let is_win_vk = matches!(p.vk, 0x5B | 0x5C);
    (p.ctrl == ctrl || (is_ctrl_vk && !p.ctrl))
        && (p.alt == alt || (is_alt_vk && !p.alt))
        && (p.shift == shift || (is_shift_vk && !p.shift))
        && (p.win == win || (is_win_vk && !p.win))
}

pub enum CapturePoll {
    Idle,
    Holding { preview: String },
    Captured { hotkey: String },
    Cancelled,
}

pub struct HotkeyCaptureSession {
    ignored_vks: HashSet<u16>,
    candidate_mod_vk: Option<u16>,
}

impl HotkeyCaptureSession {
    pub fn new() -> Self {
        Self {
            ignored_vks: HashSet::new(),
            candidate_mod_vk: None,
        }
    }

    pub fn reset(&mut self) {
        self.ignored_vks.clear();
        self.candidate_mod_vk = None;
        for vk in 0x04u16..=0xFE {
            if is_vk_down(vk) {
                self.ignored_vks.insert(vk);
            }
        }
    }

    pub fn poll(&mut self) -> CapturePoll {
        self.ignored_vks.retain(|&vk| is_vk_down(vk));

        let (ctrl, alt, shift, win) = current_mods();
        for vk in 0x04u16..=0xFE {
            if vk == 0xFF || is_modifier_vk(vk) || self.ignored_vks.contains(&vk) {
                continue;
            }
            if is_vk_down(vk) {
                self.candidate_mod_vk = None;
                if vk == 0x1B && !ctrl && !alt && !shift && !win {
                    return CapturePoll::Cancelled;
                }
                let hk = format_hotkey(ParsedHotkey {
                    ctrl,
                    alt,
                    shift,
                    win,
                    vk,
                });
                return CapturePoll::Captured { hotkey: hk };
            }
        }

        // Support standalone modifier keys (Shift, LCtrl, RCtrl, RAlt, LWin, etc.)
        // if pressed and released without another key.
        let mod_vks: [u16; 8] = [0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x5B, 0x5C];
        let mut active_mod: Option<u16> = None;
        for vk in mod_vks {
            if !self.ignored_vks.contains(&vk) && is_vk_down(vk) {
                active_mod = Some(vk);
                break;
            }
        }

        if let Some(mvk) = active_mod {
            self.candidate_mod_vk = Some(mvk);
            let mut mods = Vec::new();
            if ctrl {
                mods.push("Ctrl");
            }
            if alt {
                mods.push("Alt");
            }
            if shift {
                mods.push("Shift");
            }
            if win {
                mods.push("Win");
            }
            return CapturePoll::Holding {
                preview: format!("{} ({})", mods.join(" + "), human_vk_label(mvk)),
            };
        }

        if let Some(mvk) = self.candidate_mod_vk.take() {
            return CapturePoll::Captured {
                hotkey: vk_to_canonical(mvk),
            };
        }

        CapturePoll::Idle
    }
}

const RI_KEY_BREAK_FLAG: u16 = 0x0001;
const RI_KEY_E0_FLAG: u16 = 0x0002;
const RAW_TIMER_ID: usize = 1;
const RAW_TIMER_MS: u32 = 12;

pub(crate) fn normalize_raw_keyboard_vk(vkey: u16, make_code: u16, flags: u16) -> Option<u16> {
    if vkey == 0 || vkey >= 0xFF {
        return None;
    }
    let is_e0 = (flags & RI_KEY_E0_FLAG) != 0;
    match vkey {
        0x10 => {
            let mapped = unsafe { MapVirtualKeyW(make_code as u32, MAPVK_VSC_TO_VK_EX) } as u16;
            Some(if mapped != 0 { mapped } else { 0xA0 })
        }
        0x11 => Some(if is_e0 { 0xA3 } else { 0xA2 }),
        0x12 => Some(if is_e0 { 0xA5 } else { 0xA4 }),
        _ => Some(vkey),
    }
}

pub(crate) fn extract_raw_mouse_transitions(button_flags: u16) -> Vec<(u16, bool)> {
    const MAP: &[(u16, u16, bool)] = &[
        (0x0010, 0x04, true),
        (0x0020, 0x04, false),
        (0x0040, 0x05, true),
        (0x0080, 0x05, false),
        (0x0100, 0x06, true),
        (0x0200, 0x06, false),
    ];
    let mut out = Vec::new();
    for &(mask, vk, down) in MAP {
        if (button_flags & mask) != 0 {
            out.push((vk, down));
        }
    }
    out
}

struct RawHotkeyState {
    table: Arc<Mutex<Arc<HotkeyTable>>>,
    suspended: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    action_tx: mpsc::Sender<HotkeyAction>,
    ctx: egui::Context,
    active_sounds: HashSet<String>,
    still_down: HashSet<String>,
    prev_tags: HashSet<String>,
    tag_buf: String,
    raw_down: [bool; 256],
    raw_misses: [u8; 256],
    just_released: [bool; 256],
}

impl RawHotkeyState {
    fn key_down(&self, vk: u16) -> bool {
        let idx = vk as usize;
        if idx >= 256 || self.just_released[idx] {
            return false;
        }
        self.raw_down[idx] || is_vk_down(vk)
    }

    fn current_mods(&self) -> (bool, bool, bool, bool) {
        let ctrl = self.key_down(0xA2) || self.key_down(0xA3) || self.key_down(0x11);
        let alt = self.key_down(0xA4) || self.key_down(0xA5) || self.key_down(0x12);
        let shift = self.key_down(0xA0) || self.key_down(0xA1) || self.key_down(0x10);
        let win = self.key_down(0x5B) || self.key_down(0x5C);
        (ctrl, alt, shift, win)
    }

    fn clear_pressed_cache(&mut self) {
        self.active_sounds.clear();
        self.still_down.clear();
        self.prev_tags.clear();
        self.raw_down.fill(false);
        self.raw_misses.fill(0);
        self.just_released.fill(false);
    }

    fn reconcile_stuck_keys(&mut self) {
        for vk in 1usize..255 {
            if !self.raw_down[vk] {
                continue;
            }
            if is_vk_down(vk as u16) {
                self.raw_misses[vk] = 0;
            } else {
                self.raw_misses[vk] = self.raw_misses[vk].saturating_add(1);
                if self.raw_misses[vk] >= 3 {
                    self.raw_down[vk] = false;
                    self.raw_misses[vk] = 0;
                }
            }
        }
    }

    fn evaluate(&mut self) {
        const NUM_TAGS: [&str; 9] = [
            "num:1", "num:2", "num:3", "num:4", "num:5", "num:6", "num:7", "num:8", "num:9",
        ];

        if self.stop_flag.load(Ordering::Relaxed) {
            return;
        }
        if self.suspended.load(Ordering::Relaxed) {
            self.active_sounds.clear();
            self.prev_tags.clear();
            return;
        }

        let tbl = Arc::clone(&*self.table.lock().unwrap());
        let (ctrl, alt, shift, win) = self.current_mods();

        // Toggle global hotkeys shortcut stays active even when hotkeys are disabled.
        if let Some(p) = parse_hotkey(&tbl.toggle_hotkeys) {
            let down = hotkey_matches_state(p, ctrl, alt, shift, win, self.key_down(p.vk));
            if down {
                if !self.prev_tags.contains("toggle_hk") {
                    self.prev_tags.insert("toggle_hk".to_string());
                    let _ = self.action_tx.send(HotkeyAction::ToggleHotkeys);
                    self.ctx.request_repaint();
                }
            } else {
                self.prev_tags.remove("toggle_hk");
            }
        }

        if !tbl.enabled {
            self.active_sounds.clear();
            return;
        }

        let special_list: &[(&str, &str, HotkeyAction)] = &[
            ("stop", &tbl.stop_all, HotkeyAction::StopAll),
            ("pause", &tbl.pause_resume, HotkeyAction::TogglePause),
            ("next", &tbl.play_next, HotkeyAction::PlayNext),
            ("prev", &tbl.play_prev, HotkeyAction::PlayPrev),
            ("rand", &tbl.play_random, HotkeyAction::PlayRandom),
            ("mode", &tbl.cycle_play_mode, HotkeyAction::CyclePlayMode),
            ("autokey", &tbl.toggle_auto_keys, HotkeyAction::ToggleAutoKeys),
            ("rec", &tbl.toggle_record, HotkeyAction::ToggleRecord),
            ("volup", &tbl.volume_up, HotkeyAction::VolumeUp),
            ("voldn", &tbl.volume_down, HotkeyAction::VolumeDown),
        ];

        for (tag, hk_str, act) in special_list {
            if let Some(p) = parse_hotkey(hk_str) {
                let down = hotkey_matches_state(p, ctrl, alt, shift, win, self.key_down(p.vk));
                if down {
                    if !self.prev_tags.contains(*tag) {
                        self.prev_tags.insert((*tag).to_string());
                        let _ = self.action_tx.send(act.clone());
                        self.ctx.request_repaint();
                    }
                } else {
                    self.prev_tags.remove(*tag);
                }
            } else {
                self.prev_tags.remove(*tag);
            }
        }

        for (cid, hk_str) in &tbl.category_bindings {
            self.tag_buf.clear();
            let _ = write!(&mut self.tag_buf, "cat:{cid}");
            if let Some(p) = parse_hotkey(hk_str) {
                let down = hotkey_matches_state(p, ctrl, alt, shift, win, self.key_down(p.vk));
                if down {
                    if !self.prev_tags.contains(self.tag_buf.as_str()) {
                        self.prev_tags.insert(self.tag_buf.clone());
                        let _ = self.action_tx.send(HotkeyAction::PlayCategoryRandom {
                            category_id: cid.clone(),
                        });
                        self.ctx.request_repaint();
                    }
                } else {
                    self.prev_tags.remove(self.tag_buf.as_str());
                }
            } else {
                self.prev_tags.remove(self.tag_buf.as_str());
            }
        }

        if tbl.numpad_enabled {
            let need_ctrl = tbl.numpad_modifier.eq_ignore_ascii_case("ctrl");
            let need_alt = tbl.numpad_modifier.eq_ignore_ascii_case("alt");
            let need_shift = tbl.numpad_modifier.eq_ignore_ascii_case("shift");
            for digit in 1usize..=9 {
                let vk = 0x60 + digit as u16;
                let tag = NUM_TAGS[digit - 1];
                let down = ctrl == need_ctrl
                    && alt == need_alt
                    && shift == need_shift
                    && !win
                    && self.key_down(vk);
                if down {
                    if !self.prev_tags.contains(tag) {
                        self.prev_tags.insert(tag.to_string());
                        let _ = self
                            .action_tx
                            .send(HotkeyAction::NumpadSlot { slot_1_to_9: digit });
                        self.ctx.request_repaint();
                    }
                } else {
                    self.prev_tags.remove(tag);
                }
            }
        }

        self.still_down.clear();
        for (sid, hk_str, hold) in &tbl.sound_bindings {
            if let Some(p) = parse_hotkey(hk_str) {
                let down = hotkey_matches_state(p, ctrl, alt, shift, win, self.key_down(p.vk));
                if down {
                    self.still_down.insert(sid.clone());
                    if !self.active_sounds.contains(sid) {
                        let _ = self.action_tx.send(HotkeyAction::PlaySound {
                            id: sid.clone(),
                            hold: *hold,
                        });
                        self.ctx.request_repaint();
                    }
                } else if *hold && self.active_sounds.contains(sid) {
                    let _ = self
                        .action_tx
                        .send(HotkeyAction::StopHeldSound { id: sid.clone() });
                    self.ctx.request_repaint();
                }
            }
        }
        std::mem::swap(&mut self.active_sounds, &mut self.still_down);
    }

    unsafe fn handle_raw_input(&mut self, hraw: HRAWINPUT) {
        let mut size: u32 = 0;
        let hdr_size = size_of::<RAWINPUTHEADER>() as u32;
        if unsafe { GetRawInputData(hraw, RID_INPUT, std::ptr::null_mut(), &mut size, hdr_size) }
            != 0
            || size == 0
        {
            return;
        }

        let mut stack_buf = [0u8; 128];
        let mut heap_buf: Vec<u8> = Vec::new();
        let ptr: *mut u8 = if (size as usize) <= stack_buf.len() {
            stack_buf.as_mut_ptr()
        } else {
            heap_buf.resize(size as usize, 0);
            heap_buf.as_mut_ptr()
        };

        let read = unsafe { GetRawInputData(hraw, RID_INPUT, ptr.cast(), &mut size, hdr_size) };
        if read == u32::MAX || read < hdr_size {
            return;
        }

        let raw = unsafe { &*(ptr.cast::<RAWINPUT>()) };
        let mut changed = false;
        let mut released_vks: Vec<u16> = Vec::new();

        if raw.header.dwType == RIM_TYPEKEYBOARD {
            let kb = unsafe { raw.data.keyboard };
            if let Some(vk) = normalize_raw_keyboard_vk(kb.VKey, kb.MakeCode, kb.Flags) {
                let is_up = (kb.Flags & RI_KEY_BREAK_FLAG) != 0;
                let idx = vk as usize;
                self.raw_down[idx] = !is_up;
                self.raw_misses[idx] = 0;
                if is_up {
                    self.just_released[idx] = true;
                    released_vks.push(vk);
                } else {
                    self.just_released[idx] = false;
                }
                changed = true;
            }
        } else if raw.header.dwType == RIM_TYPEMOUSE {
            let btn_flags = unsafe { raw.data.mouse.Anonymous.Anonymous.usButtonFlags };
            for (vk, down) in extract_raw_mouse_transitions(btn_flags) {
                let idx = vk as usize;
                self.raw_down[idx] = down;
                self.raw_misses[idx] = 0;
                if !down {
                    self.just_released[idx] = true;
                    released_vks.push(vk);
                } else {
                    self.just_released[idx] = false;
                }
                changed = true;
            }
        }

        if changed {
            self.evaluate();
            for vk in released_vks {
                self.just_released[vk as usize] = false;
            }
        }
    }
}

unsafe extern "system" fn raw_input_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RawHotkeyState };
    if msg == WM_INPUT && !ptr.is_null() {
        let state = unsafe { &mut *ptr };
        unsafe { state.handle_raw_input(lparam as HRAWINPUT) };
        return 0;
    } else if msg == WM_TIMER && !ptr.is_null() {
        let state = unsafe { &mut *ptr };
        if state.stop_flag.load(Ordering::Relaxed) {
            unsafe { DestroyWindow(hwnd) };
            return 0;
        }
        if state.suspended.load(Ordering::Relaxed) {
            state.clear_pressed_cache();
        } else {
            state.reconcile_stuck_keys();
            state.evaluate();
        }
        return 0;
    } else if msg == WM_CLOSE {
        unsafe { DestroyWindow(hwnd) };
        return 0;
    } else if msg == WM_DESTROY {
        unsafe {
            KillTimer(hwnd, RAW_TIMER_ID);
            if !ptr.is_null() {
                drop(Box::from_raw(ptr));
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            PostQuitMessage(0);
        }
        return 0;
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[derive(Clone)]
pub struct GlobalHotkeyMonitor {
    table: Arc<Mutex<Arc<HotkeyTable>>>,
    suspended: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    hwnd: Arc<AtomicUsize>,
}

impl GlobalHotkeyMonitor {
    pub fn start(
        action_tx: mpsc::Sender<HotkeyAction>,
        ctx: egui::Context,
    ) -> Self {
        let table = Arc::new(Mutex::new(Arc::new(HotkeyTable::default())));
        let suspended = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let hwnd_holder = Arc::new(AtomicUsize::new(0));

        let tbl_ref = Arc::clone(&table);
        let sus_ref = Arc::clone(&suspended);
        let stp_ref = Arc::clone(&stop_flag);
        let hwnd_clone = Arc::clone(&hwnd_holder);

        thread::spawn(move || unsafe {
            let class_name = to_wide("SounddeckRawHotkeySinkClass");
            let hinstance = GetModuleHandleW(std::ptr::null());
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(raw_input_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                to_wide("SounddeckRawHotkeySink").as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                hinstance,
                std::ptr::null(),
            );

            let mut state = Box::new(RawHotkeyState {
                table: tbl_ref,
                suspended: sus_ref,
                stop_flag: stp_ref.clone(),
                action_tx,
                ctx,
                active_sounds: HashSet::new(),
                still_down: HashSet::new(),
                prev_tags: HashSet::new(),
                tag_buf: String::with_capacity(64),
                raw_down: [false; 256],
                raw_misses: [0; 256],
                just_released: [false; 256],
            });

            if hwnd.is_null() {
                while !stp_ref.load(Ordering::Relaxed) {
                    state.reconcile_stuck_keys();
                    state.evaluate();
                    thread::sleep(Duration::from_millis(RAW_TIMER_MS as u64));
                }
                return;
            }

            hwnd_clone.store(hwnd as usize, Ordering::Release);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);

            // Register keyboard + mouse Raw Input sinks so keys fire even behind fullscreen/DirectInput games.
            let devices = [
                RAWINPUTDEVICE {
                    usUsagePage: 0x01,
                    usUsage: 0x06,
                    dwFlags: RIDEV_INPUTSINK,
                    hwndTarget: hwnd,
                },
                RAWINPUTDEVICE {
                    usUsagePage: 0x01,
                    usUsage: 0x02,
                    dwFlags: RIDEV_INPUTSINK,
                    hwndTarget: hwnd,
                },
            ];
            let _ = RegisterRawInputDevices(
                devices.as_ptr(),
                devices.len() as u32,
                size_of::<RAWINPUTDEVICE>() as u32,
            );
            SetTimer(hwnd, RAW_TIMER_ID, RAW_TIMER_MS, None);

            let mut msg: MSG = std::mem::zeroed();
            while !stp_ref.load(Ordering::Relaxed)
                && GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0
            {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            hwnd_clone.store(0, Ordering::Release);
        });

        Self {
            table,
            suspended,
            stop_flag,
            hwnd: hwnd_holder,
        }
    }

    pub fn update_table(&self, new_table: HotkeyTable) {
        *self.table.lock().unwrap() = Arc::new(new_table);
    }

    pub fn set_suspended(&self, val: bool) {
        self.suspended.store(val, Ordering::Relaxed);
    }

    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        let raw = self.hwnd.load(Ordering::Acquire);
        if raw != 0 {
            unsafe {
                PostMessageW(raw as HWND, WM_CLOSE, 0, 0);
            }
        }
    }
}

/// Simulates Push-to-Talk key press/release via Win32 SendInput.
pub struct AutoKeyController {
    held_binding: Option<ParsedHotkey>,
    was_playing: bool,
}

impl AutoKeyController {
    pub fn new() -> Self {
        Self {
            held_binding: None,
            was_playing: false,
        }
    }

    pub fn sync(&mut self, should_activate: bool, binding_str: &str, hold_mode: bool) {
        let parsed = parse_hotkey(binding_str);
        if should_activate && !self.was_playing {
            if let Some(p) = parsed {
                if hold_mode {
                    send_hotkey_state(p, true);
                    self.held_binding = Some(p);
                } else {
                    send_hotkey_state(p, true);
                    send_hotkey_state(p, false);
                }
            }
            self.was_playing = true;
        } else if !should_activate && self.was_playing {
            if let Some(prev) = self.held_binding.take() {
                send_hotkey_state(prev, false);
            } else if !hold_mode {
                if let Some(p) = parsed {
                    send_hotkey_state(p, true);
                    send_hotkey_state(p, false);
                }
            }
            self.was_playing = false;
        }
    }

    pub fn release_all(&mut self) {
        if let Some(prev) = self.held_binding.take() {
            send_hotkey_state(prev, false);
        }
        self.was_playing = false;
    }
}

impl Drop for AutoKeyController {
    fn drop(&mut self) {
        self.release_all();
    }
}

fn send_key_input(vk: u16, down: bool) {
    let mut flags = if down { 0 } else { KEYEVENTF_KEYUP };
    if matches!(vk, 0x21..=0x28 | 0x2D | 0x2E | 0x6F | 0xA3 | 0xA5) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    let inp = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe {
        SendInput(1, &inp, size_of::<INPUT>() as i32);
    }
}

fn send_mouse_button(vk: u16, down: bool) {
    let (flags, data) = match vk {
        0x04 => (if down { MOUSEEVENTF_MIDDLEDOWN } else { MOUSEEVENTF_MIDDLEUP }, 0),
        0x05 => (if down { MOUSEEVENTF_XDOWN } else { MOUSEEVENTF_XUP }, 1),
        0x06 => (if down { MOUSEEVENTF_XDOWN } else { MOUSEEVENTF_XUP }, 2),
        _ => return,
    };
    let inp = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe {
        SendInput(1, &inp, size_of::<INPUT>() as i32);
    }
}

fn send_hotkey_state(hk: ParsedHotkey, down: bool) {
    if down {
        if hk.ctrl {
            send_key_input(0x11, true);
        }
        if hk.alt {
            send_key_input(0x12, true);
        }
        if hk.shift {
            send_key_input(0x10, true);
        }
        if hk.win {
            send_key_input(0x5B, true);
        }
        if matches!(hk.vk, 0x04..=0x06) {
            send_mouse_button(hk.vk, true);
        } else {
            send_key_input(hk.vk, true);
        }
    } else {
        if matches!(hk.vk, 0x04..=0x06) {
            send_mouse_button(hk.vk, false);
        } else {
            send_key_input(hk.vk, false);
        }
        if hk.win {
            send_key_input(0x5B, false);
        }
        if hk.shift {
            send_key_input(0x10, false);
        }
        if hk.alt {
            send_key_input(0x12, false);
        }
        if hk.ctrl {
            send_key_input(0x11, false);
        }
    }
}

pub enum TrayCommand {
    OpenWindow,
    StopAll,
    ToggleHotkeys,
    ExitApp,
}

struct TrayWindowState {
    tx: mpsc::Sender<TrayCommand>,
    ctx: egui::Context,
    hicon: HICON,
    hotkeys_on: Arc<AtomicBool>,
}

const WM_TRAY_CALLBACK: u32 = WM_USER + 42;
const CMD_OPEN: usize = 1001;
const CMD_STOP: usize = 1002;
const CMD_TOGGLE_HK: usize = 1003;
const CMD_EXIT: usize = 1004;

pub struct TrayController {
    hwnd: Arc<Mutex<usize>>,
    hotkeys_on: Arc<AtomicBool>,
}

impl TrayController {
    pub fn start(tx: mpsc::Sender<TrayCommand>, ctx: egui::Context, initial_hk_on: bool) -> Self {
        let hwnd_holder = Arc::new(Mutex::new(0usize));
        let hwnd_clone = Arc::clone(&hwnd_holder);
        let hotkeys_on = Arc::new(AtomicBool::new(initial_hk_on));
        let hk_clone = Arc::clone(&hotkeys_on);

        thread::spawn(move || unsafe {
            let class_name = to_wide("SounddeckTrayWndClass");
            let hinstance = GetModuleHandleW(std::ptr::null());
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(tray_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                to_wide("SounddeckTray").as_ptr(),
                0,
                0,
                0,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinstance,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return;
            }
            *hwnd_clone.lock().unwrap() = hwnd as usize;

            let hicon = create_studio_hicon();
            let state = Box::new(TrayWindowState {
                tx,
                ctx,
                hicon,
                hotkeys_on: hk_clone,
            });
            windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                hwnd,
                windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                Box::into_raw(state) as isize,
            );

            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = 1;
            nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY_CALLBACK;
            nid.hIcon = hicon;
            let tip = to_wide("Sounddeck Offline");
            for (i, &c) in tip.iter().take(127).enumerate() {
                nid.szTip[i] = c;
            }
            Shell_NotifyIconW(NIM_ADD, &nid);

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });

        Self {
            hwnd: hwnd_holder,
            hotkeys_on,
        }
    }

    pub fn set_hotkeys_state(&self, val: bool) {
        self.hotkeys_on.store(val, Ordering::Relaxed);
    }

    pub fn stop(&self) {
        let raw = *self.hwnd.lock().unwrap();
        if raw != 0 {
            unsafe {
                PostMessageW(raw as HWND, WM_CLOSE, 0, 0);
            }
        }
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        ) as *mut TrayWindowState
    };

    if msg == WM_TRAY_CALLBACK && !ptr.is_null() {
        let state = unsafe { &*ptr };
        let event = lparam as u32;
        if event == WM_LBUTTONDBLCLK {
            let _ = state.tx.send(TrayCommand::OpenWindow);
            state.ctx.request_repaint();
            return 0;
        } else if event == WM_RBUTTONUP {
            unsafe {
                let menu = CreatePopupMenu();
                let hk_label = if state.hotkeys_on.load(Ordering::Relaxed) {
                    "Горячие клавиши: Вкл"
                } else {
                    "Горячие клавиши: Выкл"
                };
                AppendMenuW(menu, MF_STRING, CMD_OPEN, to_wide("Открыть Sounddeck").as_ptr());
                AppendMenuW(menu, MF_STRING, CMD_STOP, to_wide("Остановить все звуки").as_ptr());
                AppendMenuW(menu, MF_STRING, CMD_TOGGLE_HK, to_wide(hk_label).as_ptr());
                AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                AppendMenuW(menu, MF_STRING, CMD_EXIT, to_wide("Выход").as_ptr());

                let mut pt = POINT { x: 0, y: 0 };
                GetCursorPos(&mut pt);
                SetForegroundWindow(hwnd);
                TrackPopupMenu(menu, TPM_LEFTALIGN, pt.x, pt.y, 0, hwnd, std::ptr::null());
                PostMessageW(hwnd, WM_NULL, 0, 0);
                DestroyMenu(menu);
            }
            return 0;
        }
    } else if msg == WM_COMMAND && !ptr.is_null() {
        let state = unsafe { &*ptr };
        let cmd = wparam & 0xFFFF;
        match cmd {
            CMD_OPEN => {
                let _ = state.tx.send(TrayCommand::OpenWindow);
                state.ctx.request_repaint();
            }
            CMD_STOP => {
                let _ = state.tx.send(TrayCommand::StopAll);
                state.ctx.request_repaint();
            }
            CMD_TOGGLE_HK => {
                let _ = state.tx.send(TrayCommand::ToggleHotkeys);
                state.ctx.request_repaint();
            }
            CMD_EXIT => {
                let _ = state.tx.send(TrayCommand::ExitApp);
                state.ctx.request_repaint();
            }
            _ => {}
        }
        return 0;
    } else if msg == WM_CLOSE {
        unsafe {
            DestroyWindow(hwnd);
        }
        return 0;
    } else if msg == WM_DESTROY {
        unsafe {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = 1;
            Shell_NotifyIconW(NIM_DELETE, &nid);
            if !ptr.is_null() {
                let boxed = Box::from_raw(ptr);
                if !boxed.hicon.is_null() {
                    DestroyIcon(boxed.hicon);
                }
            }
            PostQuitMessage(0);
        }
        return 0;
    }

    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

pub fn generate_studio_icon_rgba() -> Vec<u8> {
    let w = 32usize;
    let h = 32usize;
    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) * 4;
            let dx = x as i32 - 15;
            let dy = y as i32 - 15;
            let inside = x >= 2 && x < 30 && y >= 2 && y < 30 && (dx.abs() + dy.abs() < 26);
            if !inside {
                continue;
            }
            let border = x == 2 || x == 29 || y == 2 || y == 29;
            let bar1 = (7..=10).contains(&x) && (14..=24).contains(&y);
            let bar2 = (14..=17).contains(&x) && (7..=24).contains(&y);
            let bar3 = (21..=24).contains(&x) && (11..=24).contains(&y);

            let (r, g, b) = if border {
                (240, 122, 46)
            } else if bar1 || bar3 {
                (240, 122, 46)
            } else if bar2 {
                (241, 243, 245)
            } else {
                (20, 23, 29)
            };
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = 255;
        }
    }
    rgba
}

unsafe fn create_studio_hicon() -> HICON {
    let rgba = generate_studio_icon_rgba();
    let mut bgra = vec![0u8; rgba.len()];
    for i in (0..rgba.len()).step_by(4) {
        bgra[i] = rgba[i + 2];
        bgra[i + 1] = rgba[i + 1];
        bgra[i + 2] = rgba[i];
        bgra[i + 3] = rgba[i + 3];
    }
    let mask = [0u8; (32 * 32) / 8];
    unsafe { CreateIcon(std::ptr::null_mut(), 32, 32, 1, 32, mask.as_ptr(), bgra.as_ptr()) }
}

static SINGLE_INSTANCE_MUTEX: AtomicIsize = AtomicIsize::new(0);

fn release_single_instance_mutex() {
    let raw = SINGLE_INSTANCE_MUTEX.swap(0, Ordering::AcqRel);
    if raw != 0 {
        unsafe { CloseHandle(raw as HANDLE) };
    }
}

/// Ensures only one instance runs; returns true if this process owns the mutex.
pub fn acquire_single_instance_or_focus(window_title: &str) -> bool {
    let mutex_name = to_wide("Local\\SounddeckOfflineRustMutex");
    let wait_relaunch = std::env::args().any(|a| a == "--wait-instance");
    let attempts = if wait_relaunch { 35 } else { 1 };

    for attempt in 0..attempts {
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 1, mutex_name.as_ptr());
            if !handle.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                if attempt + 1 < attempts {
                    thread::sleep(Duration::from_millis(150));
                    continue;
                }
                let hwnd = FindWindowW(std::ptr::null(), to_wide(window_title).as_ptr());
                if !hwnd.is_null() {
                    ShowWindow(hwnd, SW_SHOW);
                    ShowWindow(hwnd, SW_RESTORE);
                    SetForegroundWindow(hwnd);
                }
                return false;
            }
            SINGLE_INSTANCE_MUTEX.store(handle as isize, Ordering::Release);
            return true;
        }
    }
    false
}

unsafe fn is_token_elevated(process_handle: HANDLE) -> bool {
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(process_handle, TOKEN_QUERY, &mut token) } == 0
        || token.is_null()
    {
        return false;
    }
    let mut elevation: TOKEN_ELEVATION = unsafe { std::mem::zeroed() };
    let mut ret_len: u32 = 0;
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
    };
    unsafe { CloseHandle(token) };
    ok != 0 && elevation.TokenIsElevated != 0
}

/// Returns true when Sounddeck itself is running with Administrator privileges.
pub fn is_process_elevated() -> bool {
    unsafe { is_token_elevated(GetCurrentProcess()) }
}

/// Returns true when the current foreground window belongs to an elevated process (UIPI blocker).
pub fn is_foreground_elevated() -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return false;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return false;
        }
        let proc_handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if proc_handle.is_null() {
            // ERROR_ACCESS_DENIED when querying a higher-privilege/anti-cheat process strongly indicates elevation.
            return !is_process_elevated() && GetLastError() == 5;
        }
        let elevated = is_token_elevated(proc_handle);
        CloseHandle(proc_handle);
        elevated
    }
}

/// Launches an elevated copy of Sounddeck via Windows UAC and releases the mutex if accepted.
pub fn relaunch_as_admin() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Путь к exe не найден: {e}"))?;
    let w_verb = to_wide("runas");
    let w_file = to_wide(&exe.to_string_lossy());
    let w_args = to_wide("--wait-instance");
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            w_verb.as_ptr(),
            w_file.as_ptr(),
            w_args.as_ptr(),
            std::ptr::null(),
            SW_SHOW,
        )
    } as isize;

    if rc <= 32 {
        return Err("Перезапуск от администратора отменён или заблокирован.".to_string());
    }
    release_single_instance_mutex();
    Ok(())
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub struct InstalledSoundpadConfig {
    pub spl_path: Option<PathBuf>,
    pub play_mode: Option<u32>,
    pub play_volume: Option<u32>,
    pub hotkeys_enabled: Option<bool>,
    pub auto_keys_enabled: Option<bool>,
    pub auto_stop_by_hotkey: Option<bool>,
    pub normalize_volume: Option<bool>,
    pub normalize_target_decibel: Option<u32>,
    pub minimize_to_tray: Option<bool>,
    pub dark_theme: Option<bool>,
    pub numpad_enabled: Option<bool>,
    pub numpad_modifier: Option<u32>,
    pub special_bindings: HashMap<String, String>,
}

fn read_reg_u32(hkey: HKEY, name: &str) -> Option<u32> {
    let wname = to_wide(name);
    let mut reg_type: u32 = 0;
    let mut buf = [0u8; 64];
    let mut val_len: u32 = buf.len() as u32;
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            wname.as_ptr(),
            std::ptr::null_mut(),
            &mut reg_type,
            buf.as_mut_ptr(),
            &mut val_len,
        )
    };
    if rc != 0 {
        return None;
    }
    if reg_type == REG_DWORD && val_len >= 4 {
        Some(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]))
    } else if reg_type == REG_SZ && val_len >= 2 {
        let u16_count = (val_len as usize) / 2;
        let units: Vec<u16> = buf[..u16_count * 2]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        String::from_utf16(&units)
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
            .and_then(|n| u32::try_from(n).ok())
    } else {
        None
    }
}

pub fn detect_installed_soundpad() -> Option<InstalledSoundpadConfig> {
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
    let lepp_dir = appdata.map(|p| p.join("Leppsoft"));
    let spl_path = lepp_dir
        .as_ref()
        .map(|d| d.join("soundlist.spl"))
        .filter(|p| p.is_file());

    let mut cfg = InstalledSoundpadConfig {
        spl_path,
        play_mode: None,
        play_volume: None,
        hotkeys_enabled: None,
        auto_keys_enabled: None,
        auto_stop_by_hotkey: None,
        normalize_volume: None,
        normalize_target_decibel: None,
        minimize_to_tray: None,
        dark_theme: None,
        numpad_enabled: None,
        numpad_modifier: None,
        special_bindings: HashMap::new(),
    };

    let subkey = to_wide(r"Software\Leppsoft\Soundpad\MainFrame");
    let mut hkey: HKEY = std::ptr::null_mut();
    let opened = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) };
    if opened == 0 && !hkey.is_null() {
        cfg.play_mode = read_reg_u32(hkey, "playMode");
        cfg.play_volume = read_reg_u32(hkey, "playVolume");
        cfg.hotkeys_enabled = read_reg_u32(hkey, "hotkeysEnabled").map(|v| v != 0);
        cfg.auto_keys_enabled = read_reg_u32(hkey, "autoKeysEnabled").map(|v| v != 0);
        cfg.auto_stop_by_hotkey = read_reg_u32(hkey, "autoStopByHotkey").map(|v| v != 0);
        cfg.normalize_volume = read_reg_u32(hkey, "normalizeVolume").map(|v| v != 0);
        cfg.normalize_target_decibel = read_reg_u32(hkey, "normalizeTargetDecibel");
        let min_tray = read_reg_u32(hkey, "minimizeToTray").unwrap_or(0) != 0;
        let min_close = read_reg_u32(hkey, "minimizeInsteadOfClose").unwrap_or(0) != 0;
        cfg.minimize_to_tray = Some(min_tray || min_close);
        cfg.dark_theme = read_reg_u32(hkey, "theme").map(|v| v != 1);
        cfg.numpad_enabled = read_reg_u32(hkey, "enableHotkeyNumCodeModifier").map(|v| v != 0);
        cfg.numpad_modifier = read_reg_u32(hkey, "hotkeyNumCodeModifier");

        let special_keys = [
            ("stop", "stopKey", "stopKeyModifiers"),
            ("pause", "pauseResumeKey", "pauseResumeKeyModifiers"),
            ("prev", "playPreviousKey", "playPreviousKeyModifiers"),
            ("next", "playNextKey", "playNextKeyModifiers"),
            ("rand", "randomPlaybackAllKey", "randomPlaybackAllKeyModifiers"),
            ("rand_cat", "randomPlaybackKey", "randomPlaybackKeyModifiers"),
            ("mode", "playModeSwitchKey", "playModeSwitchKeyModifiers"),
            ("toggle_hk", "hotkeysToggleKey", "hotkeysToggleKeyModifiers"),
            ("toggle_ak", "autoKeysToggleKey", "autoKeysToggleKeyModifiers"),
            ("rec", "recordBeginKey", "recordBeginKeyModifiers"),
            ("vol_up", "volumeRaise1Key", "volumeRaise1KeyModifiers"),
            ("vol_down", "volumeLower1Key", "volumeLower1KeyModifiers"),
        ];
        for (slot, k_name, m_name) in special_keys {
            if let Some(vk) = read_reg_u32(hkey, k_name).filter(|&v| v > 0 && v <= 0xFE) {
                let mods = read_reg_u32(hkey, m_name).unwrap_or(0);
                let hk = soundpad_vk_to_hotkey(mods, vk as u16);
                if !hk.is_empty() {
                    cfg.special_bindings.insert(slot.to_string(), hk);
                }
            }
        }
        unsafe {
            RegCloseKey(hkey);
        }
    } else if cfg.spl_path.is_none() {
        return None;
    }

    Some(cfg)
}

pub fn open_windows_recording_settings() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new("rundll32.exe")
        .args(["shell32.dll,Control_RunDLL", "mmsys.cpl,,1"])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

const AUDIO_POLICY_CS: &str = r#"
using System;
using System.Runtime.InteropServices;
[ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")]
public class MMDeviceEnumerator {}
[Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IMMDeviceEnumerator {
    int EnumAudioEndpoints(int dataFlow, int dwStateMask, out IntPtr ppDevices);
    int GetDefaultAudioEndpoint(int dataFlow, int role, out IMMDevice ppEndpoint);
}
[Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IMMDevice {
    int Activate(ref Guid iid, int dwClsCtx, IntPtr pActivationParams, out IntPtr ppInterface);
    int OpenPropertyStore(int stgmAccess, out IntPtr ppProperties);
    int GetId([MarshalAs(UnmanagedType.LPWStr)] out string ppstrId);
}
[ComImport, Guid("870af99c-171d-4f9e-af0d-e63df40c2bc9")]
public class PolicyConfigClient {}
[Guid("f8679f50-850a-41cf-9c72-430f290290c8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IPolicyConfig {
    int Unused1(); int Unused2(); int Unused3(); int Unused4(); int Unused5();
    int Unused6(); int Unused7(); int Unused8(); int Unused9(); int Unused10();
    int SetDefaultEndpoint([MarshalAs(UnmanagedType.LPWStr)] string wszDeviceId, int eRole);
}
public class SounddeckAudioPolicy {
    public static string GetDefaultId(int flow) {
        var en = (IMMDeviceEnumerator)(new MMDeviceEnumerator());
        IMMDevice dev;
        string id;
        if (en.GetDefaultAudioEndpoint(flow, 0, out dev) != 0) return "";
        dev.GetId(out id);
        return id ?? "";
    }
    public static int SetDefault(string id) {
        if (string.IsNullOrEmpty(id)) return 1;
        var pc = (IPolicyConfig)(new PolicyConfigClient());
        return pc.SetDefaultEndpoint(id, 0) | pc.SetDefaultEndpoint(id, 1) | pc.SetDefaultEndpoint(id, 2);
    }
}
"#;

pub fn download_and_launch_vbcable_installer(dest_dir: &std::path::Path) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let _ = std::fs::create_dir_all(dest_dir);
    let zip_path = dest_dir.join("VBCABLE_Driver_Pack.zip");
    let extract_dir = dest_dir.join("extracted");

    let ps_script = format!(
        r#"$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
{cs}
'@
$preRender = [SounddeckAudioPolicy]::GetDefaultId(0)
$preCap = [SounddeckAudioPolicy]::GetDefaultId(1)

$zip = '{zip}'
$dir = '{dir}'
$exe = $null
if (Test-Path $dir) {{
  $exe = Get-ChildItem -Path $dir -Recurse -Filter 'VBCABLE_Setup_x64.exe' | Select-Object -First 1
}}
if (-not $exe) {{
  $urls = @(
    'https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip',
    'https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack43.zip'
  )
  $ok = $false
  foreach ($u in $urls) {{
    try {{
      Invoke-WebRequest -Uri $u -OutFile $zip -UseBasicParsing -TimeoutSec 25
      if ((Test-Path $zip) -and ((Get-Item $zip).Length -gt 100000)) {{
        $ok = $true
        break
      }}
    }} catch {{}}
  }}
  if (-not $ok) {{ throw 'Не удалось скачать официальный драйвер VB-CABLE' }}
  if (Test-Path $dir) {{ Remove-Item $dir -Recurse -Force }}
  Expand-Archive -Path $zip -DestinationPath $dir -Force
  $exe = Get-ChildItem -Path $dir -Recurse -Filter 'VBCABLE_Setup_x64.exe' | Select-Object -First 1
}}
if (-not $exe) {{
  $exe = Get-ChildItem -Path $dir -Recurse -Filter 'VBCABLE_Setup*.exe' | Select-Object -First 1
}}
if (-not $exe) {{ throw 'Не найден установщик VBCABLE_Setup_x64.exe в архиве' }}

$p = Start-Process -FilePath $exe.FullName -WorkingDirectory $exe.DirectoryName -Verb RunAs -PassThru
$p.WaitForExit()

# Restore user's pre-install headphones playback and microphone defaults immediately
# so VB-CABLE installation never silences system audio or physical mic.
if ($preRender) {{ [void][SounddeckAudioPolicy]::SetDefault($preRender) }}
if ($preCap) {{ [void][SounddeckAudioPolicy]::SetDefault($preCap) }}
Write-Output ("EXIT=" + $p.ExitCode)"#,
        cs = AUDIO_POLICY_CS,
        zip = zip_path.to_string_lossy().replace('\'', "''"),
        dir = extract_dir.to_string_lossy().replace('\'', "''"),
    );

    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps_script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Ошибка запуска PowerShell: {e}"))?;

    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "Установка VB-CABLE отменена или завершилась с ошибкой.".to_string()
        } else {
            err
        });
    }
    Ok("VB-CABLE установлен, устройства по умолчанию защищены.".to_string())
}

pub fn set_windows_audio_routing(use_cable_capture: bool) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let want_cable = if use_cable_capture { "$true" } else { "$false" };
    let ps_script = format!(
        r#"$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
{cs}
'@
$wantCable = {want_cable}

function Find-EndpointId($kind, [bool]$preferVirtual, [bool]$skipStereoMix) {{
  $base = "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\$kind"
  $fallback = $null
  foreach ($k in (Get-ChildItem $base -ErrorAction SilentlyContinue)) {{
    $state = (Get-ItemProperty $k.PSPath -ErrorAction SilentlyContinue).DeviceState
    if ($state -ne 1) {{ continue }}
    $props = Get-ItemProperty (Join-Path $k.PSPath 'Properties') -ErrorAction SilentlyContinue
    $name = [string]$props.'{{a45c254e-df1c-4efd-8020-67d146a850e0}},2'
    $desc = [string]$props.'{{b3f8fa53-0004-438e-9003-51a46e139bfc}},6'
    $full = "$name $desc".ToLowerInvariant()
    $isCable = $full -match 'cable|vb-audio|voicemeeter'
    $isMix = $full -match 'стерео микшер|stereo mix'
    if ($preferVirtual) {{
      if ($isCable) {{ return "{{0.0.$(if ($kind -eq 'Render') {{'0'}} else {{'1'}}).00000000}}.$($k.PSChildName)" }}
    }} else {{
      if (-not $isCable -and (-not $skipStereoMix -or -not $isMix)) {{
        $ep = "{{0.0.$(if ($kind -eq 'Render') {{'0'}} else {{'1'}}).00000000}}.$($k.PSChildName)"
        if ($full -match 'headphones|headset|microphone|usb|наушники|микрофон|динамики|speakers') {{ return $ep }}
        if (-not $fallback) {{ $fallback = $ep }}
      }}
    }}
  }}
  return $fallback
}}

$curRender = [SounddeckAudioPolicy]::GetDefaultId(0)
$curRenderGuid = ($curRender -replace '^.*\.', '')
$curRenderProps = if ($curRenderGuid) {{ Get-ItemProperty "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\$curRenderGuid\Properties" -ErrorAction SilentlyContinue }} else {{ $null }}
$curRenderText = if ($curRenderProps) {{ ("$($curRenderProps.'{{a45c254e-df1c-4efd-8020-67d146a850e0}},2') $($curRenderProps.'{{b3f8fa53-0004-438e-9003-51a46e139bfc}},6')").ToLowerInvariant() }} else {{ '' }}
if (-not $curRender -or ($curRenderText -match 'cable|vb-audio|voicemeeter')) {{
  $hwRender = Find-EndpointId 'Render' $false $false
  if ($hwRender) {{ [void][SounddeckAudioPolicy]::SetDefault($hwRender) }}
}}

if ($wantCable) {{
  $cCap = Find-EndpointId 'Capture' $true $false
  if (-not $cCap) {{ throw 'Виртуальный кабель CABLE Output не найден.' }}
  [void][SounddeckAudioPolicy]::SetDefault($cCap)
  Write-Output 'Вход по умолчанию для игр: CABLE Output (наушники защищены).'
}} else {{
  $hwCap = Find-EndpointId 'Capture' $false $true
  if (-not $hwCap) {{ throw 'Аппаратный микрофон не найден.' }}
  [void][SounddeckAudioPolicy]::SetDefault($hwCap)
  Write-Output 'Аппаратный микрофон по умолчанию восстановлен.'
}}"#,
        cs = AUDIO_POLICY_CS,
        want_cable = want_cable
    );

    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps_script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Ошибка PowerShell: {e}"))?;

    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "Не удалось переключить аудиоустройство Windows.".to_string()
        } else {
            err
        });
    }
    let msg = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok(if msg.is_empty() {
        "Аудиоустройства Windows обновлены.".to_string()
    } else {
        msg
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_parsing_and_formatting() {
        assert_eq!(normalize_hotkey("shift+ctrl+numpad1"), "Ctrl+Shift+Numpad1");
        assert_eq!(normalize_hotkey("alt+mouse4"), "Alt+Mouse4");
        assert_eq!(normalize_hotkey("pause"), "Pause");
        assert_eq!(normalize_hotkey("win+vk_220"), "Win+\\");
        assert_eq!(soundpad_vk_to_hotkey(0, 33), "PageUp");
        assert_eq!(soundpad_vk_to_hotkey(0, 220), "\\");
        assert_eq!(soundpad_vk_to_hotkey(2, 34), "Ctrl+PageDown");
        assert_eq!(soundpad_vk_to_hotkey(0, 45), "Insert");
        assert!(format_hotkey_human("\\").contains("Обратный слэш"));
        assert!(format_hotkey_human("Mouse4").contains("Мышь 4"));
        let lshift = parse_hotkey("LShift").unwrap();
        assert!(hotkey_matches_state(lshift, false, false, true, false, true));
        assert!(!hotkey_matches_state(lshift, true, false, true, false, true));
        let rctrl = parse_hotkey("RCtrl").unwrap();
        assert!(hotkey_matches_state(rctrl, true, false, false, false, true));
        let media = parse_hotkey("vk_179").unwrap();
        assert_eq!(format_hotkey(media), "MediaPlay");
        assert!(format_hotkey_compact("Mouse4").contains("Мышь 4"));
        assert!(hotkey_tooltip("Ctrl+K").contains("VK 75"));
        assert!(parse_hotkey("NonExistentKey").is_none());
    }

    #[test]
    fn raw_input_vk_and_mouse_mapping() {
        assert_eq!(normalize_raw_keyboard_vk(0x11, 0x1D, 0), Some(0xA2));
        assert_eq!(
            normalize_raw_keyboard_vk(0x11, 0x1D, RI_KEY_E0_FLAG),
            Some(0xA3)
        );
        assert_eq!(normalize_raw_keyboard_vk(0x12, 0x38, 0), Some(0xA4));
        assert_eq!(
            normalize_raw_keyboard_vk(0x12, 0x38, RI_KEY_E0_FLAG),
            Some(0xA5)
        );
        assert_eq!(normalize_raw_keyboard_vk(0xFF, 0, 0), None);
        assert_eq!(normalize_raw_keyboard_vk(0x70, 0x3B, 0), Some(0x70));

        assert_eq!(extract_raw_mouse_transitions(0x0010), vec![(0x04, true)]);
        assert_eq!(
            extract_raw_mouse_transitions(0x0040 | 0x0200),
            vec![(0x05, true), (0x06, false)]
        );
    }
}
