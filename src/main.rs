#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio_decode;
mod audio_engine;
mod model;
mod ui;
mod win32;

use eframe::egui;
use std::path::PathBuf;
use std::sync::Arc;

fn resolve_base_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            // If running from target/release or target/debug during development, anchor data beside Cargo.toml.
            let is_target_build = parent
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n == "release" || n == "debug")
                .unwrap_or(false);
            if is_target_build {
                if let Some(proj_root) = parent.parent().and_then(|p| p.parent()) {
                    if proj_root.join("Cargo.toml").is_file() {
                        return proj_root.to_path_buf();
                    }
                }
            }
            return parent.to_path_buf();
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn main() -> eframe::Result<()> {
    const WINDOW_TITLE: &str = "Sounddeck Offline";

    let base_dir = resolve_base_dir();
    if std::env::args().any(|a| a == "--import-soundpad") {
        let paths = model::LibraryPaths::resolve(base_dir);
        let mut data = model::load_library(&paths);
        if model::import_from_installed_soundpad(&mut data, true).is_ok() {
            let _ = model::save_library(&paths, &data, true);
        }
        return Ok(());
    }

    if !win32::acquire_single_instance_or_focus(WINDOW_TITLE) {
        return Ok(());
    }
    let icon = Arc::new(egui::IconData {
        rgba: win32::generate_studio_icon_rgba(),
        width: 32,
        height: 32,
    });

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(WINDOW_TITLE)
            .with_inner_size([1180.0, 740.0])
            .with_min_inner_size([720.0, 480.0])
            .with_icon(icon),
        ..Default::default()
    };

    eframe::run_native(
        WINDOW_TITLE,
        options,
        Box::new(move |cc| Ok(Box::new(ui::SounddeckApp::new(cc, base_dir)))),
    )
}
