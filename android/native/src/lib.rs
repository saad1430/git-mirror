//! The functions Android's Java code calls (class `com.saad1430.gitmirror.Native`).
//! All the real work is in the `git-mirror` library.
#![cfg(target_os = "android")]

use jni::objects::{JClass, JObject, JString};
use jni::sys::jstring;
use jni::JNIEnv;

/// Returns an empty string when the engine started, otherwise the reason it did not.
#[no_mangle]
pub extern "system" fn Java_com_saad1430_gitmirror_Native_init<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    context: JObject<'local>,
    data_dir: JString<'local>,
    private_dir: JString<'local>,
) -> jstring {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<(), String> {
        let dir: String = env.get_string(&data_dir).map_err(|e| e.to_string())?.into();
        let private: String = env.get_string(&private_dir).map_err(|e| e.to_string())?.into();
        git_mirror::android::init(&mut env, &context, dir.into(), private.into())
    }));
    let text = match result {
        Ok(Ok(())) => String::new(),
        Ok(Err(e)) => e,
        Err(_) => "Git-Mirror crashed while starting.".to_string(),
    };
    to_java(&mut env, &text)
}

/// One request from the app: a method name and JSON arguments in, JSON out.
#[no_mangle]
pub extern "system" fn Java_com_saad1430_gitmirror_Native_call<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    method: JString<'local>,
    args: JString<'local>,
) -> jstring {
    let method: String = env.get_string(&method).map(Into::into).unwrap_or_default();
    let args: String = env.get_string(&args).map(Into::into).unwrap_or_default();
    let out = git_mirror::controller::call(&method, &args);
    to_java(&mut env, &out)
}

fn to_java(env: &mut JNIEnv, text: &str) -> jstring {
    env.new_string(text).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}
