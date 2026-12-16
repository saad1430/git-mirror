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
///
/// `data_dir` is where downloads, logs, cache, state, stats and backups go: the folder the user picked, or the
/// app's own folder. `private_dir` is always inside the app's private storage and holds the saved sign-in token,
/// which must never end up in a folder that other apps can read.
pub fn init(env: &mut JNIEnv, context: &JObject, data_dir: PathBuf, private_dir: PathBuf) -> Result<(), String> {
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
    let certs = trust_certificates(&data_dir);
    std::fs::create_dir_all(&private_dir).map_err(|e| format!("could not create {}: {e}", private_dir.display()))?;
    config::set_private_dir(private_dir);
    controller::start(data_dir).map_err(|e| {
        log::error!("Git-Mirror could not start: {e:#}");
        format!("{e:#}")
    })?;
    // Shown in the Activity tab, so a certificate problem is visible without logcat
    match certs {
        Ok(msg) => {
            log::info!("{msg}");
            crate::sync::log(msg);
        }
        Err(e) => {
            log::error!("{e}");
            crate::sync::log(format!("HTTPS certificates could not be set up, so fetching will fail: {e}"));
        }
    }
    Ok(())
}

/// libgit2 uses a bundled OpenSSL, which has no idea where Android keeps its trusted certificates, and is built
/// without file access (`no-stdio`), so it can't load a certificate file either. Each certificate is parsed here
/// and handed to libgit2's trust store in memory: Mozilla's built-in set, plus the phone's own (when readable),
/// which also brings in certificates added by system updates.
fn trust_certificates(data_dir: &Path) -> Result<String, String> {
    std::fs::remove_file(data_dir.join("cacert.pem")).ok(); // left by an earlier version
    libgit2_sys::init();

    let mut built_in = 0;
    let mut last_error = None;
    for der in webpki_root_certs::TLS_SERVER_ROOT_CERTS {
        match openssl::x509::X509::from_der(der.as_ref()).map_err(|e| e.to_string()).and_then(|c| add_to_libgit2(&c)) {
            Ok(()) => built_in += 1,
            Err(e) => last_error = Some(e),
        }
    }

    // Android 14+ ships updatable certificates in the Conscrypt APEX, where listing may be refused; older
    // versions (and 14+ as a fallback) have /system
    let mut from_phone = String::from("none from the phone");
    let mut problems = Vec::new();
    for dir in ["/apex/com.android.conscrypt/cacerts", "/system/etc/security/cacerts"] {
        match add_dir(Path::new(dir)) {
            Ok(n) if n > 0 => {
                from_phone = format!("{n} from {dir}");
                break;
            }
            Ok(_) => problems.push(format!("{dir}: no certificates")),
            Err(e) => problems.push(format!("{dir}: {e}")),
        }
    }

    if built_in == 0 && from_phone.starts_with("none") {
        return Err(format!(
            "no certificate could be added ({}; {})",
            last_error.unwrap_or_else(|| "no built-in certificates".into()),
            problems.join("; ")
        ));
    }
    let mut msg = format!("HTTPS: trusting {built_in} built-in root certificates and {from_phone}.");
    if from_phone.starts_with("none") && !problems.is_empty() {
        msg.push_str(&format!(" ({})", problems.join("; ")));
    }
    Ok(msg)
}

/// Adds the certificates in one of Android's cacerts folders. Each file holds a certificate in PEM followed by
/// a human-readable dump, which the PEM reader skips.
fn add_dir(dir: &Path) -> Result<usize, String> {
    let mut count = 0;
    for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())?.flatten() {
        let Ok(bytes) = std::fs::read(entry.path()) else { continue };
        let Ok(cert) = openssl::x509::X509::from_pem(&bytes) else { continue };
        if add_to_libgit2(&cert).is_ok() {
            count += 1;
        }
    }
    Ok(count)
}

/// Puts one certificate into libgit2's trust store. The store keeps its own reference, so `cert` can be dropped.
fn add_to_libgit2(cert: &openssl::x509::X509Ref) -> Result<(), String> {
    use foreign_types::ForeignTypeRef;
    let rc = unsafe { libgit2_sys::git_libgit2_opts(libgit2_sys::GIT_OPT_ADD_SSL_X509_CERT as std::ffi::c_int, cert.as_ptr()) };
    if rc < 0 {
        return Err(git2::Error::last_error(rc).message().to_string());
    }
    Ok(())
}
