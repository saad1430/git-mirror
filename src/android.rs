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
    let certs = trust_certificates(&data_dir);
    config::set_private_dir(data_dir.clone());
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

const PEM_BEGIN: &str = "-----BEGIN CERTIFICATE-----";
const PEM_END: &str = "-----END CERTIFICATE-----";

/// libgit2 uses a bundled OpenSSL, which has no idea where Android keeps its trusted certificates. Writes one
/// PEM file with the phone's certificates (when they can be read) plus Mozilla's built-in set, and points libgit2
/// at it. Rewritten on every start, so certificate updates on the phone are picked up.
fn trust_certificates(data_dir: &Path) -> Result<String, String> {
    let mut bundle = String::new();
    let mut from_phone = String::from("none from the phone");
    // Android 14+ ships updatable certificates in the Conscrypt APEX, where listing may be refused; older
    // versions (and 14+ as a fallback) have /system
    let mut problems = Vec::new();
    for dir in ["/apex/com.android.conscrypt/cacerts", "/system/etc/security/cacerts"] {
        match read_pem_dir(Path::new(dir)) {
            Ok((pem, n)) if n > 0 => {
                bundle.push_str(&pem);
                from_phone = format!("{n} from {dir}");
                break;
            }
            Ok(_) => problems.push(format!("{dir}: no certificates")),
            Err(e) => problems.push(format!("{dir}: {e}")),
        }
    }
    let built_in = webpki_root_certs::TLS_SERVER_ROOT_CERTS;
    for der in built_in {
        bundle.push_str(&to_pem(der.as_ref()));
    }

    let path = data_dir.join("cacert.pem");
    std::fs::write(&path, bundle).map_err(|e| format!("{}: {e}", path.display()))?;
    unsafe { git2::opts::set_ssl_cert_file(&path) }.map_err(|e| format!("libgit2 refused {}: {e}", path.display()))?;

    let mut msg = format!("HTTPS: trusting {} built-in root certificates and {from_phone}.", built_in.len());
    if from_phone.starts_with("none") && !problems.is_empty() {
        msg.push_str(&format!(" ({})", problems.join("; ")));
    }
    Ok(msg)
}

/// The certificates in one of Android's cacerts folders. Each file holds a certificate in PEM followed by a
/// human-readable dump; only the PEM part is kept.
fn read_pem_dir(dir: &Path) -> std::io::Result<(String, usize)> {
    let mut out = String::new();
    let mut count = 0;
    for entry in std::fs::read_dir(dir)?.flatten() {
        let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
        if let (Some(start), Some(end)) = (text.find(PEM_BEGIN), text.find(PEM_END)) {
            if start < end {
                out.push_str(&text[start..end + PEM_END.len()]);
                out.push('\n');
                count += 1;
            }
        }
    }
    Ok((out, count))
}

fn to_pem(der: &[u8]) -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(der);
    let mut out = String::with_capacity(b64.len() + b64.len() / 64 + 64);
    out.push_str(PEM_BEGIN);
    out.push('\n');
    for line in b64.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(line).unwrap_or_default());
        out.push('\n');
    }
    out.push_str(PEM_END);
    out.push('\n');
    out
}
