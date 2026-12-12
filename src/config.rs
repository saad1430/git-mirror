//! mirrors.json and token storage.
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Mirror {
    pub src: String,
    pub dst: String,
    #[serde(default = "yes")]
    pub enabled: bool,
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

/// mirrors.json lives next to the executable. A missing file means an empty list.
pub fn load_mirrors(dir: &Path) -> Result<Vec<Mirror>> {
    let path = dir.join("mirrors.json");
    if !path.exists() {
        return Ok(Vec::new());
    }
    let list: Vec<Mirror> = serde_json::from_str(&fs::read_to_string(&path)?)?;
    for m in &list {
        parse_src(&m.src)?;
        validate_dst(&m.dst)?;
    }
    Ok(list)
}

pub fn save_mirrors(dir: &Path, list: &[Mirror]) -> Result<()> {
    let path = dir.join("mirrors.json");
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(list)?)?;
    fs::rename(&tmp, &path)?; // the sync thread never sees a half-written file
    Ok(())
}

// ---------- token storage (Windows Credential Manager) ----------

#[cfg(windows)]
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

#[cfg(not(windows))]
mod cred {
    pub fn load() -> Option<String> {
        None
    }
    pub fn save(_: &str) -> Result<(), String> {
        Err("saving the token is only supported on Windows".into())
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
        assert!(validate_dst("xbox-series/larp-mirror").is_ok());
        assert!(validate_dst("nope").is_err());
        assert!(validate_dst("a/b c").is_err());
    }

    #[test]
    fn old_config_without_enabled_means_enabled() {
        let l: Vec<Mirror> = serde_json::from_str(r#"[{"src":"a/b","dst":"c/d"}]"#).unwrap();
        assert!(l[0].enabled);
    }
}