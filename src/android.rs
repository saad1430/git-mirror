//! Starting the app on Android. The Java side (`android/app`) starts a GameActivity, which calls
//! `android_main` in the `android/native` crate, which calls `run` here.
use crate::{app, config, gitops};
use android_activity::AndroidApp;
use std::path::PathBuf;

pub fn run(android_app: AndroidApp) {
    android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("git-mirror"));
    gitops::init();

    // The app's own private folder: other apps can't read it
    let data: PathBuf = android_app
        .internal_data_path()
        .map(|p| p.join("Git-Mirror"))
        .unwrap_or_else(|| PathBuf::from("/data/local/tmp/Git-Mirror"));
    std::fs::create_dir_all(&data).ok();
    config::set_private_dir(data.clone());

    let options = eframe::NativeOptions { android_app: Some(android_app), ..Default::default() };
    let result = eframe::run_native(
        "Git-Mirror",
        options,
        Box::new(move |cc| match app::App::new(cc, data.clone(), data) {
            Ok(app) => Ok(Box::new(app)),
            Err(e) => Err(format!("{e:#}").into()),
        }),
    );
    if let Err(e) = result {
        log::error!("Git-Mirror stopped: {e}");
    }
}
