//! mirrors.json and token storage.
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Mirror {
    pub src: String,
    pub dst: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Keep the downloaded release files on this PC after they were uploaded.
    #[serde(default)]
    pub keep_files: bool,
    /// Also copy issues and pull requests.
    #[serde(default)]
    pub issues: bool,
}

/// Accepts "owner/name" (GitHub) or a full URL like "https://codeberg.org/owner/name" (Forgejo/Gitea).
pub fn parse_src(src: &str) -> Result<(Option<String>, String)> {
    let s = src.trim().trim_end_matches('/').trim_end_matches(".git");
    let (host, path) = match s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")) {
        Some(rest) => match rest.split_once('/') {
            Some((h, p)) => (Some(h.to_string()), p.to_string()),
            None => bail!("no repo path in {src}"),
        },
        None => (None, s.to_string()),
    };
    if path.split('/').count() != 2 || path.split('/').any(str::is_empty) {
        bail!("source must be \"owner/name\" or a full repo URL: {src}");
    }
    if host.as_deref() == Some("github.com") {
        return Ok((None, path));
    }
    Ok((host, path))
}

pub fn validate_dst(dst: &str) -> Result<()> {
    let ok = dst.split('/').count() == 2
        && dst.split('/').all(|p| {
            !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        });
    if !ok {
        bail!("destination must look like \"owner/name\" (letters, digits, - _ .): {dst}");
    }
    Ok(())
}

// ---------- token storage (Windows Credential Manager, macOS Keychain, Linux Secret Service) ----------

/// Whether this system has a place to remember the token between runs.
pub const HAS_CRED_STORE: bool = cfg!(any(windows, target_os = "macos", target_os = "linux", target_os = "android"));

/// What to call that place in the interface.
pub const CRED_STORE_NAME: &str = if cfg!(windows) {
    "Windows Credential Manager"
} else if cfg!(target_os = "macos") {
    "macOS Keychain"
} else if cfg!(target_os = "android") {
    "this app's private storage"
} else {
    "system keyring"
};

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
mod cred {
    fn entry() -> Result<keyring::Entry, keyring::Error> {
        keyring::Entry::new("git-mirror", "github-token")
    }
    pub fn load() -> Option<String> {
        entry().ok()?.get_password().ok()
    }
    pub fn save(token: &str) -> Result<(), String> {
        entry().and_then(|e| e.set_password(token)).map_err(|e| e.to_string())
    }
    pub fn forget() -> Result<(), String> {
        match entry().and_then(|e| e.delete_credential()) {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// Systems without a system keyring (Android) keep the token in a file in the app's private folder,
/// which other apps can't read. The Android manifest turns off cloud backup of that folder.
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod cred {
    use std::path::PathBuf;
    use std::sync::OnceLock;

    static DIR: OnceLock<PathBuf> = OnceLock::new();

    pub fn set_private_dir(p: PathBuf) {
        DIR.set(p).ok();
    }
    fn file() -> Option<PathBuf> {
        DIR.get().map(|d| d.join("token"))
    }
    pub fn load() -> Option<String> {
        let t = std::fs::read_to_string(file()?).ok()?;
        let t = t.trim().to_string();
        (!t.is_empty()).then_some(t)
    }
    pub fn save(token: &str) -> Result<(), String> {
        let f = file().ok_or_else(|| "no private folder to save the token in".to_string())?;
        if let Some(dir) = f.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&f, token).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).ok();
        }
        Ok(())
    }
    pub fn forget() -> Result<(), String> {
        match file() {
            Some(f) => match std::fs::remove_file(f) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.to_string()),
            },
            None => Ok(()),
        }
    }
}

/// Tells the token store where the app's private folder is (only used where there is no system keyring).
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub use cred::set_private_dir;
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub fn set_private_dir(_: std::path::PathBuf) {}

pub use cred::{forget as forget_token, load as load_saved_token, save as save_token};

/// Order: GITHUB_TOKEN environment variable, then the saved one.
pub fn initial_token() -> String {
    std::env::var("GITHUB_TOKEN")
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .or_else(load_saved_token)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sources() {
        assert_eq!(parse_src("owner/name").unwrap(), (None, "owner/name".to_string()));
        assert_eq!(
            parse_src("https://git.gtahub.st/a/b.git/").unwrap(),
            (Some("git.gtahub.st".to_string()), "a/b".to_string())
        );
        assert_eq!(parse_src("https://github.com/a/b").unwrap(), (None, "a/b".to_string()));
        assert!(parse_src("justaname").is_err());
        assert!(parse_src("a/b/c").is_err());
    }

    #[test]
    fn validates_destination() {
        assert!(validate_dst("your-account/some-mirror").is_ok());
        assert!(validate_dst("nope").is_err());
        assert!(validate_dst("a/b c").is_err());
    }

    #[test]
    fn old_config_without_enabled_means_enabled() {
        let l: Vec<Mirror> = serde_json::from_str(r#"[{"src":"a/b","dst":"c/d"}]"#).unwrap();
        assert!(l[0].enabled);
    }
}
