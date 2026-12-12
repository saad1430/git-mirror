// In release builds on Windows this is a real GUI app: no console window opens.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod config;
#[macro_use]
mod sync;

fn main() -> eframe::Result<()> {
    let dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let options = eframe::NativeOptions {
        viewport: egui_viewport(),
        ..Default::default()
    };
    eframe::run_native(
        "git-mirror",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, dir)))),
    )
}

fn egui_viewport() -> eframe::egui::ViewportBuilder {
    eframe::egui::ViewportBuilder::default()
        .with_title("git-mirror")
        .with_inner_size([960.0, 620.0])
        .with_min_inner_size([700.0, 420.0])
}