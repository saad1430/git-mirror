//! Desktop notifications. Android shows its own (see MirrorService).

/// Shows a notification without holding up the caller. A system that has no notification service only logs it.
pub fn show(title: String, body: String) {
    std::thread::spawn(move || {
        if let Err(e) = notify_rust::Notification::new().appname("Git Mirror").summary(&title).body(&body).show() {
            crate::sync::log(format!("Could not show a notification: {e}"));
        }
    });
}
