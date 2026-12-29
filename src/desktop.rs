//! Starting the program on Windows, macOS and Linux.
use crate::{app, gitops, single, tray, update};
use std::path::{Path, PathBuf};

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

/// After an update the old copy is still closing when the new one starts: wait for it instead of handing
/// over to it and quitting.
fn claim_after_update() -> bool {
    for _ in 0..70 {
        if single::claim() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    false
}

pub fn run_desktop() -> eframe::Result<()> {
    crate::stats::mark_started();
    let restarted_by_update = std::env::var_os(update::RESTART_ENV).is_some();
    std::env::remove_var(update::RESTART_ENV);
    if !(if restarted_by_update { claim_after_update() } else { single::claim() }) {
        return Ok(());
    }
    update::clean_up_after_update();
    gitops::init();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    let data = data_dir(&exe_dir);
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(update::window_title())
            .with_app_id("git-mirror")
            .with_icon(icon())
            .with_inner_size([1040.0, 680.0])
            .with_min_inner_size([900.0, 480.0]),
        // Zoom, column widths and folded sections, next to the database
        persistence_path: Some(data.join("window.ron")),
        // On Windows the window itself is put back by window.rs, which gets monitors with different scaling right
        persist_window: !cfg!(windows),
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
