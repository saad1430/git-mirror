// In release builds on Windows this is a real GUI app: no console window opens.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod config;
mod metered;
mod stats;
mod store;
mod tray;
#[macro_use]
mod sync;
mod gitops;
mod issues;

use std::path::{Path, PathBuf};

// Only here to switch on OpenSSL's "vendored" build for libgit2 on Linux
#[cfg(target_os = "linux")]
use openssl as _;

/// Where the database, git cache and log live: %LOCALAPPDATA%\Git-Mirror by default. A database
/// sitting next to the program means "portable mode" and wins.
fn data_dir(exe_dir: &Path) -> PathBuf {
    if exe_dir.join("git-mirror.db").exists() {
        return exe_dir.to_path_buf();
    }
    dirs::data_local_dir().map(|d| d.join("Git-Mirror")).unwrap_or_else(|| exe_dir.to_path_buf())
}

/// The window icon, pre-rendered as raw RGBA (128 x 128) so no image decoder is needed.
fn icon() -> eframe::egui::IconData {
    eframe::egui::IconData { rgba: include_bytes!("../assets/icon_128.rgba").to_vec(), width: 128, height: 128 }
}

fn main() -> eframe::Result<()> {
    gitops::init();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    let data = data_dir(&exe_dir);
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Git-Mirror by Saad1430")
            .with_app_id("git-mirror")
            .with_icon(icon())
            .with_inner_size([1040.0, 680.0])
            .with_min_inner_size([900.0, 480.0]),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Git-Mirror by Saad1430",
        options,
        Box::new(move |cc| match app::App::new(cc, exe_dir, data) {
            Ok(app) => Ok(Box::new(app)),
            Err(e) => Err(format!("{e:#}").into()),
        }),
    );
    tray::shutdown(); // takes the tray icon away so it doesn't linger
    result
}
