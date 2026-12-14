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

// ---------- token storage ----------
// Windows Credential Manager, macOS Keychain, Linux Secret Service, or a file in the Android app's
// private storage (other apps cannot read that folder).

/// Whether this system has a place to remember the token between runs.
pub const HAS_CRED_STORE: bool = cfg!(any(windows, target_os = "macos", target_os = "linux", target_os = "android"));

/// What to call that place in the interface.
pub const CRED_STORE_NAME: &str = if cfg!(windows) {
    "Windows Credential Manager"
} else if cfg!(target_os = "macos") {
    "macOS Keychain"
} else if cfg!(target_os = "android") {
    "app private storage"
} else {
    "system keyring"
};

/// Android remembers the token in this folder. Called from `android_main` before the window opens.
#[cfg(target_os = "android")]
static TOKEN_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

#[cfg(target_os = "android")]
pub fn set_token_dir(dir: std::path::PathBuf) {
    let _ = TOKEN_DIR.set(dir);
}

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

#[cfg(target_os = "android")]
mod cred {
    use super::TOKEN_DIR;

    fn path() -> Option<std::path::PathBuf> {
        TOKEN_DIR.get().map(|dir| dir.join("github-token"))
    }

    pub fn load() -> Option<String> {
        let text = std::fs::read_to_string(path()?).ok()?;
        let text = text.trim().to_string();
        (!text.is_empty()).then_some(text)
    }

    pub fn save(token: &str) -> Result<(), String> {
        let path = path().ok_or("no private storage for the token")?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, token).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn forget() -> Result<(), String> {
        let Some(path) = path() else { return Ok(()) };
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux", target_os = "android")))]
mod cred {
    pub fn load() -> Option<String> {
        None
    }
    pub fn save(_: &str) -> Result<(), String> {
        Err("saving the token is not supported on this system".into())
    }
    pub fn forget() -> Result<(), String> {
        Ok(())
    }
}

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
