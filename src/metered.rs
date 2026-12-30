//! Is the current internet connection metered (a limited data plan, a phone hotspot, ...)?

/// Starts one background watcher for the whole run that reports changes to the sync engine.
pub fn watch() {
    static WATCHER: std::sync::Once = std::sync::Once::new();
    WATCHER.call_once(|| {
        std::thread::spawn(|| {
            let (mut last, mut heard) = (None, 0);
            loop {
                let m = is_metered();
                if last != Some(m) {
                    crate::sync::emit(crate::sync::Event::Metered(m));
                    last = Some(m);
                }
                // This is only for showing it: a check asks for itself. So rarely while nobody looks, to save battery.
                let secs = if crate::live::watched() { 20 } else { 600 };
                crate::live::BELL.wait(&mut heard, std::time::Duration::from_secs(secs));
            }
        });
    });
}

/// True when Windows says the connection has a data cost. Anything unknown counts as not metered.
#[cfg(windows)]
pub fn is_metered() -> bool {
    use windows::Networking::Connectivity::{NetworkCostType, NetworkInformation};
    let check = || -> windows::core::Result<bool> {
        let cost = NetworkInformation::GetInternetConnectionProfile()?.GetConnectionCost()?;
        let kind = cost.NetworkCostType()?;
        Ok(matches!(kind, NetworkCostType::Fixed | NetworkCostType::Variable) || cost.OverDataLimit().unwrap_or(false))
    };
    check().unwrap_or(false)
}

/// Linux: asks NetworkManager whether the connection used for the default route is metered.
#[cfg(target_os = "linux")]
pub fn is_metered() -> bool {
    use std::process::Command;
    let run = |prog: &str, args: &[&str]| -> Option<String> {
        let out = Command::new(prog).args(args).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).to_string())
    };
    let Some(route) = run("ip", &["route", "show", "default"]) else { return false };
    let Some(dev) = default_device(&route) else { return false };
    run("nmcli", &["-g", "GENERAL.METERED", "device", "show", &dev]).map(|s| nm_says_metered(&s)).unwrap_or(false)
}

/// "default via 192.168.1.1 dev wlan0 proto dhcp" -> "wlan0"
#[cfg(any(target_os = "linux", test))]
fn default_device(route_output: &str) -> Option<String> {
    let mut words = route_output.lines().next()?.split_whitespace();
    while let Some(w) = words.next() {
        if w == "dev" {
            return words.next().map(str::to_string);
        }
    }
    None
}

/// NetworkManager says "yes", "no", "unknown", and "(guessed)" variants of each.
#[cfg(any(target_os = "linux", test))]
fn nm_says_metered(output: &str) -> bool {
    output.trim().to_lowercase().starts_with("yes")
}

/// Android: asks the system's ConnectivityManager. This is the case that matters most on a phone
/// (mobile data), so a failed question counts as "not metered" rather than blocking checks.
#[cfg(target_os = "android")]
pub fn is_metered() -> bool {
    use jni::objects::JValue;
    crate::platform::droid::with_activity(|env, activity| {
        let name = env.new_string("connectivity")?;
        let manager = env
            .call_method(activity, "getSystemService", "(Ljava/lang/String;)Ljava/lang/Object;", &[JValue::Object(&name)])?
            .l()?;
        env.call_method(&manager, "isActiveNetworkMetered", "()Z", &[])?.z()
    })
    .unwrap_or(false)
}

/// macOS and other systems have no simple way to ask, so the connection counts as not metered.
#[cfg(not(any(windows, target_os = "linux", target_os = "android")))]
pub fn is_metered() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_default_network_device() {
        assert_eq!(default_device("default via 192.168.1.1 dev wlan0 proto dhcp metric 600\n"), Some("wlan0".into()));
        assert_eq!(default_device(""), None);
        assert_eq!(default_device("default via 10.0.0.1"), None);
    }

    #[test]
    fn reads_networkmanager_answers() {
        assert!(nm_says_metered("yes\n"));
        assert!(nm_says_metered("yes (guessed)"));
        assert!(!nm_says_metered("no"));
        assert!(!nm_says_metered("no (guessed)"));
        assert!(!nm_says_metered("unknown"));
        assert!(!nm_says_metered(""));
    }
}
