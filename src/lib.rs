//! Shared app code. Desktop launches it from `main.rs`; Android loads `android_main`.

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

// Pulls in a vendored OpenSSL so libgit2's HTTPS support does not depend on the distro.
#[cfg(target_os = "linux")]
use openssl as _;

/// Where the database, git cache and log live: the system app-data folder by default.
/// A database sitting next to the program means "portable mode" and wins.
pub fn data_dir(exe_dir: &Path) -> PathBuf {
    if exe_dir.join("git-mirror.db").exists() {
        return exe_dir.to_path_buf();
    }
    dirs::data_local_dir()
        .map(|d| d.join("Git-Mirror"))
        .unwrap_or_else(|| exe_dir.to_path_buf())
}

/// The window icon, pre-rendered as raw RGBA (128 x 128) so no image decoder is needed.
fn icon() -> eframe::egui::IconData {
    eframe::egui::IconData {
        rgba: include_bytes!("../assets/icon_128.rgba").to_vec(),
        width: 128,
        height: 128,
    }
}

fn native_options() -> eframe::NativeOptions {
    let min = if cfg!(target_os = "android") {
        [360.0, 480.0]
    } else {
        [900.0, 480.0]
    };
    eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Git-Mirror by Saad1430")
            .with_app_id("git-mirror")
            .with_icon(icon())
            .with_inner_size([1040.0, 680.0])
            .with_min_inner_size(min),
        ..Default::default()
    }
}

fn launch(exe_dir: PathBuf, data: PathBuf, options: eframe::NativeOptions) -> eframe::Result<()> {
    gitops::init();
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

/// Desktop entry point. Android loads `android_main` from the shared library instead.
#[cfg(not(target_os = "android"))]
pub fn desktop_main() -> eframe::Result<()> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    let data = data_dir(&exe_dir);
    launch(exe_dir, data, native_options())
}

/// The files directory the background service already started in, when it ran first.
#[cfg(target_os = "android")]
static SERVICE_DATA: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Android's native activity calls this. The phone loads the symbol by name from the shared library.
#[cfg(target_os = "android")]
#[no_mangle]
pub fn android_main(app: winit::platform::android::activity::AndroidApp) {
    let data = SERVICE_DATA.get().cloned().unwrap_or_else(|| {
        app.internal_data_path()
            .or_else(|| app.external_data_path())
            .unwrap_or_else(|| PathBuf::from("."))
    });
    let _ = std::fs::create_dir_all(&data);
    config::set_token_dir(data.clone());
    let mut options = native_options();
    options.android_app = Some(app);
    let _ = launch(data.clone(), data, options);
}

/// Starts the checker with no window. The Java service calls this so checks survive leaving the app.
#[cfg(target_os = "android")]
fn start_headless(data: &str) {
    let data = PathBuf::from(data);
    let _ = SERVICE_DATA.set(data.clone());
    let _ = std::fs::create_dir_all(&data);
    config::set_token_dir(data.clone());
    gitops::init();
    let Ok(store) = store::Store::open(data.join("git-mirror.db")) else { return };
    if store.load_settings().log_to_file {
        sync::set_log_file(Some(data.join("logs").join("git-mirror.log")));
    }
    let token = sync::shared_token(config::initial_token());
    let _ = sync::ensure_worker(data, store, token);
}

/// Java name: `com.saad1430.gitmirror.SyncService.nativeStart`. Called with the app's files directory.
#[cfg(target_os = "android")]
#[no_mangle]
#[allow(non_snake_case)]
pub unsafe extern "system" fn Java_com_saad1430_gitmirror_SyncService_nativeStart(
    env: *mut jni_sys::JNIEnv,
    _this: jni_sys::jobject,
    data_dir: jni_sys::jstring,
) {
    let dir = jni_string(env, data_dir);
    let Some(dir) = dir else { return };
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| start_headless(&dir)));
}

#[cfg(target_os = "android")]
unsafe fn jni_string(env: *mut jni_sys::JNIEnv, value: jni_sys::jstring) -> Option<String> {
    if env.is_null() || value.is_null() {
        return None;
    }
    // jni-sys 0.4 groups JNI functions by the version that added them.
    // These two have been in the table since JNI 1.1.
    let api = &(**env).v1_1;
    let chars = (api.GetStringUTFChars)(env, value, std::ptr::null_mut());
    if chars.is_null() {
        return None; // a pending Java exception is already set
    }
    let text = std::ffi::CStr::from_ptr(chars).to_string_lossy().into_owned();
    (api.ReleaseStringUTFChars)(env, value, chars);
    Some(text)
}
