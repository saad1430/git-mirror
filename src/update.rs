//! Looks for a newer Git-Mirror among the GitHub releases of this project. Nothing is installed without the user
//! asking: the apps show what is new, and "Update" downloads the right file for the system they run on. On
//! Windows and for the Linux tarball the desktop app then replaces itself and restarts; the Android app hands the
//! APK to Android's installer (see ApkUpdater.java).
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

/// A check that failed (no connection yet, GitHub busy) is tried again after this long, not after a whole period.
const RETRY: chrono::Duration = chrono::Duration::minutes(15);

static WATCHER: std::sync::OnceLock<std::thread::Thread> = std::sync::OnceLock::new();
static NUDGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// How a look for updates went.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Looked {
    Done,
    Failed,
    /// Automatic checks are off, so switching them on takes effect right away.
    Off,
}

fn is_due(last: Option<(chrono::DateTime<chrono::Utc>, Looked)>, now: chrono::DateTime<chrono::Utc>, hours: u32, nudged: bool) -> bool {
    let Some((at, how)) = last else { return true };
    let wait = match how {
        Looked::Done => chrono::Duration::hours(i64::from(hours.max(1))),
        Looked::Failed if nudged => chrono::Duration::minutes(1),
        Looked::Failed => RETRY,
        Looked::Off => chrono::Duration::zero(),
    };
    now - at >= wait || now < at
}

/// Runs `look` shortly after start and then every `hours()` hours, for as long as the program lives. The time
/// is read from the wall clock in steps: a plain long sleep stands still while a phone or PC is asleep.
pub fn watch(hours: impl Fn() -> u32 + Send + 'static, look: impl Fn() -> Looked + Send + 'static) {
    use std::sync::atomic::Ordering::SeqCst;
    std::thread::spawn(move || {
        WATCHER.set(std::thread::current()).ok();
        std::thread::sleep(Duration::from_secs(5)); // let start-up finish first
        let mut last = None;
        loop {
            if is_due(last, chrono::Utc::now(), hours(), NUDGED.swap(false, SeqCst)) {
                last = Some((chrono::Utc::now(), look()));
            }
            std::thread::park_timeout(Duration::from_secs(15 * 60)); // cut short by nudge and settings_changed
        }
    });
}

/// A check of the mirrors has started, so the device is awake and online: a look for updates that is due, or that
/// failed before, happens now.
pub fn nudge() {
    NUDGED.store(true, std::sync::atomic::Ordering::SeqCst);
    if let Some(t) = WATCHER.get() {
        t.unpark();
    }
}

/// Automatic checks may have been switched on, or their interval changed.
pub(crate) fn settings_changed() {
    if let Some(t) = WATCHER.get() {
        t.unpark();
    }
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

// ---------------------------------------------------------------------------------------------------------------
// Installing the update (desktop)
// ---------------------------------------------------------------------------------------------------------------

/// Set on the copy that was started by an update. It waits for the old copy to finish closing before it claims
/// the "only one Git-Mirror runs" lock (see `desktop::run_desktop`).
#[cfg(not(target_os = "android"))]
pub const RESTART_ENV: &str = "GIT_MIRROR_RESTARTED_BY_UPDATE";

/// Updates are only ever taken from this project's own release downloads.
#[cfg(not(target_os = "android"))]
const DOWNLOAD_PREFIX: &str = "https://github.com/saad1430/git-mirror/releases/download/";

/// What happened after the download.
#[cfg(not(target_os = "android"))]
#[derive(Debug)]
pub enum Installed {
    /// The new version replaced this one and was started. This copy has to close now.
    Restart,
    /// A package for the system's own installer (.deb, .dmg) was downloaded and opened. This copy keeps running.
    Opened(std::path::PathBuf),
}

#[cfg(not(target_os = "android"))]
#[derive(Debug, PartialEq)]
enum Kind {
    /// A plain program file (Windows): swap it in place.
    Exe,
    /// The Linux tarball: take the program out of it and swap it in place.
    Tarball,
    /// Anything else (.deb, .dmg): open it with the system's installer.
    Package,
}

#[cfg(not(target_os = "android"))]
fn kind_of(file: &str) -> Kind {
    if file.ends_with(".exe") {
        Kind::Exe
    } else if file.ends_with(".tar.gz") {
        Kind::Tarball
    } else {
        Kind::Package
    }
}

/// A file name that can't point outside the folder it is saved in.
#[cfg(not(target_os = "android"))]
fn plain_name(name: &str) -> Result<&str> {
    if name.is_empty() || name.contains(['/', '\\', ':']) || name.starts_with('.') {
        return Err(anyhow!("The release has an unexpected file name: {name}"));
    }
    Ok(name)
}

/// Downloads the update for this system and installs it. `progress(done, total)` is called while downloading.
/// Blocks, so call it from a background thread.
#[cfg(not(target_os = "android"))]
pub fn install(release: &Release, progress: &dyn Fn(u64, Option<u64>)) -> Result<Installed> {
    let (url, file) = match (&release.download, &release.file) {
        (Some(u), Some(f)) => (u.as_str(), plain_name(f)?),
        _ => return Err(anyhow!("This release has no file for your system. Open the release page to get it.")),
    };
    if !url.starts_with(DOWNLOAD_PREFIX) {
        return Err(anyhow!("The download address is not one of this project's releases, so it was not used."));
    }
    let dir = std::env::temp_dir().join(format!("git-mirror-update-{}", release.version));
    std::fs::create_dir_all(&dir).map_err(|e| anyhow!("Could not make a folder for the download: {e}"))?;
    let archive = dir.join(file);
    download(url, &archive, progress)?;

    let kind = kind_of(file);
    match kind {
        Kind::Exe if cfg!(windows) => {
            restart(&swap_in(&archive)?)?;
            Ok(Installed::Restart)
        }
        Kind::Tarball if cfg!(target_os = "linux") => {
            let program = unpack_tarball(&archive, &dir)?;
            restart(&swap_in(&program)?)?;
            Ok(Installed::Restart)
        }
        _ => {
            // A package: leave it where the user will find it and let the system's installer take over
            let target = dirs::download_dir().unwrap_or_else(|| dir.clone()).join(file);
            if target != archive {
                std::fs::copy(&archive, &target).map_err(|e| anyhow!("Could not save {file}: {e}"))?;
            }
            crate::platform::open_path(&target).map_err(|e| anyhow!("Downloaded {} but could not open it: {e}", target.display()))?;
            Ok(Installed::Opened(target))
        }
    }
}

#[cfg(not(target_os = "android"))]
fn download(url: &str, dest: &std::path::Path, progress: &dyn Fn(u64, Option<u64>)) -> Result<()> {
    use std::io::{Read, Write};
    use std::time::Instant;

    let agent = ureq::AgentBuilder::new()
        .user_agent("git-mirror")
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(60))
        .redirects(5)
        .build();
    let resp = agent.get(url).call().map_err(|e| match e {
        ureq::Error::Status(code, _) => anyhow!("The download failed: GitHub answered with error {code}."),
        ureq::Error::Transport(t) => anyhow!("The download failed: {t}"),
    })?;
    let total: Option<u64> = resp.header("content-length").and_then(|v| v.parse().ok());
    let part = dest.with_file_name(format!("{}.part", dest.file_name().and_then(|n| n.to_str()).unwrap_or("update")));
    let result = (|| -> Result<()> {
        let mut out = std::fs::File::create(&part).map_err(|e| anyhow!("Could not write the download: {e}"))?;
        let mut reader = resp.into_reader();
        let (mut buf, mut done, mut last) = (vec![0u8; 64 * 1024], 0u64, Instant::now());
        loop {
            let n = reader.read(&mut buf).map_err(|e| anyhow!("The download was interrupted: {e}"))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(|e| anyhow!("Could not write the download: {e}"))?;
            done += n as u64;
            if last.elapsed() >= Duration::from_millis(150) {
                progress(done, total);
                last = Instant::now();
            }
        }
        out.flush().ok();
        progress(done, total);
        if let Some(t) = total {
            if t != done {
                return Err(anyhow!("The download was cut short ({done} of {t} bytes). Try again."));
            }
        }
        if done < 100_000 {
            return Err(anyhow!("The downloaded file is too small to be the program. Try again later."));
        }
        Ok(())
    })();
    if let Err(e) = result {
        std::fs::remove_file(&part).ok();
        return Err(e);
    }
    std::fs::rename(&part, dest).map_err(|e| anyhow!("Could not finish the download: {e}"))?;
    Ok(())
}

/// Takes the program out of the Linux tarball (Git-Mirror-<version>-linux-x64/git-mirror).
#[cfg(not(target_os = "android"))]
fn unpack_tarball(archive: &std::path::Path, dir: &std::path::Path) -> Result<std::path::PathBuf> {
    let out = dir.join("unpacked");
    std::fs::remove_dir_all(&out).ok();
    std::fs::create_dir_all(&out)?;
    let status = std::process::Command::new("tar")
        .arg("-xzf")
        .arg(archive)
        .arg("-C")
        .arg(&out)
        .status()
        .map_err(|e| anyhow!("Could not run tar to unpack the update: {e}"))?;
    if !status.success() {
        return Err(anyhow!("Could not unpack the update (tar failed)."));
    }
    for entry in std::fs::read_dir(&out)?.flatten() {
        let candidate = entry.path().join("git-mirror");
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(anyhow!("The update did not contain the program."))
}

/// Puts `new` in the place of the running program. Both Windows (rename the running .exe aside) and Linux
/// (rename over it) allow this while the program runs, so the update needs no installer and no extra helper.
/// Returns where the new program is. Linux can't be asked for that afterwards: it then reports the replaced file,
/// as "git-mirror (deleted)".
#[cfg(not(target_os = "android"))]
fn swap_in(new: &std::path::Path) -> Result<std::path::PathBuf> {
    let exe = std::env::current_exe().map_err(|e| anyhow!("Could not find the running program: {e}"))?;
    let denied = |e: std::io::Error| {
        anyhow!(
            "Could not replace {}: {e}. If Git-Mirror is in a protected folder, move it somewhere you can write to, or install the update by hand.",
            exe.display()
        )
    };
    #[cfg(windows)]
    {
        let old = old_copy(&exe);
        std::fs::remove_file(&old).ok();
        std::fs::rename(&exe, &old).map_err(denied)?;
        if let Err(e) = std::fs::copy(new, &exe) {
            std::fs::remove_file(&exe).ok();
            std::fs::rename(&old, &exe).ok(); // put the working version back
            return Err(denied(e));
        }
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let staged = exe.with_file_name(".git-mirror.update");
        std::fs::copy(new, &staged).map_err(denied)?;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).map_err(denied)?;
        if let Err(e) = std::fs::rename(&staged, &exe) {
            std::fs::remove_file(&staged).ok();
            return Err(denied(e));
        }
    }
    Ok(exe)
}

/// Where Windows keeps the old program while the new one takes its name.
#[cfg(windows)]
fn old_copy(exe: &std::path::Path) -> std::path::PathBuf {
    let mut name = exe.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".old");
    exe.with_file_name(name)
}

/// Starts the new program. It waits for this copy to close (see `RESTART_ENV`).
#[cfg(not(target_os = "android"))]
fn restart(exe: &std::path::Path) -> Result<()> {
    std::process::Command::new(exe)
        .env(RESTART_ENV, "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| anyhow!("The update is installed, but Git-Mirror could not start again: {e}. Start it by hand."))?;
    Ok(())
}

/// Called when the program starts: removes what an earlier update left behind.
#[cfg(not(target_os = "android"))]
pub fn clean_up_after_update() {
    #[cfg(windows)]
    if let Ok(exe) = std::env::current_exe() {
        std::fs::remove_file(old_copy(&exe)).ok();
    }
    if let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) {
        for e in entries.flatten() {
            if e.file_name().to_string_lossy().starts_with("git-mirror-update-") {
                std::fs::remove_dir_all(e.path()).ok();
            }
        }
    }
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
    fn a_failed_look_is_repeated_soon() {
        let now = chrono::Utc::now();
        let ago = |minutes, how| Some((now - chrono::Duration::minutes(minutes), how));
        assert!(is_due(None, now, 24, false));
        assert!(!is_due(ago(60, Looked::Done), now, 24, true)); // a mirror check doesn't shorten the period
        assert!(is_due(ago(24 * 60, Looked::Done), now, 24, false));
        assert!(is_due(ago(60, Looked::Done), now, 1, false)); // a shorter period counts at once
        assert!(!is_due(ago(5, Looked::Failed), now, 24, false));
        assert!(is_due(ago(5, Looked::Failed), now, 24, true));
        assert!(is_due(ago(15, Looked::Failed), now, 24, false));
        assert!(is_due(ago(0, Looked::Off), now, 24, false));
    }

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

    #[cfg(not(target_os = "android"))]
    #[test]
    fn picks_how_to_install_by_file() {
        assert_eq!(kind_of("Git-Mirror-0.9.0-windows-x64.exe"), Kind::Exe);
        assert_eq!(kind_of("Git-Mirror-0.9.0-linux-x64.tar.gz"), Kind::Tarball);
        assert_eq!(kind_of("git-mirror_0.9.0_amd64.deb"), Kind::Package);
        assert_eq!(kind_of("Git-Mirror-0.9.0-macos-arm64.dmg"), Kind::Package);
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn download_names_cannot_escape_the_folder() {
        assert!(plain_name("Git-Mirror-0.9.0-windows-x64.exe").is_ok());
        assert!(plain_name("../evil.exe").is_err());
        assert!(plain_name("..\\evil.exe").is_err());
        assert!(plain_name(".hidden").is_err());
        assert!(plain_name("").is_err());
    }
}
