//! Android start-up. The Java app (`android/app`) calls `Native.init` once per process, which lands here
//! through the JNI exports in `android/native`. After that its screens talk to [`crate::controller`].
use crate::{config, controller, gitops};
use jni::objects::{GlobalRef, JObject};
use jni::JNIEnv;
use std::path::{Path, PathBuf};
use std::sync::{Once, OnceLock};

static APP_CONTEXT: OnceLock<GlobalRef> = OnceLock::new();
static CONTEXT_SET: Once = Once::new();

/// `context` must be the application context: it is kept for the whole life of the process.
pub fn init(env: &mut JNIEnv, context: &JObject, data_dir: PathBuf) -> Result<(), String> {
    android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("git-mirror"));

    let vm = env.get_java_vm().map_err(|e| e.to_string())?;
    let global = env.new_global_ref(context).map_err(|e| e.to_string())?;
    CONTEXT_SET.call_once(|| {
        // Lets Rust code reach Android services (such as the connectivity check) from any thread
        unsafe { ndk_context::initialize_android_context(vm.get_java_vm_pointer().cast(), global.as_obj().as_raw().cast()) };
        APP_CONTEXT.set(global).ok();
    });

    gitops::init();
    std::fs::create_dir_all(&data_dir).map_err(|e| format!("could not create {}: {e}", data_dir.display()))?;
    if let Err(e) = trust_system_certificates(&data_dir) {
        log::error!("HTTPS certificates are unavailable, fetching will fail: {e}");
    }
    config::set_private_dir(data_dir.clone());
    controller::start(data_dir).map_err(|e| {
        log::error!("Git-Mirror could not start: {e:#}");
        format!("{e:#}")
    })
}

/// libgit2 uses a bundled OpenSSL, which has no idea where Android keeps its trusted certificates. Collects
/// them into one PEM file (refreshed on every start, so system updates are picked up) and points libgit2 at it.
fn trust_system_certificates(data_dir: &Path) -> Result<(), String> {
    // Android 14+ ships updatable certificates in the Conscrypt APEX; older versions only have /system
    let dirs = ["/apex/com.android.conscrypt/cacerts", "/system/etc/security/cacerts"];
    let dir = dirs.iter().map(Path::new).find(|d| d.is_dir()).ok_or("no system certificate folder found")?;
    let mut bundle = String::new();
    let mut count = 0;
    for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?.flatten() {
        let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
        // Each file holds the certificate in PEM followed by a human-readable dump; keep only the PEM part
        if let (Some(start), Some(end)) = (text.find("-----BEGIN CERTIFICATE-----"), text.find("-----END CERTIFICATE-----")) {
            bundle.push_str(&text[start..end + "-----END CERTIFICATE-----".len()]);
            bundle.push('\n');
            count += 1;
        }
    }
    if count == 0 {
        return Err(format!("no certificates in {}", dir.display()));
    }
    let path = data_dir.join("cacert.pem");
    std::fs::write(&path, bundle).map_err(|e| format!("{}: {e}", path.display()))?;
    unsafe { git2::opts::set_ssl_cert_file(&path) }.map_err(|e| e.to_string())?;
    log::info!("Trusting {count} system certificates from {}", dir.display());
    Ok(())
}
