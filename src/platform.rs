//! Things that work differently on desktop systems and on Android.
use std::path::Path;

/// True on phones and tablets: a touch screen, no tray, no folders to open.
pub const IS_MOBILE: bool = cfg!(target_os = "android");

/// Opens a web page in the default browser.
pub fn open_url(url: &str) -> Result<(), String> {
    #[cfg(not(target_os = "android"))]
    {
        open::that(url).map_err(|e| e.to_string())
    }
    #[cfg(target_os = "android")]
    {
        webbrowser::open(url).map_err(|e| e.to_string())
    }
}

/// Opens a file or folder with the system's default program (not possible on Android).
pub fn open_path(path: &Path) -> Result<(), String> {
    #[cfg(not(target_os = "android"))]
    {
        open::that(path).map_err(|e| e.to_string())
    }
    #[cfg(target_os = "android")]
    {
        let _ = path;
        Err("Folders can't be opened from here on Android".into())
    }
}

/// Android only: shows the system "share" sheet with some text, so a backup can be saved anywhere.
pub fn share_text(title: &str, text: &str) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        use jni::objects::JValue;
        droid::with_activity(|env, activity| {
            let action = env.new_string("android.intent.action.SEND")?;
            let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", &[JValue::Object(&action)])?;
            let mime = env.new_string("text/plain")?;
            env.call_method(&intent, "setType", "(Ljava/lang/String;)Landroid/content/Intent;", &[JValue::Object(&mime)])?;
            let key = env.new_string("android.intent.extra.TEXT")?;
            let value = env.new_string(text)?;
            env.call_method(
                &intent,
                "putExtra",
                "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;",
                &[JValue::Object(&key), JValue::Object(&value)],
            )?;
            let heading = env.new_string(title)?;
            let chooser = env
                .call_static_method(
                    "android/content/Intent",
                    "createChooser",
                    "(Landroid/content/Intent;Ljava/lang/CharSequence;)Landroid/content/Intent;",
                    &[JValue::Object(&intent), JValue::Object(&heading)],
                )?
                .l()?;
            env.call_method(activity, "startActivity", "(Landroid/content/Intent;)V", &[JValue::Object(&chooser)])?;
            Ok(())
        })
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (title, text);
        Err("sharing is only available on Android".into())
    }
}

/// Small helper for calling into Java from Rust on Android.
#[cfg(target_os = "android")]
pub mod droid {
    use jni::objects::JObject;
    use jni::JNIEnv;

    /// Runs `f` with a JNI environment and the running Activity. A Java exception is cleared and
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
