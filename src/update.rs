//! Looks for a newer Git-Mirror among the GitHub releases of this project. Nothing is installed automatically:
//! the apps show what is new and link the right download for the system they run on.
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::time::Duration;

const RELEASES_API: &str = "https://api.github.com/repos/saad1430/git-mirror/releases?per_page=30";
pub const RELEASES_PAGE: &str = "https://github.com/saad1430/git-mirror/releases";

/// The version of this build. CI sets GIT_MIRROR_VERSION (for example 0.6.2-rc3); local builds say "-dev".
pub const CURRENT: &str = match option_env!("GIT_MIRROR_VERSION") {
    Some(v) => v,
    None => concat!(env!("CARGO_PKG_VERSION"), "-dev"),
};

/// The desktop window title: "Git Mirror - 0.6.2 - stable", "Git Mirror - 0.6.2 - rc3", "Git Mirror - 0.6.2 - dev".
pub fn window_title() -> String {
    title_for(CURRENT)
}

fn title_for(version: &str) -> String {
    let version = version.trim_start_matches('v');
    let (base, channel) = version.split_once('-').unwrap_or((version, "stable"));
    format!("Git Mirror - {base} - {channel}")
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub prerelease: bool,
    /// The release page on GitHub.
    pub page: String,
    /// The file for this system, when the release has one.
    pub download: Option<String>,
    pub file: Option<String>,
    pub notes: String,
    pub published: String,
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
}

/// Major, minor, patch, then the pre-release rank: rcN is N, other suffixes (such as -dev) are 0, and a stable
/// version is above every pre-release of the same number.
type Key = (u32, u32, u32, u32);

fn key(version: &str) -> Option<Key> {
    let v = version.trim().trim_start_matches('v');
    let (base, suffix) = match v.split_once('-') {
        Some((b, s)) => (b, Some(s)),
        None => (v, None),
    };
    let mut parts = base.split('.').map(|p| p.parse::<u32>().ok());
    let (ma, mi, pa) = (parts.next()??, parts.next()??, parts.next().unwrap_or(Some(0))?);
    let pre = match suffix {
        None => u32::MAX,
        Some(s) => s.strip_prefix("rc").and_then(|n| n.parse().ok()).unwrap_or(0),
    };
    Some((ma, mi, pa, pre))
}

/// How two version strings compare; None when either can't be read.
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    Some(key(a)?.cmp(&key(b)?))
}

/// The ending of the download that fits this system.
fn asset_suffix() -> &'static str {
    if cfg!(target_os = "android") {
        "-android-arm64.apk"
    } else if cfg!(windows) {
        "-windows-x64.exe"
    } else if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            "-macos-arm64.dmg"
        } else {
            "-macos-x86_64.dmg"
        }
    } else {
        // Installed from the .deb when the program lives under /usr; otherwise it came from the tarball
        let from_package = std::env::current_exe().map(|p| p.starts_with("/usr")).unwrap_or(false);
        if from_package {
            "_amd64.deb"
        } else {
            "-linux-x64.tar.gz"
        }
    }
}

fn pick(releases: Vec<ApiRelease>, current: &str, include_pre: bool, suffix: &str) -> Option<Release> {
    let now = key(current)?;
    let best = releases
        .into_iter()
        .filter(|r| !r.draft && (include_pre || !r.prerelease))
        .filter_map(|r| key(&r.tag_name).map(|k| (k, r)))
        .filter(|(k, _)| *k > now)
        .max_by_key(|(k, _)| *k)?
        .1;
    let asset = best.assets.iter().find(|a| a.name.ends_with(suffix));
    let mut notes = best.body.unwrap_or_default().replace("\r\n", "\n");
    if notes.chars().count() > 2000 {
        notes = notes.chars().take(2000).collect::<String>() + "…";
    }
    Some(Release {
        version: best.tag_name.trim_start_matches('v').to_string(),
        prerelease: best.prerelease,
        page: if best.html_url.is_empty() { RELEASES_PAGE.to_string() } else { best.html_url },
        download: asset.map(|a| a.browser_download_url.clone()),
        file: asset.map(|a| a.name.clone()),
        notes,
        published: best.published_at.unwrap_or_default().chars().take(10).collect(),
    })
}

/// Asks GitHub for the releases. Ok(None) means this is already the newest version.
pub fn check(include_pre: bool) -> Result<Option<Release>> {
    let agent = ureq::AgentBuilder::new().user_agent("git-mirror").timeout(Duration::from_secs(20)).build();
    let resp = agent.get(RELEASES_API).set("Accept", "application/vnd.github+json").call().map_err(|e| match e {
        ureq::Error::Status(403 | 429, _) => anyhow!("GitHub is limiting requests right now. Try again in an hour."),
        ureq::Error::Status(code, _) => anyhow!("GitHub answered with error {code}."),
        ureq::Error::Transport(t) => anyhow!("Could not reach GitHub: {t}"),
    })?;
    let releases: Vec<ApiRelease> = resp.into_json().map_err(|e| anyhow!("Unexpected answer from GitHub: {e}"))?;
    Ok(pick(releases, CURRENT, include_pre, asset_suffix()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel(tag: &str, pre: bool) -> ApiRelease {
        ApiRelease {
            tag_name: tag.into(),
            draft: false,
            prerelease: pre,
            html_url: format!("https://example.com/{tag}"),
            body: Some("notes".into()),
            published_at: Some("2026-12-15T08:22:56Z".into()),
            assets: vec![
                ApiAsset { name: format!("Git-Mirror-{}-windows-x64.exe", &tag[1..]), browser_download_url: format!("https://dl/{tag}.exe") },
                ApiAsset { name: format!("Git-Mirror-{}-android-arm64.apk", &tag[1..]), browser_download_url: format!("https://dl/{tag}.apk") },
            ],
        }
    }

    fn list() -> Vec<ApiRelease> {
        vec![rel("v0.6.2-rc2", true), rel("v0.6.1", false), rel("v0.6.2-rc10", true), rel("v0.6.0", false)]
    }

    /// Talks to GitHub: `cargo test live_release_check -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_release_check() {
        let any = pick_live(true);
        println!("this build: {CURRENT}\nwith pre-releases: {any:#?}\nstable only: {:#?}", pick_live(false));
        assert!(any.is_some(), "a -dev build should always find a published release");
    }

    fn pick_live(include_pre: bool) -> Option<Release> {
        let agent = ureq::AgentBuilder::new().user_agent("git-mirror").build();
        let list: Vec<ApiRelease> = agent.get(RELEASES_API).call().unwrap().into_json().unwrap();
        pick(list, "0.0.1-dev", include_pre, asset_suffix())
    }

    #[test]
    fn window_titles() {
        assert_eq!(title_for("0.6.2"), "Git Mirror - 0.6.2 - stable");
        assert_eq!(title_for("0.6.2-rc3"), "Git Mirror - 0.6.2 - rc3");
        assert_eq!(title_for("0.7.0-beta1"), "Git Mirror - 0.7.0 - beta1");
        assert_eq!(title_for("0.6.2-dev"), "Git Mirror - 0.6.2 - dev");
    }

    #[test]
    fn versions_order() {
        assert_eq!(compare("0.6.2", "0.6.2-rc9"), Some(Ordering::Greater));
        assert_eq!(compare("v0.6.2-rc10", "0.6.2-rc9"), Some(Ordering::Greater));
        assert_eq!(compare("0.6.2-rc1", "0.6.2-dev"), Some(Ordering::Greater));
        assert_eq!(compare("0.10.0", "0.9.9"), Some(Ordering::Greater));
        assert_eq!(compare("0.6.1", "0.6.1"), Some(Ordering::Equal));
        assert_eq!(compare("nonsense", "0.6.1"), None);
    }

    #[test]
    fn picks_the_newest_that_fits() {
        // Stable only: nothing newer than 0.6.1
        assert_eq!(pick(list(), "0.6.1", false, "-windows-x64.exe"), None);
        // With pre-releases: rc10 beats rc2 (numbers, not text)
        let r = pick(list(), "0.6.1", true, "-android-arm64.apk").unwrap();
        assert_eq!((r.version.as_str(), r.prerelease), ("0.6.2-rc10", true));
        assert_eq!(r.download.as_deref(), Some("https://dl/v0.6.2-rc10.apk"));
        assert_eq!(r.published, "2026-12-15");
        // An rc user with pre-releases off still gets nothing until the stable 0.6.2 exists
        assert_eq!(pick(list(), "0.6.2-rc2", false, ".exe"), None);
        let mut with_stable = list();
        with_stable.push(rel("v0.6.2", false));
        assert_eq!(pick(with_stable, "0.6.2-rc10", false, ".exe").unwrap().version, "0.6.2");
        // No file for this system: still offered, with the release page instead
        let r = pick(list(), "0.6.0", false, ".dmg").unwrap();
        assert_eq!((r.version.as_str(), r.download), ("0.6.1", None));
    }
}
