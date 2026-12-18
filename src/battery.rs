//! Is the system's battery saver (power saving mode) on?
//!
//! The answer is cached for a few seconds: the Android screens and the notification ask often, and on Linux and
//! macOS the question starts a small program.
use std::sync::Mutex;
use std::time::{Duration, Instant};

static CACHE: Mutex<Option<(Instant, bool)>> = Mutex::new(None);

/// True while battery saver is on. Anything unknown counts as off, so a failed question never blocks a check.
pub fn is_saving() -> bool {
    if let Ok(mut c) = CACHE.lock() {
        if let Some((at, v)) = *c {
            if at.elapsed() < Duration::from_secs(5) {
                return v;
            }
        }
        let v = ask();
        *c = Some((Instant::now(), v));
        return v;
    }
    ask()
}

/// Windows: `SystemStatusFlag` is 1 while Battery saver is on.
#[cfg(windows)]
fn ask() -> bool {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut status = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut status) }.is_ok() && status.SystemStatusFlag == 1
}

/// Linux: the "power-saver" profile of power-profiles-daemon (GNOME, KDE and others use it for battery saver).
#[cfg(target_os = "linux")]
fn ask() -> bool {
    std::process::Command::new("powerprofilesctl")
        .arg("get")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| is_power_saver(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or(false)
}

/// macOS: Low Power Mode, as `pmset -g` reports it.
#[cfg(target_os = "macos")]
fn ask() -> bool {
    std::process::Command::new("pmset")
        .args(["-g"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| low_power_on(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or(false)
}

/// Android: PowerManager.isPowerSaveMode(), the "Battery Saver" switch in the quick settings.
#[cfg(target_os = "android")]
fn ask() -> bool {
    use jni::objects::JValue;
    crate::platform::droid::with_activity(|env, ctx| {
        let name = env.new_string("power")?;
        let manager = env
            .call_method(ctx, "getSystemService", "(Ljava/lang/String;)Ljava/lang/Object;", &[JValue::Object(&name)])?
            .l()?;
        env.call_method(&manager, "isPowerSaveMode", "()Z", &[])?.z()
    })
    .unwrap_or(false)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos", target_os = "android")))]
fn ask() -> bool {
    false
}

#[cfg(any(target_os = "linux", test))]
fn is_power_saver(output: &str) -> bool {
    output.trim() == "power-saver"
}

#[cfg(any(target_os = "macos", test))]
fn low_power_on(output: &str) -> bool {
    output.lines().any(|l| {
        let mut w = l.split_whitespace();
        w.next() == Some("lowpowermode") && w.next() == Some("1")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_power_profile() {
        assert!(is_power_saver("power-saver\n"));
        assert!(!is_power_saver("balanced\n"));
        assert!(!is_power_saver(""));
    }

    #[test]
    fn reads_low_power_mode() {
        assert!(low_power_on("System-wide power settings:\n lowpowermode         1\n sleep 1\n"));
        assert!(!low_power_on(" lowpowermode         0\n"));
        assert!(!low_power_on(" sleep 1\n"));
    }
}
