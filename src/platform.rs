//! Things that work differently on desktop systems and on Android.

/// Opens a web page in the default browser.
#[cfg(not(target_os = "android"))]
pub fn open_url(url: &str) -> Result<(), String> {
    open::that(url).map_err(|e| e.to_string())
}

/// Opens a file or folder with the system's default program.
#[cfg(not(target_os = "android"))]
pub fn open_path(path: &std::path::Path) -> Result<(), String> {
    open::that(path).map_err(|e| e.to_string())
}

/// Small helper for calling into Java from Rust on Android.
#[cfg(target_os = "android")]
pub mod droid {
    use jni::objects::JObject;
    use jni::JNIEnv;

    /// Runs `f` with a JNI environment and the app's context. A Java exception is cleared and
    /// turned into an error instead of crashing the app.
    pub fn with_activity<R>(f: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<R>) -> Result<R, String> {
        let ctx = ndk_context::android_context();
        let vm = unsafe { jni::JavaVM::from_raw(ctx.vm().cast()) }.map_err(|e| e.to_string())?;
        let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
        let activity = unsafe { JObject::from_raw(ctx.context().cast()) };
        match f(&mut env, &activity) {
            Ok(v) => Ok(v),
            Err(e) => {
                if env.exception_check().unwrap_or(false) {
                    env.exception_clear().ok();
                }
                Err(e.to_string())
            }
        }
    }
}
