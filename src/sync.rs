//! The sync engine. Runs on a background thread and talks to the window through events.
use crate::config::{parse_src, Mirror, SourceKind};
use crate::stats;
use crate::store::{Run, Scope, Signature, Store};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

pub(crate) const API: &str = "https://api.github.com";

// ---------- talking to the window ----------

pub enum Event {
    Log(String),
    Busy(bool),
    Progress { label: String, frac: Option<f32> },
    ProgressClear,
    Status { dst: String, text: String },
    NextCheck(Option<chrono::DateTime<chrono::Local>>),
    /// The mirror (by destination) being worked on right now.
    Current(Option<String>),
    /// Mirrors that failed in the round that just ended: (title, details) for a notification.
    Failed(String, String),
    /// A check finished and its numbers were saved.
    RunFinished,
    /// The connection became metered (true) or not.
    Metered(bool),
    /// Another device changed the mirror list.
    MirrorsChanged,
    /// Another device shared its GitHub sign-in.
    TokenReceived(String),
}

pub enum Cmd {
    CheckNow,
    /// Check just this mirror (by destination), even while another check is running.
    CheckOne(String),
    /// A check of some parts only (source, releases, or what a metered connection allows): every mirror, or one.
    CheckParts(Option<String>, Scope),
    /// Check this mirror and, when its destination holds different code, replace everything there. Only after the user
    /// confirmed it, and only on this device.
    Replace(String),
    /// Look at the clock and the settings again.
    Wake,
}

/// Sends commands to the worker. Sending also raises a flag, so an issue copy that is in progress notices that
/// a request is waiting and steps aside (issues and pull requests never hold up anything else).
#[derive(Clone)]
pub struct CmdSender(Sender<Cmd>);

impl CmdSender {
    pub fn send(&self, cmd: Cmd) -> std::result::Result<(), std::sync::mpsc::SendError<Cmd>> {
        CMD_PENDING.store(true, Ordering::SeqCst);
        // Asked for while another mirror is being checked: it shows as queued right away
        if let Cmd::CheckOne(d) | Cmd::Replace(d) | Cmd::CheckParts(Some(d), _) = &cmd {
            if is_busy() && current_mirror().as_ref() != Some(d) {
                if let Ok(mut q) = QUEUED.lock() {
                    if !q.contains(d) {
                        q.push(d.clone());
                    }
                }
            }
        }
        self.0.send(cmd)
    }
}

/// The window currently showing events. It can be replaced: on Android the window may be closed
/// and opened again while the engine keeps running.
type UiLink = (Sender<Event>, Box<dyn Fn() + Send + Sync>);
static UI: Mutex<Option<UiLink>> = Mutex::new(None);
static CANCEL: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
static METERED: AtomicBool = AtomicBool::new(false);
/// A command was sent to the worker and may still be waiting in its queue.
static CMD_PENDING: AtomicBool = AtomicBool::new(false);
/// When the next scheduled check is due. Issue and pull request copying stops (cleanly) when it arrives.
static ISSUES_DEADLINE: Mutex<Option<Instant>> = Mutex::new(None);
/// The last connection state the watcher saw (a new window starts from this).
pub fn is_metered_now() -> bool {
    METERED.load(Ordering::SeqCst)
}

pub fn is_busy() -> bool {
    BUSY.load(Ordering::SeqCst)
}
/// The running check covers every mirror and every part.
static FULL_ROUND: AtomicBool = AtomicBool::new(false);

pub(crate) fn is_full_round() -> bool {
    FULL_ROUND.load(Ordering::SeqCst)
}

/// The mirrors whose destination may be replaced in the check that is about to run. The worker fills and empties it.
static REPLACE: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn may_replace(dst: &str) {
    if let Ok(mut r) = REPLACE.lock() {
        r.push(dst.to_string());
    }
}

/// Takes the permission back, whether or not it was used. True when there was one.
fn take_replace(dst: &str) -> bool {
    REPLACE.lock().is_ok_and(|mut r| {
        let before = r.len();
        r.retain(|d| d != dst);
        r.len() != before
    })
}

static LOG_FILE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// The last status line of each mirror and the one being checked, for a connected device to read.
static STATUSES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
static CURRENT: Mutex<Option<String>> = Mutex::new(None);

pub fn statuses() -> std::collections::HashMap<String, String> {
    STATUSES.lock().map(|s| s.iter().cloned().collect()).unwrap_or_default()
}

/// The mirrors whose turn in the running check is still to come.
static QUEUED: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn queued() -> Vec<String> {
    QUEUED.lock().map(|q| q.clone()).unwrap_or_default()
}

fn set_queued(list: Vec<String>) {
    if let Ok(mut q) = QUEUED.lock() {
        *q = list;
    }
}

/// The status line to show for a mirror. `known` is the last one it reported.
pub fn shown_status(dst: &str, enabled: bool, known: Option<&str>) -> String {
    let here = QUEUED.lock().map(|q| q.iter().any(|d| d == dst)).unwrap_or(false);
    let queued = here || crate::live::queued_elsewhere(dst);
    status_line(queued, enabled, known)
}

fn status_line(queued: bool, enabled: bool, known: Option<&str>) -> String {
    match known {
        Some(k) if queued && k != "Off" => format!("Queued · {k}"),
        _ if queued => "Queued".into(),
        Some(k) => k.into(),
        None if enabled => "Waiting for the next check".into(),
        None => "Off".into(),
    }
}

pub fn current_mirror() -> Option<String> {
    CURRENT.lock().ok().and_then(|c| c.clone())
}

pub fn emit(e: Event) {
    match &e {
        Event::Status { dst, text } => {
            if let Ok(mut all) = STATUSES.lock() {
                all.retain(|(d, _)| d != dst);
                all.push((dst.clone(), text.clone()));
            }
        }
        Event::Current(c) => {
            if let Ok(mut now) = CURRENT.lock() {
                now.clone_from(c);
            }
        }
        Event::Busy(b) => {
            BUSY.store(*b, Ordering::SeqCst);
            if *b {
                crate::update::nudge();
            }
        }
        Event::Metered(m) => METERED.store(*m, Ordering::SeqCst),
        _ => {}
    }
    crate::live::record(&e);
    to_window(e);
}

/// Shows something that happened on a connected device: it does not count as this device's own doing.
pub(crate) fn show(e: Event) {
    if let Event::Log(s) = &e {
        log_to_file(s);
    }
    to_window(e);
}

fn to_window(e: Event) {
    if let Ok(guard) = UI.lock() {
        if let Some((tx, wake)) = guard.as_ref() {
            tx.send(e).ok();
            wake(); // asks the window to redraw
        }
    }
}

pub fn log(s: String) {
    log_to_file(&s);
    emit(Event::Log(s));
}

fn log_to_file(s: &str) {
    if let Some(path) = LOG_FILE.lock().ok().and_then(|g| g.clone()) {
        append_log(&path, s);
    }
}

/// Some(path) turns logging to a file on, None turns it off.
pub fn set_log_file(path: Option<PathBuf>) {
    if let Ok(mut g) = LOG_FILE.lock() {
        *g = path;
    }
}

fn append_log(path: &Path, text: &str) {
    if fs::metadata(path).map(|m| m.len() > 5 * 1024 * 1024).unwrap_or(false) {
        fs::rename(path, path.with_extension("old.log")).ok(); // keeps one previous file at most
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).ok(); // the logs folder is created on first use
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        for line in text.split('\n').filter(|l| !l.trim().is_empty()) {
            writeln!(f, "[{stamp}] {line}").ok();
        }
    }
}

macro_rules! logln {
    ($($a:tt)*) => { $crate::sync::log(format!($($a)*)) };
}

/// Reads a JSON response and counts its size as downloaded data.
pub(crate) trait Counted {
    fn json_counted<T: serde::de::DeserializeOwned>(self) -> Result<T>;
}

impl Counted for ureq::Response {
    fn json_counted<T: serde::de::DeserializeOwned>(self) -> Result<T> {
        let mut buf = Vec::new();
        self.into_reader().read_to_end(&mut buf)?;
        stats::add_down(buf.len() as u64 + 400); // 400 is a rough allowance for the headers
        Ok(serde_json::from_slice(&buf)?)
    }
}

fn set_issues_deadline(t: Option<Instant>) {
    if let Ok(mut g) = ISSUES_DEADLINE.lock() {
        *g = t;
    }
}

/// True when issue copying should step aside: the next scheduled check is due, or a request (such as
/// "check this one") is waiting. What was copied is saved, and the rest continues after the other work.
pub(crate) fn should_yield() -> bool {
    CMD_PENDING.load(Ordering::SeqCst) || deadline_passed()
}

/// Asks the running sync to stop after the file it is working on.
pub fn request_stop() {
    CANCEL.store(true, Ordering::SeqCst);
}

pub(crate) fn cancelled() -> bool {
    CANCEL.load(Ordering::SeqCst)
}

// ---------- data ----------

#[derive(Deserialize, Clone)]
pub(crate) struct Asset {
    name: String,
    size: u64,
    #[serde(default)]
    url: String, // GitHub API link for the asset
    #[serde(default)]
    browser_download_url: String, // the link Forgejo/Gitea gives
    #[serde(default)]
    state: String,
    #[serde(default)]
    content_type: Option<String>,
    /// GitHub's content hash ("sha256:..."), when the API gives one.
    #[serde(default)]
    digest: Option<String>,
    /// When this asset object was created. A replaced asset is a new object, so this changes with it.
    #[serde(default)]
    created_at: Option<String>,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    created_at: String,
    #[serde(default)]
    id: u64,
    #[serde(default)]
    upload_url: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

/// What identifies one version of an asset: its size, plus its hash or creation time when the source gives one,
/// so a file replaced upstream by another of the same name and size is noticed. With neither available this is
/// just the size, which is what older versions stored.
fn fingerprint(a: &Asset) -> u64 {
    let stamp = a
        .digest
        .as_deref()
        .filter(|d| !d.is_empty())
        .or(a.created_at.as_deref().filter(|c| !c.is_empty()));
    let Some(stamp) = stamp else { return a.size };
    // FNV-1a: stable across Rust versions, unlike DefaultHasher, because the value is stored in the database
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in a.size.to_le_bytes().iter().chain(std::iter::once(&0u8)).chain(stamp.as_bytes()) {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn signature(rel: &Release) -> Signature {
    rel.assets.iter().map(|a| (a.name.clone(), fingerprint(a))).collect()
}

/// True when an asset that was mirrored earlier has since been replaced upstream. Entries stored by older versions
/// hold only the size: when that still matches, the asset counts as unchanged and is simply re-recorded.
fn replaced_upstream(prev: Option<&Signature>, a: &Asset) -> bool {
    match prev.and_then(|p| p.get(&a.name)) {
        Some(&old) => old != fingerprint(a) && old != a.size,
        None => false,
    }
}

struct State {
    done: BTreeMap<String, Signature>,
}

pub(crate) struct Ctx {
    pub(crate) client: ureq::Agent,
    pub(crate) token: String,
    pub(crate) dir: PathBuf, // folder next to the executable: cache, state, temp files
    pub(crate) src: String,  // source repo path, e.g. "owner/name"
    pub(crate) src_host: Option<String>, // None = GitHub, Some("codeberg.org") = a Forgejo/Gitea server, or a Radicle seed node
    pub(crate) kind: SourceKind,
    pub(crate) dst: String,  // destination repo, must already exist (empty is best)
    pub(crate) store: Store,
    pub(crate) keep_files: bool,
    pub(crate) downloads_root: PathBuf,
}

impl Ctx {
    fn cache(&self) -> PathBuf {
        self.dir.join("cache").join(crate::cache::folder_name(self.src_host.as_deref(), &self.src))
    }
    /// GET against the source. Forgejo sources never receive the GitHub token.
    fn src_get(&self, url: &str) -> ureq::Request {
        match self.src_host {
            Some(_) => self.client.get(url).set("Accept", "application/json"),
            None => self.req("GET", url),
        }
    }
    fn src_api(&self) -> String {
        match (&self.src_host, self.kind) {
            // A seed node's HTTP API names repositories by their full id
            (Some(h), SourceKind::Radicle) => format!("https://{h}/api/v1/repos/rad:{}", self.src),
            (Some(h), _) => format!("https://{h}/api/v1/repos/{}", self.src),
            (None, _) => format!("{API}/repos/{}", self.src),
        }
    }
    fn workdir(&self) -> PathBuf {
        self.dir.join("tmp")
    }
    pub(crate) fn req(&self, method: &str, url: &str) -> ureq::Request {
        self.client
            .request(method, url)
            .set("Authorization", &format!("Bearer {}", self.token))
            .set("Accept", "application/vnd.github+json")
    }
}

/// Makes a release tag or asset name safe to use as a file or folder name, on every system (kept files may be
/// copied between them): no path separators or characters Windows forbids, no trailing dots or spaces, and no
/// reserved Windows device names such as `CON` or `NUL.txt`.
fn safe_name(s: &str) -> String {
    let cleaned: String = s.chars().map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let cleaned = cleaned.trim_start_matches(|c: char| c == '.' || c.is_whitespace());
    let cleaned = cleaned.trim_end_matches(|c: char| c == '.' || c.is_whitespace()).to_string();
    if cleaned.is_empty() {
        return "_".into();
    }
    let stem = cleaned.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && matches!(stem.as_bytes()[3], b'1'..=b'9'));
    if reserved { format!("_{cleaned}") } else { cleaned }
}

fn fmt_size(n: u64) -> String {
    let mut v = n as f64;
    for unit in ["B", "KB", "MB"] {
        if v < 1024.0 {
            return if unit == "B" { format!("{n} B") } else { format!("{v:.1} {unit}") };
        }
        v /= 1024.0;
    }
    format!("{v:.1} GB")
}

// ---------- retry ----------

/// Retries network-level failures (not HTTP error statuses) up to 5 times.
pub(crate) fn with_retry<T>(mut f: impl FnMut() -> Result<T>) -> Result<T> {
    const TRIES: u64 = 5;
    for i in 1..=TRIES {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) => {
                let retryable = match e.downcast_ref::<ureq::Error>() {
                    Some(ureq::Error::Transport(_)) => true,
                    Some(_) => false, // HTTP error status: retrying won't help
                    None => e.downcast_ref::<io::Error>().is_some(),
                };
                if !retryable || i == TRIES || cancelled() {
                    return Err(e);
                }
                let wait = 5 * i;
                logln!("  network error ({e}), retrying in {wait}s...");
                thread::sleep(Duration::from_secs(wait));
            }
        }
    }
    unreachable!()
}

// ---------- git ----------

#[derive(Deserialize)]
struct RepoInfo {
    default_branch: String,
}

/// The default branch a Radicle seed node reports. Its HTTP API has changed shape between versions (the name sits at
/// the top, or under the repository's "payloads"), so this looks for `defaultBranch` wherever it is.
fn radicle_default_branch(doc: &serde_json::Value) -> Option<String> {
    fn find(v: &serde_json::Value, depth: u8) -> Option<String> {
        if depth > 6 {
            return None;
        }
        match v {
            serde_json::Value::Object(map) => {
                if let Some(b) = map.get("defaultBranch").and_then(|b| b.as_str()).filter(|b| !b.is_empty()) {
                    return Some(b.to_string());
                }
                map.values().find_map(|c| find(c, depth + 1))
            }
            serde_json::Value::Array(items) => items.iter().find_map(|c| find(c, depth + 1)),
            _ => None,
        }
    }
    find(doc, 0)
}

/// When the seed node can't say, the branch the fetched repository most likely uses: `main`, `master`, or its only branch.
fn guess_default_branch(cache: &Path) -> Option<String> {
    let names = crate::gitops::branch_names(cache).ok()?;
    ["main", "master"]
        .iter()
        .find(|b| names.iter().any(|n| n == *b))
        .map(|b| b.to_string())
        .or_else(|| (names.len() == 1).then(|| names[0].clone()))
}

/// A branch as a bare name: "refs/heads/main" and "heads/main" both become "main". Radicle seed nodes and git
/// servers do not all write it the same way.
fn short_branch(name: &str) -> String {
    let n = name.trim();
    let n = n.strip_prefix("refs/").unwrap_or(n);
    n.strip_prefix("heads/").unwrap_or(n).to_string()
}

/// `from_remote` is the branch the server's own HEAD points at, when the fetch could tell.
fn default_branch(ctx: &Ctx, from_remote: Option<String>) -> Result<String> {
    if ctx.kind == SourceKind::Radicle {
        let from_api = match with_retry(|| Ok(ctx.src_get(&ctx.src_api()).timeout(Duration::from_secs(60)).call()?.json_counted()?)) {
            Ok::<serde_json::Value, anyhow::Error>(doc) => radicle_default_branch(&doc),
            Err(e) => {
                logln!("  could not ask the seed node for the default branch ({e:#})");
                None
            }
        };
        // Whoever says it first, as long as the fetched copy really has that branch
        let have = crate::gitops::branch_names(&ctx.cache()).unwrap_or_default();
        let candidates = [from_api, from_remote, guess_default_branch(&ctx.cache())];
        for c in candidates.into_iter().flatten().map(|b| short_branch(&b)) {
            if have.iter().any(|n| *n == c) {
                return Ok(c);
            }
            logln!("  the seed node names \"{c}\" as the default branch, but the copy has no such branch");
        }
        bail!("could not tell which branch of the Radicle repository is the default one (branches found: {})", if have.is_empty() { "none".to_string() } else { have.join(", ") });
    }
    let info: RepoInfo = with_retry(|| {
        Ok(ctx.src_get(&ctx.src_api()).timeout(Duration::from_secs(60)).call()?.json_counted()?)
    })?;
    Ok(info.default_branch)
}

/// Fails early with a clear message if the destination repo isn't there.
fn check_destination(ctx: &Ctx) -> Result<()> {
    match ctx.req("GET", &format!("{API}/repos/{}", ctx.dst)).timeout(Duration::from_secs(60)).call() {
        Ok(_) => Ok(()),
        Err(ureq::Error::Status(404, _)) => {
            bail!("destination repo {} doesn't exist (or the token can't see it). Create it empty on GitHub first.", ctx.dst)
        }
        Err(e) => Err(e.into()),
    }
}

/// Stops before a first download when the source's file list already shows a file that GitHub refuses. A GitHub source
/// can't have one, and a Radicle seed node doesn't tell sizes. When the list can't be read the check goes on: the
/// whole history is looked through before the upload anyway.
fn check_file_sizes(ctx: &Ctx) -> Result<()> {
    emit(Event::Progress { label: format!("Checking the file sizes of {}...", ctx.src), frac: None });
    let get = |url: &str| -> Result<serde_json::Value> { ctx.src_get(url).timeout(Duration::from_secs(60)).call()?.json_counted() };
    let found = default_branch(ctx, None).and_then(|branch| crate::bigfiles::in_source(&ctx.src_api(), &branch, get));
    emit(Event::ProgressClear);
    match found {
        Ok(Some(big)) => Err(big.into()),
        Ok(None) => Ok(()),
        Err(e) if cancelled() => Err(e),
        Err(e) => {
            logln!("  could not check the file sizes before downloading ({e:#}); they are checked before the upload");
            Ok(())
        }
    }
}

/// `with_branch` false sends only the tags (a releases-only check). `replace`: different code at the destination makes
/// room for this. Returns true when the destination was emptied, so that nothing copied earlier is there any more.
fn mirror_git(ctx: &Ctx, with_branch: bool, replace: bool) -> Result<bool> {
    let src = &ctx.src;
    let src_url = match &ctx.src_host {
        Some(h) => format!("https://{h}/{src}.git"),
        None => format!("https://github.com/{src}.git"),
    };
    let _cache_guard = crate::cache::use_copies();
    let cache = ctx.cache();
    let first = crate::gitops::is_first_download(&cache);
    if first && ctx.kind == SourceKind::Forgejo {
        check_file_sizes(ctx)?;
    }
    logln!("{}", if first { "Downloading the whole source repo (the first time takes longest)..." } else { "Checking the source repo for updates..." });
    // The token only ever goes to GitHub, never to another server
    let src_token = ctx.src_host.is_none().then(|| ctx.token.clone());
    let remote_head = crate::gitops::fetch_source(&cache, &src_url, src_token)?;

    let branch = default_branch(ctx, remote_head)?;
    logln!("Sending to {} ...", ctx.dst);
    let dst_url = format!("https://github.com/{}.git", ctx.dst);
    if !with_branch {
        crate::gitops::push_tags(&cache, &dst_url, &ctx.token, &branch)?;
        return Ok(false);
    }
    match crate::gitops::push_destination(&cache, &dst_url, &ctx.token, &branch) {
        Err(e) if replace && e.is::<crate::gitops::DifferentHistory>() => {
            logln!("Replacing what is in {}, as you chose...", ctx.dst);
            crate::gitops::overwrite_destination(&cache, &dst_url, &ctx.token, &branch)?;
            ctx.store.start_replacing(&ctx.dst)?;
        }
        other => other?,
    }
    // Also when an earlier check was cut off while it did this
    if !ctx.store.is_replacing(&ctx.dst) {
        return Ok(false);
    }
    remove_releases(ctx, API)?;
    use_branch(ctx, API, &branch)?;
    for kept in crate::gitops::remove_leftovers(&cache, &dst_url, &ctx.token, &branch)? {
        logln!("  GitHub kept {kept}");
    }
    ctx.store.done_replacing(&ctx.dst)?;
    Ok(true)
}

/// Deletes every release of the destination, with its files. The tags are dealt with separately.
fn remove_releases(ctx: &Ctx, api: &str) -> Result<()> {
    #[derive(Deserialize)]
    struct Old {
        id: u64,
    }
    let url = format!("{api}/repos/{}/releases", ctx.dst);
    let mut removed = 0;
    loop {
        let page: Vec<Old> =
            with_retry(|| Ok(ctx.req("GET", &url).query("per_page", "100").timeout(Duration::from_secs(60)).call()?.json_counted()?))?;
        let before = removed;
        for old in &page {
            if cancelled() {
                bail!("stopped by user");
            }
            emit(Event::Progress { label: format!("Removing the old releases of {}: {removed} so far", ctx.dst), frac: None });
            match with_retry(|| Ok(ctx.req("DELETE", &format!("{url}/{}", old.id)).timeout(Duration::from_secs(60)).call()?)) {
                Ok(_) => removed += 1,
                // Already gone: the list can be a moment behind
                Err(e) if matches!(e.downcast_ref::<ureq::Error>(), Some(ureq::Error::Status(404, _))) => {}
                Err(e) => return Err(e),
            }
        }
        if removed == before {
            break;
        }
    }
    if removed > 0 {
        logln!("  removed {removed} old release(s)");
    }
    emit(Event::ProgressClear);
    Ok(())
}

/// Makes `branch` the default one of the destination: GitHub doesn't delete the branch that is.
fn use_branch(ctx: &Ctx, api: &str, branch: &str) -> Result<()> {
    let url = format!("{api}/repos/{}", ctx.dst);
    let now: RepoInfo = with_retry(|| Ok(ctx.req("GET", &url).timeout(Duration::from_secs(60)).call()?.json_counted()?))?;
    if now.default_branch != branch {
        let change = serde_json::json!({ "default_branch": branch });
        with_retry(|| Ok(ctx.req("PATCH", &url).timeout(Duration::from_secs(60)).send_json(change.clone())?))?;
    }
    Ok(())
}

// ---------- releases ----------

fn list_source_releases(ctx: &Ctx) -> Result<Vec<Release>> {
    let url = format!("{}/releases", ctx.src_api());
    let (limit_key, limit) = if ctx.src_host.is_some() { ("limit", "50") } else { ("per_page", "100") };
    let mut all = Vec::new();
    for page in 1.. {
        let batch: Vec<Release> = with_retry(|| {
            Ok(ctx
                .src_get(&url)
                .query(limit_key, limit)
                .query("page", &page.to_string())
                .timeout(Duration::from_secs(60))
                .call()?
                .json_counted()?)
        })?;
        if batch.is_empty() {
            break;
        }
        all.extend(batch);
    }
    Ok(all)
}

fn get_release(ctx: &Ctx, tag: &str) -> Result<Option<Release>> {
    let dst = &ctx.dst;
    with_retry(|| {
        match ctx
            .req("GET", &format!("{API}/repos/{dst}/releases/tags/{tag}"))
            .timeout(Duration::from_secs(60))
            .call()
        {
            Ok(r) => Ok(Some(r.json_counted()?)),
            Err(ureq::Error::Status(404, _)) => Ok(None),
            Err(e) => Err(e.into()),
        }
    })
}

fn download(ctx: &Ctx, tag: &str, a: &Asset, path: &Path) -> Result<()> {
    logln!("  downloading {} ({})...", a.name, fmt_size(a.size));
    let link = if ctx.src_host.is_some() { &a.browser_download_url } else { &a.url };
    let resp = ctx
        .src_get(link)
        .set("Accept", "application/octet-stream")
        .call()?;
    let mut resp = resp.into_reader();
    let mut file = File::create(path)?;
    let mut buf = vec![0u8; 1 << 20];
    let (mut got, mut last) = (0u64, -1i64);
    loop {
        let n = resp.read(&mut buf)?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        got += n as u64;
        stats::add_down(n as u64);
        let pct = if a.size > 0 { (got * 100 / a.size) as i64 } else { 0 };
        if pct != last {
            emit(Event::Progress {
                label: format!("Downloading release {tag} from {}: {} ({} / {})", ctx.src, a.name, fmt_size(got), fmt_size(a.size)),
                frac: Some(pct as f32 / 100.0),
            });
            last = pct;
        }
        if cancelled() {
            bail!("stopped by user");
        }
    }
    if a.size > 0 && got != a.size {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "download ended early").into());
    }
    logln!("  downloaded {}", a.name);
    emit(Event::ProgressClear);
    Ok(())
}

/// Reports how much of the file has been handed to the network, and aborts if the user pressed stop.
struct ProgressReader<R> {
    inner: R,
    sent: u64,
    total: u64,
    last: i64,
    /// "Uploading release v1 to me/repo: app.apk"
    what: String,
    stopped: fn() -> bool,
}

impl<R: Read> Read for ProgressReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if (self.stopped)() {
            // Not `Interrupted`: whoever copies from this reader takes that as "try again" and would never stop
            return Err(io::Error::other("stopped by user"));
        }
        let n = self.inner.read(buf)?;
        self.sent += n as u64;
        stats::add_up(n as u64);
        let pct = if self.total > 0 { (self.sent * 100 / self.total) as i64 } else { 0 };
        if pct != self.last {
            self.last = pct;
            emit(Event::Progress {
                label: format!("{} ({} / {})", self.what, fmt_size(self.sent), fmt_size(self.total)),
                frac: Some(pct as f32 / 100.0),
            });
        }
        Ok(n)
    }
}

fn upload(ctx: &Ctx, tag: &str, rel_id: u64, upload_url: &str, a: &Asset, path: &Path) -> Result<()> {
    let dst = &ctx.dst;
    let cur: Vec<Asset> = ctx
        .req("GET", &format!("{API}/repos/{dst}/releases/{rel_id}/assets"))
        .query("per_page", "100")
        .timeout(Duration::from_secs(60))
        .call()?
        .json_counted()?;
    for x in cur.iter().filter(|x| x.name == a.name) {
        if x.state == "uploaded" && x.size == a.size {
            return Ok(()); // an earlier attempt actually succeeded
        }
        logln!("    removing broken partial upload...");
        ctx.req("DELETE", &x.url).timeout(Duration::from_secs(60)).call()?;
    }

    logln!("  uploading {} ({})...", a.name, fmt_size(a.size));
    let what = format!("Uploading release {tag} to {dst}: {}", a.name);
    emit(Event::Progress { label: what.clone(), frac: Some(0.0) });
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    ctx.req("POST", upload_url)
        .query("name", &a.name)
        .set("Content-Type", a.content_type.as_deref().unwrap_or("application/octet-stream"))
        .set("Content-Length", &len.to_string())
        .timeout(Duration::from_secs(900))
        .send(ProgressReader { inner: file, sent: 0, total: len, last: -1, what: what.clone(), stopped: cancelled })?; // streamed from disk, not loaded into RAM
    emit(Event::ProgressClear);
    Ok(())
}

fn copy_release(ctx: &Ctx, rel: &Release, workdir: &Path, prev: Option<&Signature>) -> Result<()> {
    let dst = &ctx.dst;
    let tag = &rel.tag_name;
    let kind = if rel.prerelease { "pre-release" } else { "stable" };
    logln!("\n[{tag}] ({kind}, {} assets)", rel.assets.len());

    let new = match get_release(ctx, tag)? {
        Some(r) => {
            logln!("  release already exists, checking assets...");
            r
        }
        None => {
            logln!("  creating release (tag, notes, flags)...");
            let payload = serde_json::json!({
                "tag_name": tag,
                "name": rel.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| tag.clone()),
                "body": rel.body.clone().unwrap_or_default(),
                "draft": false,
                "prerelease": rel.prerelease,
                "make_latest": if rel.prerelease { "false" } else { "legacy" },
            });
            let r: Release = with_retry(|| {
                Ok(ctx
                    .req("POST", &format!("{API}/repos/{dst}/releases"))
                    .timeout(Duration::from_secs(60))
                    .send_json(&payload)?
                    .json_counted()?)
            })?;
            logln!("  release created");
            r
        }
    };

    let upload_url = new.upload_url.split('{').next().unwrap_or("").to_string();

    // With "keep files" on, downloads go to <downloads>/<repo>/<tag>/ and stay there.
    let keep_dir = if ctx.keep_files {
        let d = ctx.downloads_root.join(safe_name(&ctx.dst.replace('/', "__"))).join(safe_name(tag));
        fs::create_dir_all(&d).with_context(|| format!("could not create {}", d.display()))?;
        if let Some(body) = rel.body.as_deref().filter(|b| !b.trim().is_empty()) {
            fs::write(d.join("release-notes.md"), body).ok();
        }
        Some(d)
    } else {
        None
    };

    for a in &rel.assets {
        let replaced = replaced_upstream(prev, a);
        if replaced {
            logln!("  {} was replaced on the source, updating it...", a.name);
            for old in new.assets.iter().filter(|h| h.name == a.name) {
                with_retry(|| {
                    ctx.req("DELETE", &old.url).timeout(Duration::from_secs(60)).call()?;
                    Ok(())
                })?;
            }
        } else if new.assets.iter().any(|h| h.name == a.name && h.state == "uploaded") {
            logln!("  skip {} (already uploaded)", a.name);
            continue;
        }
        let path = match &keep_dir {
            Some(d) => d.join(safe_name(&a.name)),
            None => workdir.join(safe_name(&a.name)),
        };
        let on_disk = fs::metadata(&path).map(|m| m.len() == a.size && a.size > 0).unwrap_or(false);
        if keep_dir.is_some() && on_disk && !replaced {
            logln!("  using the copy already on this PC: {}", a.name);
        } else {
            with_retry(|| download(ctx, tag, a, &path))?;
        }
        with_retry(|| upload(ctx, tag, new.id, &upload_url, a, &path))?;
        if keep_dir.is_none() {
            fs::remove_file(&path).ok();
        }
        logln!("  uploaded {}", a.name);
        stats::ASSETS.fetch_add(1, Ordering::Relaxed);
    }
    logln!("done {tag} ({kind})");
    stats::RELEASES.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

fn run_cycle(ctx: &Ctx, state: &mut State, scope: Scope, replace: bool) -> Result<()> {
    check_destination(ctx)?;
    if (scope.code || scope.releases) && mirror_git(ctx, scope.code, replace)? {
        state.done.clear();
    }
    if !scope.releases {
        logln!("Releases are left out of this check.");
        return Ok(());
    }
    if ctx.kind == SourceKind::Radicle {
        // Radicle has no releases to copy; the tags that went along with the code are what shows up on GitHub
        logln!("\nRadicle repositories have no releases, so only the code and its tags were copied.");
        return Ok(());
    }
    logln!("\nFetching release list from source...");
    emit(Event::Progress { label: format!("Reading the releases of {}...", ctx.src), frac: None });
    let mut releases: Vec<Release> = list_source_releases(ctx)?.into_iter().filter(|r| !r.draft).collect();
    releases.sort_by_key(|r| chrono::DateTime::parse_from_rfc3339(&r.created_at).map(|d| d.timestamp()).unwrap_or(0)); // oldest first so newest ends up "Latest"

    let pending: Vec<&Release> = releases
        .iter()
        .filter(|r| state.done.get(&r.tag_name) != Some(&signature(r)))
        .collect();
    logln!(
        "{} releases on source, {} already synced, {} to process",
        releases.len(),
        releases.len() - pending.len(),
        pending.len()
    );

    let workdir = ctx.workdir();
    fs::remove_dir_all(&workdir).ok(); // leftovers from an interrupted run
    fs::create_dir_all(&workdir)?;
    for (i, rel) in pending.iter().enumerate() {
        if cancelled() {
            bail!("stopped by user");
        }
        emit(Event::Status { dst: ctx.dst.clone(), text: format!("Syncing release {}/{}", i + 1, pending.len()) });
        logln!("\n--- {}/{} ---", i + 1, pending.len());
        copy_release(ctx, rel, &workdir, state.done.get(&rel.tag_name))?;
        state.done.insert(rel.tag_name.clone(), signature(rel));
        ctx.store.mark_done(&ctx.dst, &rel.tag_name, &signature(rel))?; // remembered only after the release fully finished
    }
    fs::remove_dir_all(&workdir).ok();
    Ok(())
}



// ---------- background worker ----------

/// The folder kept files go to: the user's choice, or "downloads" inside the data folder.
pub fn downloads_root(data_dir: &Path, settings: &crate::store::Settings) -> PathBuf {
    let custom = settings.downloads_dir.trim();
    if custom.is_empty() { data_dir.join("downloads") } else { PathBuf::from(custom) }
}

fn make_client() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .user_agent("git-mirror")
        .timeout_connect(Duration::from_secs(30))
        .timeout_read(Duration::from_secs(120))
        .timeout_write(Duration::from_secs(120))
        .build()
}

/// Shows events in this window from now on (replacing any earlier window).
pub fn attach_ui(tx: Sender<Event>, wake: Box<dyn Fn() + Send + Sync>) {
    if let Ok(mut g) = UI.lock() {
        *g = Some((tx, wake));
    }
}

/// The background worker and what a window needs to talk to it.
pub struct Engine {
    pub cmd_tx: CmdSender,
    pub token: Arc<Mutex<String>>,
}

static ENGINE: OnceLock<Engine> = OnceLock::new();

/// Makes the worker look at the clock and the settings now. It never interrupts what is running.
pub(crate) fn wake() {
    if let Some(e) = ENGINE.get() {
        e.cmd_tx.0.send(Cmd::Wake).ok(); // not CmdSender::send: nothing has to step aside for this
    }
}

/// Called when settings were saved, so that a new interval counts right away.
pub(crate) fn settings_changed() {
    wake();
    crate::update::settings_changed();
}

/// Starts the worker the first time and returns the same one afterwards, so closing and reopening
/// the window (Android) never starts a second worker.
pub fn start_engine(dir: PathBuf, store: Store, initial_token: String) -> &'static Engine {
    ENGINE.get_or_init(|| {
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        let token = Arc::new(Mutex::new(initial_token));
        let worker_token = token.clone();
        thread::spawn(move || worker_loop(dir, store, worker_token, cmd_rx));
        Engine { cmd_tx: CmdSender(cmd_tx), token }
    })
}

fn worker_loop(dir: PathBuf, store: Store, token: Arc<Mutex<String>>, rx: Receiver<Cmd>) {
    let client = make_client();
    let mut kind = "startup";
    // "Don't check when the app starts": the first round is left out and the schedule counts from now
    let mut skip_startup = store.load_settings().skip_startup_check;
    // What the next manual round covers
    let mut parts = Scope::ALL;
    loop {
        let mut soon = false;
        // `anchor` is when the code and release part of the round ended. The next scheduled check counts from
        // there, not from the end of the issue and pull request copying that follows it, so a long issue copy
        // never pushes the schedule back (it steps aside when the next check is due instead).
        let ran = if std::mem::take(&mut skip_startup) {
            logln!("Skipped the start-up check. The first check runs on schedule, or when you press Check now.");
            None
        } else if kind == "manual" {
            sync_all(&client, &dir, &store, &token, &rx, None, kind, None, std::mem::replace(&mut parts, Scope::ALL))
        } else {
            if kind == "startup" {
                crate::lan::wait_for_start();
            }
            match hold_back(crate::live::checking_elsewhere(3)) {
                Hold::No => run_due(&client, &dir, &store, &token, &rx, kind),
                Hold::Skip(name) => {
                    logln!("Skipped this check: {name} is checking the same mirrors right now.");
                    None
                }
                Hold::Later(name) => {
                    logln!("{name} is checking right now, so the check here waits a few minutes.");
                    soon = true;
                    None
                }
            }
        };
        let anchor = ran.unwrap_or_else(Instant::now);
        let mut secs = store.load_settings().check_minutes as u64 * 60;
        // The schedule is kept on the wall clock as well as on `Instant`. `Instant` stops counting while a phone
        // is asleep, so on Android a check could come due "later" by as long as the phone slept, and the time
        // shown for it was never reached. A check is due as soon as either clock says so.
        let elapsed = chrono::Duration::from_std(anchor.elapsed()).unwrap_or_else(|_| chrono::Duration::zero());
        let anchor_wall = chrono::Local::now() - elapsed;
        let mut next = anchor + Duration::from_secs(secs);
        let mut next_wall = anchor_wall + chrono::Duration::seconds(secs as i64);
        if soon {
            next = anchor + PUT_OFF;
            next_wall = anchor_wall + chrono::Duration::seconds(PUT_OFF.as_secs() as i64);
        }
        let announce = |at: chrono::DateTime<chrono::Local>| emit(Event::NextCheck(Some(at)));
        announce(next_wall);
        while rx.try_recv().is_ok() {} // ignore clicks that arrived mid-sync
        loop {
            set_queued(Vec::new()); // nothing runs: a click that could not start a check isn't queued either
            // Read after the commands were dropped, so a changed interval is never missed
            let now_secs = store.load_settings().check_minutes as u64 * 60;
            if now_secs != secs {
                secs = now_secs;
                next = anchor + Duration::from_secs(secs);
                next_wall = anchor_wall + chrono::Duration::seconds(secs as i64);
                announce(next_wall);
            }
            let left = time_left(next, next_wall);
            if left.is_zero() {
                kind = "scheduled";
                break;
            }
            // Sleeps until something is asked or the check is due. The wall clock can jump ahead (a phone or PC that
            // was asleep), hence the look once a minute; on Android the alarm for the check also sends a Wake.
            match rx.recv_timeout(left.min(Duration::from_secs(60))) {
                Ok(Cmd::CheckNow | Cmd::CheckOne(_) | Cmd::CheckParts(..)) if refused() => {}
                Ok(Cmd::CheckNow) => {
                    kind = "manual";
                    break;
                }
                Ok(Cmd::CheckParts(None, scope)) => {
                    kind = "manual";
                    parts = scope;
                    break;
                }
                Ok(Cmd::CheckOne(dst)) => {
                    // Just this one; the schedule for the full check stays as it was
                    sync_all(&client, &dir, &store, &token, &rx, Some(&dst), "single", Some(next), Scope::ALL);
                    while rx.try_recv().is_ok() {}
                    announce(next_wall);
                }
                Ok(Cmd::Replace(dst)) => {
                    may_replace(&dst);
                    sync_all(&client, &dir, &store, &token, &rx, Some(&dst), "single", Some(next), Scope::ALL);
                    take_replace(&dst); // never left over for a later check
                    while rx.try_recv().is_ok() {}
                    announce(next_wall);
                }
                Ok(Cmd::CheckParts(Some(dst), scope)) => {
                    sync_all(&client, &dir, &store, &token, &rx, Some(&dst), "single", Some(next), scope);
                    while rx.try_recv().is_ok() {}
                    announce(next_wall);
                }
                Ok(Cmd::Wake) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        emit(Event::NextCheck(None));
    }
}

/// How long a check waits for a different one on a connected device before it looks again.
const PUT_OFF: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, PartialEq)]
enum Hold {
    No,
    Skip(String),
    Later(String),
}

/// Whether a check that starts by itself makes room for the one on a connected device (see
/// `live::checking_elsewhere`). When that one covers the same work this round is left out, otherwise it waits for as
/// long as that takes. A device that goes silent no longer counts as checking, so this never waits for one that is gone.
fn hold_back(elsewhere: Option<(String, bool)>) -> Hold {
    match elsewhere {
        Some((name, true)) => Hold::Skip(name),
        Some((name, false)) => Hold::Later(name),
        None => Hold::No,
    }
}

/// Whether a check asked for by hand can't start because a connected device is already checking. The screens send it
/// to that device instead, so this is for the tray, the notification, and a screen that didn't know about it yet.
fn refused() -> bool {
    let Some((name, _)) = crate::live::checking_elsewhere(1) else { return false };
    logln!("Not started: {name} is already checking, and only one device checks at a time.");
    notify_user("Check not started".into(), format!("{name} is already checking. Try again when it has finished."));
    true
}

/// How long until a check is due, by whichever clock gets there first. Zero when it is.
fn time_left(next: Instant, next_wall: chrono::DateTime<chrono::Local>) -> Duration {
    let by_wall = (next_wall - chrono::Local::now()).to_std().unwrap_or(Duration::ZERO);
    next.saturating_duration_since(Instant::now()).min(by_wall)
}

/// True once the next scheduled check is due.
fn deadline_passed() -> bool {
    ISSUES_DEADLINE.lock().ok().and_then(|g| *g).is_some_and(|t| Instant::now() >= t)
}

/// Runs one round in two parts. First the code and releases of every mirror (the work the schedule is about),
/// then, queued behind all of that, the issues and pull requests of the mirrors that copy them. The second part
/// is slow by design (GitHub limits how fast things can be written), so it is not allowed to hold anything up:
/// when the next scheduled check comes due, or a "check this one" request arrives, it stops where it is, keeps
/// what it already copied and carries on after the other work.
///
/// `only` limits the round to a single mirror. `fixed_next` is the time the next full check is due when that
/// is already known (a single-mirror round); a full round works it out when its release part is done.
/// Returns when the release part finished, which is what the schedule counts from (None for a single mirror).
#[allow(clippy::too_many_arguments)]
fn sync_all(
    client: &ureq::Agent,
    dir: &Path,
    store: &Store,
    token: &Arc<Mutex<String>>,
    rx: &Receiver<Cmd>,
    only: Option<&str>,
    kind: &str,
    fixed_next: Option<Instant>,
    round: Scope,
) -> Option<Instant> {
    CANCEL.store(false, Ordering::SeqCst);
    CMD_PENDING.store(false, Ordering::SeqCst);
    set_issues_deadline(fixed_next);
    let token = token.lock().map(|t| t.clone()).unwrap_or_default();
    if token.is_empty() {
        logln!("No GitHub token yet. Add one in the Settings tab, then press Check now.");
        return None;
    }
    FULL_ROUND.store(only.is_none() && round == Scope::ALL, Ordering::SeqCst);
    emit(Event::Busy(true));
    stats::work_begin();
    crate::selfquit::task_started();
    let (t0, started, before) = (Instant::now(), chrono::Local::now(), stats::snapshot());
    let mut checked = 0i64;
    let mut anchor: Option<Instant> = None;
    match store.list_mirrors() {
        Err(e) => logln!("Could not read the mirror list: {e:#}"),
        Ok(mirrors) => {
            let mut forced: std::collections::HashSet<String> = std::collections::HashSet::new();
            let mut queue: std::collections::VecDeque<Mirror> = match only {
                Some(d) => {
                    forced.insert(d.to_string());
                    mirrors.iter().filter(|m| m.dst == d).cloned().collect()
                }
                None => {
                    if !mirrors.iter().any(|m| m.enabled) {
                        logln!("No enabled mirrors. Add or enable one in the Mirrors tab.");
                    }
                    mirrors.iter().cloned().collect()
                }
            };
            // Mirrors asked for while the round runs, with the parts that request named
            let mut asked_parts: std::collections::HashMap<String, Scope> = std::collections::HashMap::new();
            let mut failures: Vec<(String, String)> = Vec::new();
            // Mirrors whose issues and pull requests are waiting for all the other work to finish
            let mut issue_queue: std::collections::VecDeque<Mirror> = std::collections::VecDeque::new();
            loop {
                CMD_PENDING.store(false, Ordering::SeqCst);
                while let Ok(cmd) = rx.try_recv() {
                    let asked = match cmd {
                        Cmd::CheckOne(d) => Some((d, Scope::ALL)),
                        Cmd::Replace(d) => {
                            if mirrors.iter().any(|m| m.dst == d) {
                                may_replace(&d);
                            }
                            Some((d, Scope::ALL))
                        }
                        Cmd::CheckParts(Some(d), s) => Some((d, s)),
                        _ => None,
                    };
                    if let Some((d, wanted)) = asked {
                        if let Some(m) = mirrors.iter().find(|m| m.dst == d) {
                            logln!("Check requested for {d}: it runs next.");
                            queue.retain(|q| q.dst != d);
                            issue_queue.retain(|q| q.dst != d); // its issues are queued again behind this check
                            queue.push_front(m.clone());
                            asked_parts.insert(d.clone(), wanted);
                            forced.insert(d);
                        }
                    }
                }
                let next = queue.pop_front();
                set_queued(queue.iter().filter(|q| q.enabled || forced.contains(&q.dst)).map(|q| q.dst.clone()).collect());
                if let Some(m) = next {
                    let forced_now = forced.contains(&m.dst);
                    let scope = asked_parts.get(&m.dst).copied().unwrap_or(round);
                    let out = sync_one(client, dir, store, &token, &m, forced_now, scope);
                    if out.counted {
                        checked += 1;
                    }
                    note_outcome(&m.dst, out.error, kind, &mut failures);
                    if out.ok && m.issues && scope.issues && (m.enabled || forced_now) && !issue_queue.iter().any(|q| q.dst == m.dst) {
                        issue_queue.push_back(m);
                    }
                    continue;
                }

                // Code and releases are done for everything that was asked for
                if anchor.is_none() {
                    let now = Instant::now();
                    anchor = Some(now);
                    if fixed_next.is_none() {
                        let secs = store.load_settings().check_minutes as u64 * 60;
                        set_issues_deadline(Some(now + Duration::from_secs(secs)));
                        emit(Event::NextCheck(Some(chrono::Local::now() + chrono::Duration::seconds(secs as i64))));
                    }
                }
                if cancelled() {
                    break;
                }
                let Some(m) = issue_queue.pop_front() else { break };
                if deadline_passed() {
                    logln!(
                        "\nThe next scheduled check is due, so issues and pull requests wait for the next round ({} mirror(s) still queued).",
                        issue_queue.len() + 1
                    );
                    break;
                }
                let key = format!("{} (issues)", m.dst);
                match sync_issues_for(client, dir, store, &token, &m) {
                    IssueEnd::Yielded => issue_queue.push_back(m), // after whatever asked it to step aside
                    IssueEnd::Failed(why) => note_outcome(&key, Some(why), kind, &mut failures),
                    IssueEnd::Done => note_outcome(&key, None, kind, &mut failures),
                }
            }
            if !failures.is_empty() && store.load_settings().notify_failures {
                report_failures(&failures);
            }
        }
    }
    emit(Event::Current(None));
    emit(Event::ProgressClear);
    if checked > 0 {
        let d = stats::snapshot().since(&before);
        let run = Run {
            started: started.format("%Y-%m-%d %H:%M:%S").to_string(),
            kind: kind.to_string(),
            seconds: t0.elapsed().as_secs() as i64,
            mirrors: checked,
            releases: d.releases as i64,
            assets: d.assets as i64,
            issues: d.issues as i64,
            down: d.down as i64,
            up: d.up as i64,
            errors: d.errors as i64,
        };
        stats::RUNS.fetch_add(1, Ordering::Relaxed);
        store.add_run(&run).ok();
        stats::write_files(dir, store, &run);
        emit(Event::RunFinished);
    }
    set_issues_deadline(None);
    stats::work_end();
    // "Quit after the next check" starts its countdown here, unless the user stopped the check themselves
    if !cancelled() {
        crate::selfquit::task_finished();
    }
    set_queued(Vec::new());
    emit(Event::Busy(false));
    if fixed_next.is_none() { anchor } else { None }
}

/// The last failure seen per mirror, so scheduled checks don't repeat the same notification every round.
static FAILING: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

fn note_outcome(key: &str, error: Option<String>, kind: &str, failures: &mut Vec<(String, String)>) {
    let mut seen = FAILING.lock().unwrap_or_else(|e| e.into_inner());
    let Some(why) = error else {
        seen.remove(key);
        return;
    };
    let repeat = seen.insert(key.to_string(), why.clone()).as_deref() == Some(why.as_str());
    // A check the user asked for always reports
    if !repeat || matches!(kind, "manual" | "single") {
        failures.push((key.to_string(), why));
    }
}

fn report_failures(failures: &[(String, String)]) {
    let title = match failures {
        [(dst, _)] => format!("{dst} failed"),
        _ => format!("{} mirrors failed", failures.len()),
    };
    let body = match failures {
        [(_, why)] => why.clone(),
        _ => failures.iter().map(|(dst, why)| format!("{dst}: {why}")).collect::<Vec<_>>().join("\n"),
    };
    notify_user(title, body);
}

/// A system notification. On Android the app's service shows it.
pub(crate) fn notify_user(title: String, body: String) {
    #[cfg(all(not(target_os = "android"), not(test)))]
    crate::notify::show(title.clone(), body.clone());
    emit(Event::Failed(title, body));
}

/// A check that was due but skipped because the connection is metered.
fn record_skip(dir: &Path, store: &Store, why: &str) {
    let run = Run { started: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(), kind: format!("skipped ({why})"), ..Default::default() };
    store.add_run(&run).ok();
    stats::write_files(dir, store, &run);
    emit(Event::RunFinished);
}

/// Scheduled and startup checks respect the "skip on metered connections" and "battery saver" settings.
fn run_due(client: &ureq::Agent, dir: &Path, store: &Store, token: &Arc<Mutex<String>>, rx: &Receiver<Cmd>, kind: &str) -> Option<Instant> {
    let settings = store.load_settings();
    let limited = settings.skip_metered && crate::metered::is_metered();
    if limited && !settings.metered_scope().any() {
        logln!("Skipped this check: the connection is metered. (You can change this in Settings.)");
        record_skip(dir, store, "metered");
        return None;
    }
    if settings.respect_battery_saver && crate::battery::is_saving() {
        logln!("Skipped this check: battery saver is on. (You can change this in Settings.)");
        record_skip(dir, store, "battery saver");
        return None;
    }
    if limited {
        logln!("The connection is metered: only what Settings allows is updated.");
    }
    let scope = if limited { settings.metered_scope() } else { Scope::ALL };
    sync_all(client, dir, store, token, rx, None, kind, None, scope)
}

/// What happened to one mirror's code and releases.
struct Checked {
    /// It was looked at (so it counts in the round's numbers).
    counted: bool,
    /// It finished without an error, so its issues and pull requests can follow.
    ok: bool,
    /// Why it failed, in plain words.
    error: Option<String>,
}

fn make_ctx(client: &ureq::Agent, dir: &Path, store: &Store, token: &str, m: &Mirror) -> Result<Ctx> {
    let source = parse_src(&m.src)?;
    let settings = store.load_settings();
    Ok(Ctx {
        client: client.clone(),
        token: token.to_string(),
        dir: dir.to_path_buf(),
        src: source.path,
        src_host: source.host,
        kind: source.kind,
        dst: m.dst.clone(),
        store: store.clone(),
        keep_files: m.keep_files,
        downloads_root: downloads_root(dir, &settings),
    })
}

fn sync_one(client: &ureq::Agent, dir: &Path, store: &Store, token: &str, m: &Mirror, force: bool, scope: Scope) -> Checked {
    let status = |text: String| emit(Event::Status { dst: m.dst.clone(), text });
    let replace = take_replace(&m.dst);
    if !m.enabled && !force {
        status("Off".into());
        return Checked { counted: false, ok: false, error: None };
    }
    if !scope.code && !scope.releases && !(scope.issues && m.issues) {
        status("Waiting for an unmetered connection".into());
        return Checked { counted: false, ok: false, error: None };
    }
    emit(Event::Current(Some(m.dst.clone())));
    if cancelled() {
        status("Skipped (stopped)".into());
        return Checked { counted: false, ok: false, error: None };
    }
    logln!("\n==================== {} -> {} ====================", m.src, m.dst);
    status("Checking...".into());
    let ctx = match make_ctx(client, dir, store, token, m) {
        Ok(c) => c,
        Err(e) => {
            logln!("Bad source: {e:#}");
            status(format!("Failed: {e}"));
            stats::ERRORS.fetch_add(1, Ordering::Relaxed);
            return Checked { counted: true, ok: false, error: Some(e.to_string()) };
        }
    };
    let before = stats::snapshot();
    let mut state = match store.load_done(&ctx.dst) {
        Ok(done) => State { done },
        Err(e) => {
            logln!("Could not read sync history: {e:#}");
            status(format!("Failed: {e}"));
            stats::ERRORS.fetch_add(1, Ordering::Relaxed);
            return Checked { counted: true, ok: false, error: Some(e.to_string()) };
        }
    };
    // A bug hit by one repo must not take the whole engine down without a word
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_cycle(&ctx, &mut state, scope, replace)))
        .unwrap_or_else(|_| Err(anyhow::anyhow!("something went wrong inside Git Mirror")));
    let used = stats::snapshot().since(&before);
    let ok = outcome.is_ok();
    if !ok {
        stats::ERRORS.fetch_add(1, Ordering::Relaxed);
    }
    store.add_mirror_usage(&m.dst, used.releases as i64, used.down as i64, used.up as i64, ok).ok();
    let mut error = None;
    match outcome {
        Ok(()) => {
            let when = chrono::Local::now().format("%H:%M");
            status(if !scope.releases {
                format!("{} at {when} (releases not checked)", if scope.code { "Source updated" } else { "Checked" })
            } else if !scope.code {
                format!("Releases checked at {when}")
            } else if m.issues && scope.issues { format!("Up to date (checked {when}). Issues and PRs are queued") } else { format!("Up to date (checked {when})") });
        }
        Err(e) if cancelled() => {
            logln!("Stopped: {e:#}");
            status("Stopped".into());
        }
        Err(e) => {
            let plain = crate::errors::friendly(&e);
            logln!("Failed for {}: {plain}", ctx.src);
            if crate::errors::explain(&e).is_some() {
                logln!("  Technical details: {e:#}");
            }
            if !e.is::<crate::bigfiles::TooBig>() {
                logln!("Other mirrors continue; this one retries on the next check.");
            }
            status(format!("Failed: {plain}"));
            error = Some(plain);
        }
    }
    Checked { counted: true, ok, error }
}

/// How one mirror's issue and pull request copying ended.
enum IssueEnd {
    /// Finished or paused on purpose (hourly budget, GitHub asked for a break): nothing to queue again now.
    Done,
    Failed(String),
    /// Stepped aside for something more important; it should be queued again behind that work.
    Yielded,
}

/// The issue and pull request part for one mirror. Runs after the code and releases of every mirror.
fn sync_issues_for(client: &ureq::Agent, dir: &Path, store: &Store, token: &str, m: &Mirror) -> IssueEnd {
    let status = |text: String| emit(Event::Status { dst: m.dst.clone(), text });
    emit(Event::Current(Some(m.dst.clone())));
    let ctx = match make_ctx(client, dir, store, token, m) {
        Ok(c) => c,
        Err(_) => return IssueEnd::Done, // the release part already reported the bad source
    };
    logln!("\n==================== issues and pull requests: {} -> {} ====================", m.src, m.dst);
    status("Issues and pull requests...".into());
    let before = stats::snapshot();
    let outcome = crate::issues::sync_issues(&ctx);
    emit(Event::ProgressClear);
    let used = stats::snapshot().since(&before);
    let ok = outcome.is_ok();
    if !ok {
        stats::ERRORS.fetch_add(1, Ordering::Relaxed);
    }
    store.add_mirror_usage(&m.dst, 0, used.down as i64, used.up as i64, ok).ok();
    let when = chrono::Local::now().format("%H:%M");
    match outcome {
        Ok(crate::issues::Ended::Finished) => {
            status(format!("Up to date (checked {when})"));
            IssueEnd::Done
        }
        Ok(crate::issues::Ended::Paused) => {
            status(format!("Up to date (checked {when}). Issues and PRs continue on the next check"));
            IssueEnd::Done
        }
        Ok(crate::issues::Ended::Yielded) => {
            status(format!("Up to date (checked {when}). Issues and PRs continue later"));
            IssueEnd::Yielded
        }
        Err(e) if cancelled() => {
            logln!("Stopped: {e:#}");
            status("Stopped".into());
            IssueEnd::Done
        }
        Err(e) => {
            let plain = crate::errors::friendly(&e);
            logln!("Issues and pull requests failed for {}: {plain}", ctx.src);
            if crate::errors::explain(&e).is_some() {
                logln!("  Technical details: {e:#}");
            }
            status(format!("Failed: {plain}"));
            IssueEnd::Failed(plain)
        }
    }
}

// ---------- GitHub repo helpers used by the window ----------

pub(crate) fn api_err(e: ureq::Error) -> anyhow::Error {
    match e {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
            let msg = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v["message"].as_str().map(String::from))
                .unwrap_or(body);
            anyhow::anyhow!("GitHub said {code}: {msg}")
        }
        e => e.into(),
    }
}

fn gh(client: &ureq::Agent, token: &str, method: &str, url: &str) -> ureq::Request {
    client
        .request(method, url)
        .set("Authorization", &format!("Bearer {token}"))
        .set("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(60))
}

pub struct TokenInfo {
    pub login: String,
    /// None for fine-grained tokens, which don't report scopes.
    pub scopes: Option<Vec<String>>,
}

pub fn check_token(token: &str) -> Result<TokenInfo> {
    #[derive(Deserialize)]
    struct User {
        login: String,
    }
    let resp = gh(&make_client(), token, "GET", &format!("{API}/user")).call().map_err(api_err)?;
    let scopes = resp
        .header("x-oauth-scopes")
        .map(|h| h.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect());
    let user: User = resp.json_counted()?;
    Ok(TokenInfo { login: user.login, scopes })
}

pub fn repo_exists(token: &str, full: &str) -> Result<bool> {
    match gh(&make_client(), token, "GET", &format!("{API}/repos/{full}")).call() {
        Ok(_) => Ok(true),
        Err(ureq::Error::Status(404, _)) => Ok(false),
        Err(e) => Err(api_err(e)),
    }
}

/// Creates an empty repo. Works for your own account or an organisation you can create repos in.
pub fn create_repo(token: &str, full: &str, private: bool) -> Result<String> {
    #[derive(Deserialize)]
    struct User {
        login: String,
    }
    #[derive(Deserialize)]
    struct Repo {
        html_url: String,
    }
    let client = make_client();
    let (owner, name) = full.split_once('/').context("expected owner/name")?;
    let me: User = gh(&client, token, "GET", &format!("{API}/user")).call().map_err(api_err)?.json_counted()?;
    let url = if owner.eq_ignore_ascii_case(&me.login) {
        format!("{API}/user/repos")
    } else {
        format!("{API}/orgs/{owner}/repos")
    };
    let repo: Repo = gh(&client, token, "POST", &url)
        .send_json(serde_json::json!({
            "name": name,
            "private": private,
            "description": "Mirror created by git-mirror",
            "auto_init": false,
        }))
        .map_err(|e| create_err(e, owner, name))?
        .json_counted()?;
    Ok(repo.html_url)
}

/// A name for a repo next to `dst` that no mirror uses yet.
pub fn other_name(dst: &str, mirrors: &[Mirror]) -> String {
    let free = |name: &String| !mirrors.iter().any(|m| m.dst.eq_ignore_ascii_case(name));
    let first = format!("{dst}-mirror");
    std::iter::once(first.clone()).chain((2..).map(|n| format!("{first}-{n}"))).find(free).unwrap_or(first)
}

/// Whether `new` can become the destination of the mirror into `dst`, before anything is created on GitHub.
pub fn check_new_destination(store: &Store, dst: &str, new: &str) -> Result<()> {
    crate::config::validate_dst(new)?;
    if current_mirror().as_deref() == Some(dst) {
        bail!("{dst} is being checked right now. Try again when that has finished.");
    }
    if store.list_mirrors()?.iter().any(|m| m.dst.eq_ignore_ascii_case(new)) {
        bail!("{new} is already the destination of a mirror. Choose another name.");
    }
    Ok(())
}

/// Creates the empty repo `new` and lets the mirror into `dst` copy there from now on. `dst` itself is left as it is.
/// Returns what to tell the user.
pub fn use_new_destination(store: &Store, token: &str, dst: &str, new: &str, private: bool) -> Result<String> {
    check_new_destination(store, dst, new)?;
    if repo_exists(token, new)? {
        bail!("{new} already exists on GitHub. Choose another name.");
    }
    let url = create_repo(token, new, private)?;
    store.set_destination(dst, new).with_context(|| format!("{new} was created, but the mirror could not be changed"))?;
    emit(Event::MirrorsChanged);
    let s = store.load_settings();
    let held = is_busy() || crate::live::linked().iter().any(|o| o.busy) || (s.skip_metered && crate::metered::is_metered()) || (s.respect_battery_saver && crate::battery::is_saving());
    if !held {
        if let Some(e) = ENGINE.get() {
            e.cmd_tx.send(Cmd::CheckOne(new.to_string())).ok();
        }
    }
    let when = if held { "It is filled at the next check." } else { "It is being filled now." };
    Ok(format!("Created {url}. {when} {dst} was left as it is."))
}

/// What to do about the errors GitHub gives when a repo can't be created, mostly seen with organisations.
fn create_err(e: ureq::Error, owner: &str, name: &str) -> anyhow::Error {
    let ureq::Error::Status(code, resp) = e else { return e.into() };
    let body = resp.into_string().unwrap_or_default();
    let msg = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v["message"].as_str().map(String::from))
        .unwrap_or(body);
    explain_create_failure(code, &msg, owner, name)
}

fn explain_create_failure(code: u16, msg: &str, owner: &str, name: &str) -> anyhow::Error {
    let lower = msg.to_lowercase();
    if lower.contains("oauth app access restrictions") || lower.contains("third-party") {
        return anyhow::anyhow!(
            "the {owner} organization only lets approved apps use its repositories. An owner of {owner} can approve Git-Mirror under Settings > Third-party access, or you can sign in with a personal access token instead (GitHub said {code}: {msg})"
        );
    }
    match code {
        404 => anyhow::anyhow!(
            "{owner} was not found as an organization you can reach. Check the spelling, make sure your token can see {owner}, or create the empty repo yourself and untick \"Create the repo for me\" (GitHub said {code}: {msg})"
        ),
        403 => anyhow::anyhow!(
            "you are not allowed to create repositories in {owner}. Ask an owner of {owner} for permission, or create {owner}/{name} yourself and untick \"Create the repo for me\" (GitHub said {code}: {msg})"
        ),
        422 if lower.contains("already exists") => anyhow::anyhow!(
            "{owner}/{name} already exists, but your token can't see it. For an organization repo, make sure the token has access to {owner} (and the \"repo\" permission) (GitHub said {code}: {msg})"
        ),
        _ => anyhow::anyhow!("GitHub said {code}: {msg}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mirror_waiting_its_turn_says_queued() {
        assert_eq!(status_line(true, true, None), "Queued");
        assert_eq!(status_line(true, true, Some("Up to date")), "Queued · Up to date");
        assert_eq!(status_line(true, false, Some("Off")), "Queued"); // asked for by hand
        assert_eq!(status_line(false, true, Some("Checking...")), "Checking...");
        assert_eq!(status_line(false, true, None), "Waiting for the next check");
        assert_eq!(status_line(false, false, None), "Off");
    }

    #[test]
    fn a_due_check_makes_room_for_one_elsewhere() {
        let on = |covers| Some(("Phone".to_string(), covers));
        assert_eq!(hold_back(None), Hold::No);
        assert_eq!(hold_back(on(true)), Hold::Skip("Phone".into()));
        assert_eq!(hold_back(on(false)), Hold::Later("Phone".into()));
    }

    #[test]
    fn a_permission_to_replace_counts_once() {
        may_replace("me/t-replace");
        assert!(!take_replace("me/t-other"));
        assert!(take_replace("me/t-replace"));
        assert!(!take_replace("me/t-replace"));
    }

    #[test]
    fn a_new_name_is_free() {
        let m = |dst: &str| Mirror { src: "o/x".into(), dst: dst.into(), enabled: true, keep_files: false, issues: false };
        assert_eq!(other_name("me/a", &[m("me/a")]), "me/a-mirror");
        assert_eq!(other_name("me/a", &[m("me/a"), m("me/A-Mirror")]), "me/a-mirror-2");
    }

    /// Plays GitHub: answers each request with what `reply` says and returns the request lines.
    fn github(replies: Vec<&'static str>) -> (String, thread::JoinHandle<Vec<String>>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api = format!("http://{}", l.local_addr().unwrap());
        let t = thread::spawn(move || {
            let mut asked = Vec::new();
            for r in replies {
                let mut s = l.accept().unwrap().0;
                let mut text = Vec::new();
                let mut buf = [0u8; 4096];
                while !text.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = s.read(&mut buf).unwrap();
                    text.extend_from_slice(&buf[..n]);
                }
                // The body has to be read as well: closing with unread data resets the connection
                let head = text.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                let headers = String::from_utf8_lossy(&text[..head]).to_ascii_lowercase();
                let length = headers.lines().find_map(|l| l.strip_prefix("content-length:")?.trim().parse::<usize>().ok()).unwrap_or(0);
                let mut rest = vec![0; (head + length).saturating_sub(text.len())];
                s.read_exact(&mut rest).unwrap();
                asked.push(String::from_utf8_lossy(&text).lines().next().unwrap().replace(" HTTP/1.1", ""));
                let (code, body) = r.split_once(' ').unwrap();
                write!(s, "HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
            asked
        });
        (api, t)
    }

    #[test]
    fn old_releases_go_and_the_default_branch_follows() {
        let dir = std::env::temp_dir().join(format!("gm-replace-{}", std::process::id()));
        let store = Store::open(dir.join("a.db")).unwrap();
        let m = Mirror { src: "o/x".into(), dst: "me/x".into(), enabled: true, keep_files: false, issues: false };
        let ctx = make_ctx(&make_client(), &dir, &store, "t", &m).unwrap();
        let (api, t) = github(vec![r#"200 [{"id":7},{"id":8}]"#, "204 ", "404 {}", r#"200 [{"id":8}]"#, "404 {}"]);
        remove_releases(&ctx, &api).unwrap(); // ends although the list keeps naming one that is gone
        let asked = t.join().unwrap();
        assert_eq!(asked[1..3], ["DELETE /repos/me/x/releases/7", "DELETE /repos/me/x/releases/8"]);
        let (api, t) = github(vec![r#"200 {"default_branch":"master"}"#, "200 {}"]);
        use_branch(&ctx, &api, "main").unwrap();
        assert_eq!(t.join().unwrap()[1], "PATCH /repos/me/x");
        let (api, t) = github(vec![r#"200 {"default_branch":"main"}"#]);
        use_branch(&ctx, &api, "main").unwrap();
        t.join().unwrap();
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn explains_organization_failures() {
        let e = |code, msg| explain_create_failure(code, msg, "my-org", "tool").to_string();
        assert!(e(403, "the `my-org` organization has enabled OAuth App access restrictions").contains("approve"));
        assert!(e(404, "Not Found").contains("my-org was not found"));
        assert!(e(403, "You are not permitted to create repositories.").contains("not allowed"));
        assert!(e(422, "name already exists on this account").contains("can't see it"));
        assert!(e(500, "boom").starts_with("GitHub said 500"));
    }

    #[test]
    fn finds_the_default_branch_in_what_a_radicle_seed_node_says() {
        let new_shape = serde_json::json!({
            "rid": "rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b",
            "payloads": { "xyz.radicle.project": { "data": { "name": "x", "defaultBranch": "main" }, "meta": {} } },
            "delegates": [], "threshold": 1
        });
        assert_eq!(radicle_default_branch(&new_shape).as_deref(), Some("main"));
        let old_shape = serde_json::json!({ "name": "x", "defaultBranch": "master", "head": "abc", "patches": {} });
        assert_eq!(radicle_default_branch(&old_shape).as_deref(), Some("master"));
        assert_eq!(radicle_default_branch(&serde_json::json!({ "payloads": {} })), None);
        assert_eq!(radicle_default_branch(&serde_json::json!({ "defaultBranch": "" })), None);
        assert_eq!(radicle_default_branch(&serde_json::json!("nonsense")), None);
    }

    #[test]
    fn branch_names_lose_their_ref_prefix() {
        assert_eq!(short_branch("main"), "main");
        assert_eq!(short_branch("refs/heads/main"), "main");
        assert_eq!(short_branch("heads/release/1.x"), "release/1.x");
        assert_eq!(short_branch(" refs/heads/master "), "master");
    }

    #[test]
    fn github_asset_has_both_url_fields() {
        let a: Asset = serde_json::from_str(
            r#"{"url":"https://api.github.com/a/1","browser_download_url":"https://github.com/x","name":"f.zip","size":5,"state":"uploaded","content_type":"application/zip"}"#,
        )
        .unwrap();
        assert_eq!(a.url, "https://api.github.com/a/1");
    }

    #[test]
    fn forgejo_asset_has_only_browser_link() {
        let a: Asset =
            serde_json::from_str(r#"{"id":1,"name":"f.zip","size":5,"browser_download_url":"https://h/f.zip","uuid":"x"}"#).unwrap();
        assert_eq!(a.browser_download_url, "https://h/f.zip");
    }

    fn asset(name: &str, size: u64, digest: Option<&str>, created: Option<&str>) -> Asset {
        Asset {
            name: name.into(),
            size,
            url: String::new(),
            browser_download_url: String::new(),
            state: String::new(),
            content_type: None,
            digest: digest.map(Into::into),
            created_at: created.map(Into::into),
        }
    }

    #[test]
    fn same_name_and_size_but_new_content_is_noticed() {
        let before = asset("app.zip", 100, Some("sha256:aaa"), Some("2026-01-01T00:00:00Z"));
        let after = asset("app.zip", 100, Some("sha256:bbb"), Some("2026-01-02T00:00:00Z"));
        let prev: Signature = [(before.name.clone(), fingerprint(&before))].into();
        assert!(replaced_upstream(Some(&prev), &after));
        assert!(!replaced_upstream(Some(&prev), &before));
        // Forgejo gives no digest: the creation time tells replaced files apart
        let a = asset("f", 5, None, Some("2026-01-01T00:00:00Z"));
        let b = asset("f", 5, None, Some("2026-02-01T00:00:00Z"));
        let prev: Signature = [("f".to_string(), fingerprint(&a))].into();
        assert!(replaced_upstream(Some(&prev), &b));
    }

    #[test]
    fn entries_from_older_versions_do_not_trigger_re_uploads() {
        let a = asset("app.zip", 100, Some("sha256:aaa"), None);
        let legacy: Signature = [("app.zip".to_string(), 100u64)].into(); // older versions stored only the size
        assert!(!replaced_upstream(Some(&legacy), &a));
        // ...but a different size still counts as a change
        let smaller: Signature = [("app.zip".to_string(), 90u64)].into();
        assert!(replaced_upstream(Some(&smaller), &a));
        assert!(!replaced_upstream(None, &a));
        // no hash and no timestamp: the fingerprint is the plain size, as before
        assert_eq!(fingerprint(&asset("x", 7, None, None)), 7);
    }

    #[test]
    fn stopping_an_upload_ends_the_copy() {
        let mut r = ProgressReader { inner: &b"data"[..], sent: 0, total: 4, last: -1, what: String::new(), stopped: || true };
        let e = r.read(&mut [0u8; 4]).unwrap_err();
        assert_ne!(e.kind(), io::ErrorKind::Interrupted, "io::copy retries Interrupted forever");
        assert!(io::copy(&mut r, &mut io::sink()).is_err());
    }

    #[test]
    fn file_names_are_safe_everywhere() {
        assert_eq!(safe_name("v1.0/rc:1"), "v1.0_rc_1");
        assert_eq!(safe_name("..\\..\\evil"), "_.._evil");
        assert_eq!(safe_name("CON"), "_CON");
        assert_eq!(safe_name("nul.txt"), "_nul.txt");
        assert_eq!(safe_name("com1.log"), "_com1.log");
        assert_eq!(safe_name("COM0"), "COM0");
        assert_eq!(safe_name("console.log"), "console.log");
        assert_eq!(safe_name("name. ."), "name");
        assert_eq!(safe_name("..."), "_");
        assert_eq!(safe_name(""), "_");
    }
}
