//! Android start-up. The Java app (`android/app`) calls `Native.init` once per process, which lands here
//! through the JNI exports in `android/native`. After that its screens talk to [`crate::controller`].
use crate::{config, controller, gitops};
use jni::objects::{GlobalRef, JObject};
use jni::JNIEnv;
use std::path::PathBuf;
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
    config::set_private_dir(data_dir.clone());
    controller::start(data_dir).map_err(|e| {
        log::error!("Git-Mirror could not start: {e:#}");
        format!("{e:#}")
    })
}
