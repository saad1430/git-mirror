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

/// What kind of server a source lives on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SourceKind {
    GitHub,
    /// Forgejo, Gitea, Codeberg.
    Forgejo,
    /// A Radicle repository, served by a seed node. It has code and tags but no releases.
    Radicle,
}

/// Where a mirror copies from, as worked out from what the user typed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Source {
    pub kind: SourceKind,
    /// None for GitHub; otherwise the server (for Radicle, the seed node).
    pub host: Option<String>,
    /// "owner/name", or for Radicle the repository id (`z...`, without the `rad:`).
    pub path: String,
}

/// Where Radicle repositories are shown in a browser.
pub const RADICLE_EXPLORER: &str = "https://radicle.network";

impl Source {
    /// The page to open in a browser for this repository.
    pub fn link(&self) -> String {
        match (&self.kind, &self.host) {
            (SourceKind::Radicle, Some(host)) => format!("{RADICLE_EXPLORER}/nodes/{host}/rad%3A{}", self.path),
            (_, Some(host)) => format!("https://{host}/{}", self.path),
            (_, None) => format!("https://github.com/{}", self.path),
        }
    }
}

const BASE58: &str = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

/// A Radicle repository id without its `rad:` prefix: a multibase base58 string, so it starts with `z`.
fn is_rid(s: &str) -> bool {
    (25..=45).contains(&s.len()) && s.starts_with('z') && s[1..].chars().all(|c| BASE58.contains(c))
}

fn is_host(s: &str) -> bool {
    let (name, port) = match s.split_once(':') {
        Some((n, p)) => (n, Some(p)),
        None => (s, None),
    };
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
        && port.is_none_or(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

/// Undoes %XX escapes (the explorer writes `rad:` as `rad%3A`). Anything that is not a valid escape stays as it is.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() && hex(b[i + 1]).is_some() && hex(b[i + 2]).is_some() {
            out.push((hex(b[i + 1]).unwrap() * 16 + hex(b[i + 2]).unwrap()) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The repository id in a piece of a link: `rad:z...`, `z...` or `z....git`.
fn rid_in(segment: &str) -> Option<String> {
    let s = segment.strip_suffix(".git").unwrap_or(segment);
    let s = s.strip_prefix("rad:").unwrap_or(s);
    is_rid(s).then(|| s.to_string())
}

/// Radicle links, in the forms people have at hand:
/// - the explorer page, `https://radicle.network/nodes/<seed node>/rad:<id>` (also `/seeds/`, and with more path after it)
/// - the seed node itself, `https://<seed node>/<id>.git` (or without the `.git`, or `rad:<id>`)
///
/// None means "not a Radicle link".
fn parse_radicle(s: &str) -> Result<Option<Source>> {
    if s.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("rad:")) {
        bail!(
            "a Radicle repository is fetched from a seed node, so a bare rad: id is not enough. Paste its link from radicle.network, or https://<seed node>/<id>.git: {s}"
        );
    }
    let Some(rest) = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")) else { return Ok(None) };
    let Some((url_host, path)) = rest.split_once('/') else { return Ok(None) };
    let path = path.split(['?', '#']).next().unwrap_or("");
    let segments: Vec<String> = path.split('/').filter(|p| !p.is_empty()).map(percent_decode).collect();
    let radicle = |host: &str, rid: String| Source { kind: SourceKind::Radicle, host: Some(host.to_ascii_lowercase()), path: rid };
    match segments.as_slice() {
        [first, host, id, ..] if matches!(first.as_str(), "nodes" | "seeds") && is_host(host) => Ok(rid_in(id).map(|rid| radicle(host, rid))),
        [id] if is_host(url_host) => Ok(rid_in(id).map(|rid| radicle(url_host, rid))),
        _ => Ok(None),
    }
}

/// Accepts "owner/name" (GitHub), a full URL like "https://codeberg.org/owner/name" (Forgejo/Gitea), or a link
/// to a Radicle repository (see [`parse_radicle`]).
pub fn parse_src(src: &str) -> Result<Source> {
    if let Some(radicle) = parse_radicle(src.trim())? {
        return Ok(radicle);
    }
    let s = src.trim().trim_end_matches('/').trim_end_matches(".git");
    let (host, path) = match s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")) {
        Some(rest) => match rest.split_once('/') {
            Some((h, p)) => (Some(h.to_string()), p.to_string()),
            None => bail!("no repo path in {src}"),
        },
        None => (None, s.to_string()),
    };
    if path.split('/').count() != 2 || path.split('/').any(str::is_empty) {
        bail!("source must be \"owner/name\", a full repo URL or a Radicle link: {src}");
    }
    if host.as_deref() == Some("github.com") {
        return Ok(Source { kind: SourceKind::GitHub, host: None, path });
    }
    Ok(match host {
        None => Source { kind: SourceKind::GitHub, host: None, path },
        host => Source { kind: SourceKind::Forgejo, host, path },
    })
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
    pub fn private_dir() -> Option<PathBuf> {
        DIR.get().cloned()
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
pub use cred::{private_dir, set_private_dir};
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub fn set_private_dir(_: std::path::PathBuf) {}
/// The app's own folder on Android, where the data was before the user picked another one.
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub fn private_dir() -> Option<std::path::PathBuf> {
    None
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

    fn forgejo(host: &str, path: &str) -> Source {
        Source { kind: SourceKind::Forgejo, host: Some(host.into()), path: path.into() }
    }

    fn radicle(host: &str, rid: &str) -> Source {
        Source { kind: SourceKind::Radicle, host: Some(host.into()), path: rid.into() }
    }

    #[test]
    fn parses_sources() {
        let github = |p: &str| Source { kind: SourceKind::GitHub, host: None, path: p.into() };
        assert_eq!(parse_src("owner/name").unwrap(), github("owner/name"));
        assert_eq!(parse_src("https://git.gtahub.st/a/b.git/").unwrap(), forgejo("git.gtahub.st", "a/b"));
        assert_eq!(parse_src("https://github.com/a/b").unwrap(), github("a/b"));
        assert!(parse_src("justaname").is_err());
        assert!(parse_src("a/b/c").is_err());
    }

    #[test]
    fn text_in_any_script_is_read_without_a_crash() {
        // Byte 4 falls inside a character in the first two
        for s in ["ab\u{20AC}/repo", "a\u{436}\u{443}\u{43A}/repo", "\u{20AC}", "rad"] {
            let _ = parse_src(s);
        }
        assert!(parse_src("RAD:abc").unwrap_err().to_string().contains("seed node"));
    }

    const RID: &str = "z2K8fticzSEZb5PF9YDFk2GHY3V3b";

    #[test]
    fn parses_radicle_links() {
        let want = radicle("iris.radicle.network", RID);
        // The link from the explorer, with the colon escaped as the browser copies it
        assert_eq!(parse_src(&format!("https://radicle.network/nodes/iris.radicle.network/rad%3A{RID}")).unwrap(), want);
        // The same, unescaped, with a page inside the repository, a query and a fragment
        assert_eq!(parse_src(&format!("https://radicle.network/nodes/iris.radicle.network/rad:{RID}/tree/master?x=1#top")).unwrap(), want);
        assert_eq!(parse_src(&format!(" https://app.radicle.xyz/seeds/IRIS.radicle.network/rad%3a{RID}/ ")).unwrap(), want);
        // The seed node's own clone address
        assert_eq!(parse_src(&format!("https://iris.radicle.network/{RID}.git")).unwrap(), want);
        assert_eq!(parse_src(&format!("https://iris.radicle.network/{RID}")).unwrap(), want);
        assert_eq!(parse_src(&format!("https://seed.example.org:8443/rad:{RID}")).unwrap(), radicle("seed.example.org:8443", RID));
    }

    #[test]
    fn radicle_links_open_in_the_explorer() {
        let s = parse_src(&format!("https://iris.radicle.network/{RID}.git")).unwrap();
        assert_eq!(s.link(), format!("https://radicle.network/nodes/iris.radicle.network/rad%3A{RID}"));
        assert_eq!(parse_src("a/b").unwrap().link(), "https://github.com/a/b");
        assert_eq!(parse_src("https://codeberg.org/a/b").unwrap().link(), "https://codeberg.org/a/b");
    }

    #[test]
    fn explains_what_a_bare_radicle_id_lacks() {
        let e = parse_src(&format!("rad:{RID}")).unwrap_err().to_string();
        assert!(e.contains("seed node"), "{e}");
        // Not Radicle: too short to be an id, wrong characters, or a normal two-part path
        assert!(parse_src("https://iris.radicle.network/zabc").is_err());
        assert!(parse_src("https://radicle.network/nodes/iris.radicle.network/rad%3Az0OIl00000000000000000000000").is_err());
        assert!(parse_src("https://iris.radicle.network").is_err());
    }

    #[test]
    fn percent_escapes_decode_safely() {
        assert_eq!(percent_decode("rad%3Az2K"), "rad:z2K");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("a%zzb%3"), "a%zzb%3");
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
