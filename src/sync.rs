//! The sync engine. Runs on a background thread and talks to the window through events.
use crate::config::{parse_src, Mirror};
use crate::stats;
use crate::store::{Run, Signature, Store};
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
    /// A check finished and its numbers were saved.
    RunFinished,
}

pub enum Cmd {
    CheckNow,
    /// Check just this mirror (by destination), even while another check is running.
    CheckOne(String),
}

// The window can close and open again. The worker stays up; this slot is replaced each time.
static UI: Mutex<Option<(Sender<Event>, Arc<dyn Fn() + Send + Sync>)>> = Mutex::new(None);
static WORKER: OnceLock<Sender<Cmd>> = OnceLock::new();
static TOKEN: OnceLock<Arc<Mutex<String>>> = OnceLock::new();
/// Set once the user picks a token, so a reopened window does not replace it with the saved one.
static TOKEN_CHOSEN: AtomicBool = AtomicBool::new(false);
static CANCEL: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);

#[cfg_attr(not(windows), allow(dead_code))]
pub fn is_busy() -> bool {
    BUSY.load(Ordering::SeqCst)
}
static LOG_FILE: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn emit(e: Event) {
    if let Event::Busy(b) = &e {
        BUSY.store(*b, Ordering::SeqCst);
    }
    let wake = {
        let Ok(mut ui) = UI.lock() else { return };
        let Some((tx, wake)) = ui.as_ref() else { return };
        if tx.send(e).is_err() {
            *ui = None; // the window is gone; don't keep its context alive
            return;
        }
        Arc::clone(wake)
    };
    wake(); // asks the window to redraw
}

/// The token the worker reads. Everyone shares one value, so a change in the window is visible
/// to a worker the service already started. A later non-empty token replaces an earlier one
/// until the user picks a token; an empty value does not clear a token already loaded.
pub fn shared_token(initial: String) -> Arc<Mutex<String>> {
    let token = TOKEN.get_or_init(|| Arc::new(Mutex::new(String::new()))).clone();
    if let Ok(mut current) = token.lock() {
        adopt_token(&mut current, &initial, TOKEN_CHOSEN.load(Ordering::SeqCst));
    }
    token
}

/// The window's "Use this token" owns the value from here on.
pub fn token_chosen() {
    TOKEN_CHOSEN.store(true, Ordering::SeqCst);
}

fn adopt_token(current: &mut String, initial: &str, chosen: bool) {
    if chosen || initial.is_empty() || *current == initial {
        return;
    }
    *current = initial.to_string();
}

/// Points worker events at the current window. Replaces whatever window was attached before.
pub fn attach_ui(tx: Sender<Event>, wake: Box<dyn Fn() + Send + Sync>) {
    if let Ok(mut ui) = UI.lock() {
        *ui = Some((tx, Arc::from(wake)));
    }
}

/// Starts the checker if it isn't running. The same command sender is shared afterwards,
/// including when the Android service starts it before the window exists.
pub fn ensure_worker(dir: PathBuf, store: Store, token: Arc<Mutex<String>>) -> Sender<Cmd> {
    WORKER
        .get_or_init(|| {
            let (tx, rx) = std::sync::mpsc::channel();
            thread::spawn(move || worker_loop(dir, store, token, rx));
            tx
        })
        .clone()
}

pub fn log(s: String) {
    if let Some(path) = LOG_FILE.lock().ok().and_then(|g| g.clone()) {
        append_log(&path, &s);
    }
    emit(Event::Log(s));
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

fn signature(rel: &Release) -> Signature {
    rel.assets.iter().map(|a| (a.name.clone(), a.size)).collect()
}

struct State {
    done: BTreeMap<String, Signature>,
}

pub(crate) struct Ctx {
    pub(crate) client: ureq::Agent,
    pub(crate) token: String,
    pub(crate) dir: PathBuf, // folder next to the executable: cache, state, temp files
    pub(crate) src: String,  // source repo path, e.g. "owner/name"
    pub(crate) src_host: Option<String>, // None = GitHub, Some("codeberg.org") = a Forgejo/Gitea server
    pub(crate) dst: String,  // destination repo, must already exist (empty is best)
    pub(crate) store: Store,
    pub(crate) keep_files: bool,
    pub(crate) issues: bool,
    pub(crate) downloads_root: PathBuf,
}

impl Ctx {
    fn slug(repo: &str) -> String {
        repo.replace('/', "__")
    }
    fn cache(&self) -> PathBuf {
        let name = match &self.src_host {
            Some(h) => format!("{h}__{}", Self::slug(&self.src)),
            None => Self::slug(&self.src),
        };
        self.dir.join("cache").join(format!("{name}.git"))
    }
    /// GET against the source. Forgejo sources never receive the GitHub token.
    fn src_get(&self, url: &str) -> ureq::Request {
        match self.src_host {
            Some(_) => self.client.get(url).set("Accept", "application/json"),
            None => self.req("GET", url),
        }
    }
    fn src_api(&self) -> String {
        match &self.src_host {
            Some(h) => format!("https://{h}/api/v1/repos/{}", self.src),
            None => format!("{API}/repos/{}", self.src),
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

/// Makes a release tag or asset name safe to use as a file or folder name.
fn safe_name(s: &str) -> String {
    let cleaned: String = s.chars().map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let cleaned = cleaned.trim().trim_matches('.').to_string();
    if cleaned.is_empty() { "_".into() } else { cleaned }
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

fn default_branch(ctx: &Ctx) -> Result<String> {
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

fn mirror_git(ctx: &Ctx) -> Result<()> {
    let src = &ctx.src;
    let src_url = match &ctx.src_host {
        Some(h) => format!("https://{h}/{src}.git"),
        None => format!("https://github.com/{src}.git"),
    };
    let cache = ctx.cache();
    let first = !cache.join("HEAD").exists();
    logln!("{}", if first { "Getting the source repo (the first time takes longest)..." } else { "Checking the source repo for updates..." });
    // The token only ever goes to GitHub, never to another server
    let src_token = ctx.src_host.is_none().then(|| ctx.token.clone());
    crate::gitops::fetch_source(&cache, &src_url, src_token)?;

    let branch = default_branch(ctx)?;
    logln!("Sending to {} ...", ctx.dst);
    crate::gitops::push_destination(&cache, &format!("https://github.com/{}.git", ctx.dst), &ctx.token, &branch)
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

fn download(ctx: &Ctx, a: &Asset, path: &Path) -> Result<()> {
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
                label: format!("Downloading {} ({} / {})", a.name, fmt_size(got), fmt_size(a.size)),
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
    name: String,
}

impl<R: Read> Read for ProgressReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped by user"));
        }
        let n = self.inner.read(buf)?;
        self.sent += n as u64;
        stats::add_up(n as u64);
        let pct = if self.total > 0 { (self.sent * 100 / self.total) as i64 } else { 0 };
        if pct != self.last {
            self.last = pct;
            emit(Event::Progress {
                label: format!("Uploading {} ({} / {})", self.name, fmt_size(self.sent), fmt_size(self.total)),
                frac: Some(pct as f32 / 100.0),
            });
        }
        Ok(n)
    }
}

fn upload(ctx: &Ctx, rel_id: u64, upload_url: &str, a: &Asset, path: &Path) -> Result<()> {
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
    emit(Event::Progress { label: format!("Uploading {} (starting...)", a.name), frac: Some(0.0) });
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    ctx.req("POST", upload_url)
        .query("name", &a.name)
        .set("Content-Type", a.content_type.as_deref().unwrap_or("application/octet-stream"))
        .set("Content-Length", &len.to_string())
        .timeout(Duration::from_secs(900))
        .send(ProgressReader { inner: file, sent: 0, total: len, last: -1, name: a.name.clone() })?; // streamed from disk, not loaded into RAM
    emit(Event::ProgressClear);
    Ok(())
}

fn copy_release(ctx: &Ctx, rel: &Release, workdir: &Path) -> Result<()> {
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
        if new.assets.iter().any(|h| h.name == a.name && h.state == "uploaded") {
            logln!("  skip {} (already uploaded)", a.name);
            continue;
        }
        let path = match &keep_dir {
            Some(d) => d.join(safe_name(&a.name)),
            None => workdir.join(safe_name(&a.name)),
        };
        let on_disk = fs::metadata(&path).map(|m| m.len() == a.size && a.size > 0).unwrap_or(false);
        if keep_dir.is_some() && on_disk {
            logln!("  using the copy already on this PC: {}", a.name);
        } else {
            with_retry(|| download(ctx, a, &path))?;
        }
        with_retry(|| upload(ctx, new.id, &upload_url, a, &path))?;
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

fn run_cycle(ctx: &Ctx, state: &mut State) -> Result<()> {
    check_destination(ctx)?;
    mirror_git(ctx)?;
    logln!("\nFetching release list from source...");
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
        copy_release(ctx, rel, &workdir)?;
        state.done.insert(rel.tag_name.clone(), signature(rel));
        ctx.store.mark_done(&ctx.dst, &rel.tag_name, &signature(rel))?; // remembered only after the release fully finished
    }
    fs::remove_dir_all(&workdir).ok();
    if ctx.issues {
        crate::issues::sync_issues(ctx)?;
    }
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

fn worker_loop(dir: PathBuf, store: Store, token: Arc<Mutex<String>>, rx: Receiver<Cmd>) {
    let client = make_client();
    let mut kind = "startup";
    loop {
        if kind == "manual" {
            sync_all(&client, &dir, &store, &token, &rx, None, kind);
        } else {
            run_due(&client, &dir, &store, &token, &rx, kind);
        }
        let finished = Instant::now();
        let mut secs = store.load_settings().check_minutes as u64 * 60;
        let mut next = finished + Duration::from_secs(secs);
        let announce = |next: Instant| {
            let left = next.saturating_duration_since(Instant::now());
            emit(Event::NextCheck(Some(chrono::Local::now() + chrono::Duration::seconds(left.as_secs() as i64))));
        };
        announce(next);
        while rx.try_recv().is_ok() {} // ignore clicks that arrived mid-sync
        let mut ticks = 0u32;
        loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Cmd::CheckNow) => {
                    kind = "manual";
                    break;
                }
                Ok(Cmd::CheckOne(dst)) => {
                    // Just this one; the schedule for the full check stays as it was
                    sync_all(&client, &dir, &store, &token, &rx, Some(&dst), "single");
                    while rx.try_recv().is_ok() {}
                    announce(next);
                }
                Err(RecvTimeoutError::Timeout) => {
                    ticks += 1;
                    // Pick up a changed interval without waiting for the old one to run out
                    if ticks % 4 == 0 {
                        let now_secs = store.load_settings().check_minutes as u64 * 60;
                        if now_secs != secs {
                            secs = now_secs;
                            next = finished + Duration::from_secs(secs);
                            announce(next);
                        }
                    }
                    if Instant::now() >= next {
                        kind = "scheduled";
                        break;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        emit(Event::NextCheck(None));
    }
}

/// Runs one round. `only` limits it to a single mirror. While it runs, "check this one" requests
/// from the window jump to the front of the queue and run as soon as the current mirror is done.
fn sync_all(client: &ureq::Agent, dir: &Path, store: &Store, token: &Arc<Mutex<String>>, rx: &Receiver<Cmd>, only: Option<&str>, kind: &str) {
    CANCEL.store(false, Ordering::SeqCst);
    let token = token.lock().map(|t| t.clone()).unwrap_or_default();
    if token.is_empty() {
        logln!("No GitHub token yet. Add one in the Settings tab, then press Check now.");
        return;
    }
    emit(Event::Busy(true));
    let (t0, started, before) = (Instant::now(), chrono::Local::now(), stats::snapshot());
    let mut checked = 0i64;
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
            loop {
                while let Ok(cmd) = rx.try_recv() {
                    if let Cmd::CheckOne(d) = cmd {
                        if let Some(m) = mirrors.iter().find(|m| m.dst == d) {
                            logln!("Check requested for {d}: it runs next.");
                            queue.retain(|q| q.dst != d);
                            queue.push_front(m.clone());
                            forced.insert(d);
                        }
                    }
                }
                let Some(m) = queue.pop_front() else { break };
                if sync_one(client, dir, store, &token, &m, forced.contains(&m.dst)) {
                    checked += 1;
                }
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
    emit(Event::Busy(false));
}

/// A check that was due but skipped because the connection is metered.
fn record_skip(dir: &Path, store: &Store) {
    let run = Run { started: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(), kind: "skipped (metered)".into(), ..Default::default() };
    store.add_run(&run).ok();
    stats::write_files(dir, store, &run);
    emit(Event::RunFinished);
}

/// Scheduled and startup checks respect the "skip on metered connections" setting.
fn run_due(client: &ureq::Agent, dir: &Path, store: &Store, token: &Arc<Mutex<String>>, rx: &Receiver<Cmd>, kind: &str) {
    if store.load_settings().skip_metered && crate::metered::is_metered() {
        logln!("Skipped this check: the connection is metered. (You can change this in Settings.)");
        record_skip(dir, store);
        return;
    }
    sync_all(client, dir, store, token, rx, None, kind);
}

fn sync_one(client: &ureq::Agent, dir: &Path, store: &Store, token: &str, m: &Mirror, force: bool) -> bool {
    let status = |text: String| emit(Event::Status { dst: m.dst.clone(), text });
    if !m.enabled && !force {
        status("Off".into());
        return false;
    }
    emit(Event::Current(Some(m.dst.clone())));
    if cancelled() {
        status("Skipped (stopped)".into());
        return false;
    }
    logln!("\n==================== {} -> {} ====================", m.src, m.dst);
    status("Checking...".into());
    let (src_host, src) = match parse_src(&m.src) {
        Ok(v) => v,
        Err(e) => {
            logln!("Bad source: {e:#}");
            status(format!("Failed: {e}"));
            stats::ERRORS.fetch_add(1, Ordering::Relaxed);
            return true;
        }
    };
    let settings = store.load_settings();
    let before = stats::snapshot();
    let ctx = Ctx {
        client: client.clone(),
        token: token.to_string(),
        dir: dir.to_path_buf(),
        src,
        src_host,
        dst: m.dst.clone(),
        store: store.clone(),
        keep_files: m.keep_files,
        issues: m.issues,
        downloads_root: downloads_root(dir, &settings),
    };
    let mut state = match store.load_done(&ctx.dst) {
        Ok(done) => State { done },
        Err(e) => {
            logln!("Could not read sync history: {e:#}");
            status(format!("Failed: {e}"));
            stats::ERRORS.fetch_add(1, Ordering::Relaxed);
            return true;
        }
    };
    let outcome = run_cycle(&ctx, &mut state);
    let used = stats::snapshot().since(&before);
    let ok = outcome.is_ok();
    if !ok {
        stats::ERRORS.fetch_add(1, Ordering::Relaxed);
    }
    store.add_mirror_usage(&m.dst, used.releases as i64, used.down as i64, used.up as i64, ok).ok();
    match outcome {
        Ok(()) => status(format!("Up to date (checked {})", chrono::Local::now().format("%H:%M"))),
        Err(e) if cancelled() => {
            logln!("Stopped: {e:#}");
            status("Stopped".into());
        }
        Err(e) => {
            logln!("Failed for {}: {e:#}", ctx.src);
            logln!("Other mirrors continue; this one retries on the next check.");
            status(format!("Failed: {e:#}"));
        }
    }
    true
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
        .map_err(api_err)?
        .json_counted()?;
    Ok(repo.html_url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_token_replaces_the_one_the_service_loaded() {
        let mut current = String::from("from-service");
        adopt_token(&mut current, "from-window", false);
        assert_eq!(current, "from-window");
        adopt_token(&mut current, "", false); // a failed load must not wipe it
        assert_eq!(current, "from-window");
        adopt_token(&mut current, "saved-again", true); // the user already picked one
        assert_eq!(current, "from-window");
        let mut empty = String::new();
        adopt_token(&mut empty, "from-window", false);
        assert_eq!(empty, "from-window");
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
}
