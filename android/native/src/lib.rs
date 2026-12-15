//! Android entry point. All the real work is in the `git-mirror` library.

#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: android_activity::AndroidApp) {
    git_mirror::android::run(app);
}
