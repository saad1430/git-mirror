//! The sync engine. Runs on a background thread and talks to the window through events.
use crate::config::{load_mirrors, parse_src, Mirror};
use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

const API: &str = "https://api.github.com";
pub const CHECK_INTERVAL: u64 = 30 * 60; // seconds between checks

// ---------- talking to the window ----------

pub enum Event {
    Log(String),
    Busy(bool),
    Progress { label: String, frac: Option<f32> },
    ProgressClear,
    Status { dst: String, text: String },
    NextCheck(Option<chrono::DateTime<chrono::Local>>),
}

pub enum Cmd {
    CheckNow,
}

static UI: OnceLock<(Sender<Event>, Box<dyn Fn() + Send + Sync>)> = OnceLock::new();
static CANCEL: AtomicBool = AtomicBool::new(false);

pub fn emit(e: Event) {
    if let Some((tx, wake)) = UI.get() {
        tx.send(e).ok();
        wake(); // asks the window to redraw
    }
}

pub fn log(s: String) {
    emit(Event::Log(s));
}

macro_rules! logln {
    ($($a:tt)*) => { $crate::sync::log(format!($($a)*)) };
}

/// Asks the running sync to stop after the file it is working on.
pub fn request_stop() {
    CANCEL.store(true, Ordering::SeqCst);
}

fn cancelled() -> bool {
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

type Signature = BTreeMap<String, u64>;

fn signature(rel: &Release) -> Signature {
    rel.assets.iter().map(|a| (a.name.clone(), a.size)).collect()
}

// Same JSON layout as the Python version's larp-state.json, so the file carries over.
#[derive(Serialize, Deserialize, Default)]
struct State {
    #[serde(default)]
    done: BTreeMap<String, Signature>,
}

struct Ctx {
    client: ureq::Agent,
    token: String,
    dir: PathBuf, // folder next to the executable: cache, state, temp files
    src: String,  // source repo path, e.g. "owner/name"
    src_host: Option<String>, // None = GitHub, Some("codeberg.org") = a Forgejo/Gitea server
    dst: String,  // destination repo, must already exist (empty is best)
}

impl Ctx {
    fn slug(repo: &str) -> String {
        repo.replace('/', "__")
    }
    fn state_file(&self) -> PathBuf {
        self.dir.join("state").join(format!("{}.json", Self::slug(&self.dst)))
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
        self.dir.join("git-mirror-tmp")
    }
    fn req(&self, method: &str, url: &str) -> ureq::Request {
        self.client
            .request(method, url)
            .set("Authorization", &format!("Bearer {}", self.token))
            .set("Accept", "application/vnd.github+json")
    }
}

fn load_state(path: &Path) -> State {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_state(path: &Path, state: &State) -> Result<()> {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p)?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(state)?)?;
    fs::rename(&tmp, path)?; // replaces the old file in one step
    Ok(())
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
fn with_retry<T>(mut f: impl FnMut() -> Result<T>) -> Result<T> {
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
                if !retryable || i == TRIES {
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

fn pump(mut r: impl Read) {
    let (mut buf, mut line) = ([0u8; 4096], Vec::new());
    let flush = |line: &mut Vec<u8>| {
        let t = String::from_utf8_lossy(line).trim().to_string();
        if !t.is_empty() {
            logln!("  git: {t}");
        }
        line.clear();
    };
    while let Ok(n) = r.read(&mut buf) {
        if n == 0 {
            break;
        }
        for &b in &buf[..n] {
            if b == b'\n' || b == b'\r' {
                flush(&mut line);
            } else {
                line.push(b);
            }
        }
    }
    flush(&mut line);
}

fn git(args: &[&str], cwd: Option<&Path>) -> Result<()> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(c) = cwd {
        cmd.current_dir(c);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flashing up
    }
    let mut child = cmd.spawn().context("could not run git (is it installed and on PATH?)")?;
    let out = child.stdout.take().expect("piped");
    let err = child.stderr.take().expect("piped");
    let (t1, t2) = (thread::spawn(move || pump(out)), thread::spawn(move || pump(err)));
    let status = child.wait()?;
    t1.join().ok();
    t2.join().ok();
    if !status.success() {
        // never print the args: they can contain the auth header
        bail!("git command failed (details in the log above)");
    }
    Ok(())
}

#[derive(Deserialize)]
struct RepoInfo {
    default_branch: String,
}

fn default_branch(ctx: &Ctx) -> Result<String> {
    let info: RepoInfo = with_retry(|| {
        Ok(ctx.src_get(&ctx.src_api()).timeout(Duration::from_secs(60)).call()?.into_json()?)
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
    let (src, dst) = (&ctx.src, &ctx.dst);
    let src_url = match &ctx.src_host {
        Some(h) => format!("https://{h}/{src}.git"),
        None => format!("https://github.com/{src}.git"),
    };
    let cache = ctx.cache();
    let cache_s = cache.to_string_lossy().to_string();

    if !cache.is_dir() {
        logln!("First run: cloning source repo (one time only)...");
        git(&["clone", "--bare", &src_url, &cache_s], None)?;
    }

    logln!("Fetching updates from source...");
    git(
        &["fetch", &src_url, "--prune", "--force", "+refs/heads/*:refs/heads/*", "+refs/tags/*:refs/tags/*"],
        Some(&cache),
    )?;

    // Token goes in a header, not the URL, so it never shows up in errors
    let auth = STANDARD.encode(format!("x-access-token:{}", ctx.token));
    let hdr = format!("http.https://github.com/.extraheader=AUTHORIZATION: basic {auth}");
    let dst_url = format!("https://github.com/{dst}.git");

    let branch = format!("refs/heads/{}", default_branch(ctx)?);
    for refs in [branch.as_str(), "--tags"] {
        git(&["-c", &hdr, "push", &dst_url, refs], Some(&cache))?;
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
                .into_json()?)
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
            Ok(r) => Ok(Some(r.into_json()?)),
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

fn upload(ctx: &Ctx, rel_id: u64, upload_url: &str, a: &Asset, path: &Path) -> Result<()> {
    let dst = &ctx.dst;
    let cur: Vec<Asset> = ctx
        .req("GET", &format!("{API}/repos/{dst}/releases/{rel_id}/assets"))
        .query("per_page", "100")
        .timeout(Duration::from_secs(60))
        .call()?
        .into_json()?;
    for x in cur.iter().filter(|x| x.name == a.name) {
        if x.state == "uploaded" && x.size == a.size {
            return Ok(()); // an earlier attempt actually succeeded
        }
        logln!("    removing broken partial upload...");
        ctx.req("DELETE", &x.url).timeout(Duration::from_secs(60)).call()?;
    }

    logln!("  uploading {} ({})...", a.name, fmt_size(a.size));
    emit(Event::Progress { label: format!("Uploading {} ({})", a.name, fmt_size(a.size)), frac: None });
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    ctx.req("POST", upload_url)
        .query("name", &a.name)
        .set("Content-Type", a.content_type.as_deref().unwrap_or("application/octet-stream"))
        .set("Content-Length", &len.to_string())
        .timeout(Duration::from_secs(900))
        .send(file)?; // streamed from disk, not loaded into RAM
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
                    .into_json()?)
            })?;
            logln!("  release created");
            r
        }
    };

    let upload_url = new.upload_url.split('{').next().unwrap_or("").to_string();

    for a in &rel.assets {
        if new.assets.iter().any(|h| h.name == a.name && h.state == "uploaded") {
            logln!("  skip {} (already uploaded)", a.name);
            continue;
        }
        let path = workdir.join(&a.name);
        with_retry(|| download(ctx, a, &path))?;
        with_retry(|| upload(ctx, new.id, &upload_url, a, &path))?;
        fs::remove_file(&path).ok();
        logln!("  uploaded {}", a.name);
    }
    logln!("done {tag} ({kind})");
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
        save_state(&ctx.state_file(), state)?; // recorded only after the release fully finishes
    }
    fs::remove_dir_all(&workdir).ok();
    Ok(())
}



// ---------- background worker ----------

fn make_client() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .user_agent("git-mirror")
        .timeout_connect(Duration::from_secs(30))
        .timeout_read(Duration::from_secs(120))
        .timeout_write(Duration::from_secs(120))
        .build()
}

pub fn spawn_worker(
    dir: PathBuf,
    token: Arc<Mutex<String>>,
    rx: Receiver<Cmd>,
    tx: Sender<Event>,
    wake: Box<dyn Fn() + Send + Sync>,
) {
    UI.set((tx, wake)).ok();
    thread::spawn(move || worker_loop(dir, token, rx));
}

fn worker_loop(dir: PathBuf, token: Arc<Mutex<String>>, rx: Receiver<Cmd>) {
    let client = make_client();
    loop {
        sync_all(&client, &dir, &token);
        let next = Instant::now() + Duration::from_secs(CHECK_INTERVAL);
        emit(Event::NextCheck(Some(chrono::Local::now() + chrono::Duration::seconds(CHECK_INTERVAL as i64))));
        while rx.try_recv().is_ok() {} // ignore clicks that arrived mid-sync
        loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Cmd::CheckNow) => break,
                Err(RecvTimeoutError::Timeout) if Instant::now() >= next => break,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        emit(Event::NextCheck(None));
    }
}

fn sync_all(client: &ureq::Agent, dir: &Path, token: &Arc<Mutex<String>>) {
    CANCEL.store(false, Ordering::SeqCst);
    let token = token.lock().map(|t| t.clone()).unwrap_or_default();
    if token.is_empty() {
        logln!("No GitHub token yet. Add one in the Settings tab, then press Check now.");
        return;
    }
    emit(Event::Busy(true));
    match load_mirrors(dir) {
        Err(e) => logln!("Could not read mirrors.json: {e:#}"),
        Ok(mirrors) => {
            if !mirrors.iter().any(|m| m.enabled) {
                logln!("No enabled mirrors. Add or enable one in the Mirrors tab.");
            }
            for m in &mirrors {
                sync_one(client, dir, &token, m);
            }
        }
    }
    emit(Event::ProgressClear);
    emit(Event::Busy(false));
}

fn sync_one(client: &ureq::Agent, dir: &Path, token: &str, m: &Mirror) {
    let status = |text: String| emit(Event::Status { dst: m.dst.clone(), text });
    if !m.enabled {
        status("Disabled".into());
        return;
    }
    if cancelled() {
        status("Skipped (stopped)".into());
        return;
    }
    logln!("\n==================== {} -> {} ====================", m.src, m.dst);
    status("Checking...".into());
    let (src_host, src) = match parse_src(&m.src) {
        Ok(v) => v,
        Err(e) => {
            logln!("Bad source: {e:#}");
            status(format!("Failed: {e}"));
            return;
        }
    };
    let ctx = Ctx {
        client: client.clone(),
        token: token.to_string(),
        dir: dir.to_path_buf(),
        src,
        src_host,
        dst: m.dst.clone(),
    };
    let mut state = load_state(&ctx.state_file());
    match run_cycle(&ctx, &mut state) {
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
}

// ---------- GitHub repo helpers used by the window ----------

fn api_err(e: ureq::Error) -> anyhow::Error {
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
    let me: User = gh(&client, token, "GET", &format!("{API}/user")).call().map_err(api_err)?.into_json()?;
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
        .into_json()?;
    Ok(repo.html_url)
}

#[cfg(test)]
mod tests {
    use super::*;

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