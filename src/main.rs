use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    terminal,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{exit, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const API: &str = "https://api.github.com";
const CHECK_INTERVAL: u64 = 30 * 60; // seconds between checks

static BUSY: AtomicBool = AtomicBool::new(false); // true while git/API work is running
static ASKING: AtomicBool = AtomicBool::new(false); // true while the "stop now?" prompt is open

// ---------- data ----------

#[derive(Deserialize, Clone)]
struct Asset {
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
        self.dir.join("larp-tmp")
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
                println!("  network error ({e}), retrying in {wait}s...");
                thread::sleep(Duration::from_secs(wait));
            }
        }
    }
    unreachable!()
}

// ---------- git ----------

fn git(args: &[&str], cwd: Option<&Path>) -> Result<()> {
    let mut cmd = Command::new("git");
    cmd.args(args).env("GIT_TERMINAL_PROMPT", "0");
    if let Some(c) = cwd {
        cmd.current_dir(c);
    }
    let status = cmd.status().context("could not run git (is it installed and on PATH?)")?;
    if !status.success() {
        // never print the args: they can contain the auth header
        bail!("git command failed (see output above)");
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
        println!("First run: cloning source repo (one time only)...");
        git(&["clone", "--bare", &src_url, &cache_s], None)?;
    }

    println!("Fetching updates from source...");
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
    println!("  downloading {} ({})...", a.name, fmt_size(a.size));
    let link = if ctx.src_host.is_some() { &a.browser_download_url } else { &a.url };
    let resp = ctx
        .src_get(link)
        .set("Accept", "application/octet-stream")
        .call()?;
    let mut resp = resp.into_reader();
    let mut file = File::create(path)?;
    let mut buf = vec![0u8; 1 << 20];
    let (mut got, mut last) = (0u64, -5i64);
    loop {
        let n = resp.read(&mut buf)?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        got += n as u64;
        let pct = if a.size > 0 { (got * 100 / a.size) as i64 } else { 0 };
        if pct >= last + 5 {
            print!("\r    {pct}% ({} / {})", fmt_size(got), fmt_size(a.size));
            io::stdout().flush().ok();
            last = pct;
        }
    }
    if a.size > 0 && got != a.size {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "download ended early").into());
    }
    println!("\r    100% downloaded{}", " ".repeat(30));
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
        println!("    removing broken partial upload...");
        ctx.req("DELETE", &x.url).timeout(Duration::from_secs(60)).call()?;
    }

    println!("  uploading {} ({})...", a.name, fmt_size(a.size));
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
    println!("\n[{tag}] ({kind}, {} assets)", rel.assets.len());

    let new = match get_release(ctx, tag)? {
        Some(r) => {
            println!("  release already exists, checking assets...");
            r
        }
        None => {
            println!("  creating release (tag, notes, flags)...");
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
            println!("  release created");
            r
        }
    };

    let upload_url = new.upload_url.split('{').next().unwrap_or("").to_string();

    for a in &rel.assets {
        if new.assets.iter().any(|h| h.name == a.name && h.state == "uploaded") {
            println!("  skip {} (already uploaded)", a.name);
            continue;
        }
        let path = workdir.join(&a.name);
        with_retry(|| download(ctx, a, &path))?;
        with_retry(|| upload(ctx, new.id, &upload_url, a, &path))?;
        fs::remove_file(&path).ok();
        println!("  uploaded {}", a.name);
    }
    println!("done {tag} ({kind})");
    Ok(())
}

fn run_cycle_inner(ctx: &Ctx, state: &mut State) -> Result<()> {
    check_destination(ctx)?;
    mirror_git(ctx)?;
    println!("\nFetching release list from source...");
    let mut releases: Vec<Release> = list_source_releases(ctx)?.into_iter().filter(|r| !r.draft).collect();
    releases.sort_by_key(|r| chrono::DateTime::parse_from_rfc3339(&r.created_at).map(|d| d.timestamp()).unwrap_or(0)); // oldest first so newest ends up "Latest"

    let pending: Vec<&Release> = releases
        .iter()
        .filter(|r| state.done.get(&r.tag_name) != Some(&signature(r)))
        .collect();
    println!(
        "{} releases on source, {} already synced, {} to process",
        releases.len(),
        releases.len() - pending.len(),
        pending.len()
    );

    let workdir = ctx.workdir();
    fs::remove_dir_all(&workdir).ok(); // leftovers from an interrupted run
    fs::create_dir_all(&workdir)?;
    for (i, rel) in pending.iter().enumerate() {
        print!("\n--- {}/{} ---", i + 1, pending.len());
        copy_release(ctx, rel, &workdir)?;
        state.done.insert(rel.tag_name.clone(), signature(rel));
        save_state(&ctx.state_file(), state)?; // recorded only after the release fully finishes
    }
    fs::remove_dir_all(&workdir).ok();
    Ok(())
}

fn run_cycle(ctx: &Ctx, state: &mut State) -> Result<()> {
    BUSY.store(true, Ordering::SeqCst);
    let r = run_cycle_inner(ctx, state);
    BUSY.store(false, Ordering::SeqCst);
    r
}

// ---------- keyboard / waiting ----------

fn stop() -> ! {
    println!("\nStopped.");
    exit(0)
}

fn is_ctrl_c(k: &KeyEvent) -> bool {
    k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char('c') | KeyCode::Char('C'))
}

/// Waits up to `timeout` for one key press. Raw mode is only on during the poll,
/// so normal printing is never affected.
fn key_press(timeout: Duration) -> Option<KeyEvent> {
    terminal::enable_raw_mode().ok();
    let result = match event::poll(timeout) {
        Ok(true) => match event::read() {
            Ok(Event::Key(k)) if k.kind == KeyEventKind::Press => Some(k),
            _ => None,
        },
        Ok(false) => None,
        Err(_) => {
            thread::sleep(timeout); // no terminal attached: don't spin
            None
        }
    };
    terminal::disable_raw_mode().ok();
    result
}

/// Discards keys typed while a transfer was running.
fn drain_keys() {
    terminal::enable_raw_mode().ok();
    while matches!(event::poll(Duration::ZERO), Ok(true)) {
        let _ = event::read();
    }
    terminal::disable_raw_mode().ok();
}

fn confirm_recheck() -> bool {
    print!("\nCheck for updates now? [Y/n] (declines automatically in 30s): ");
    io::stdout().flush().ok();
    let end = Instant::now() + Duration::from_secs(30);
    let key = loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break None;
        }
        if let Some(k) = key_press(left.min(Duration::from_millis(200))) {
            break Some(k);
        }
    };
    println!();
    match key {
        None => {
            println!("No answer, continuing to wait.");
            false
        }
        Some(k) if is_ctrl_c(&k) => stop(),
        Some(k) if matches!(k.code, KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y')) => true,
        Some(_) => {
            println!("Declined, continuing to wait.");
            false
        }
    }
}

fn wait(seconds: u64) {
    let next = chrono::Local::now() + chrono::Duration::seconds(seconds as i64);
    println!("\nUp to date. Next check at {}. Press Enter to check now, Ctrl+C to stop.", next.format("%H:%M"));
    drain_keys();
    let end = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < end {
        if let Some(k) = key_press(Duration::from_millis(200)) {
            if is_ctrl_c(&k) {
                stop();
            }
            if k.code == KeyCode::Enter {
                if confirm_recheck() {
                    return; // main loop runs a check now
                }
                drain_keys(); // ignore keys pressed during the prompt
            }
        }
    }
}

/// Ctrl+C while idle stops at once; while busy it asks first.
/// A second Ctrl+C while the question is open means "yes, really".
fn install_ctrlc() {
    ctrlc::set_handler(|| {
        if !BUSY.load(Ordering::SeqCst) {
            stop();
        }
        if ASKING.swap(true, Ordering::SeqCst) {
            println!("\nStopped.");
            exit(130);
        }
        println!("\n\nA transfer is in progress.");
        print!("Stop now? A partial upload gets cleaned up next run. [y/N]: ");
        io::stdout().flush().ok();
        thread::spawn(|| {
            let mut s = String::new();
            io::stdin().read_line(&mut s).ok();
            if matches!(s.trim().to_lowercase().as_str(), "y" | "yes") {
                println!("Stopped.");
                exit(0);
            }
            println!("Continuing...\n");
            ASKING.store(false, Ordering::SeqCst);
        });
    })
    .expect("could not install Ctrl+C handler");
}

// ---------- main ----------

fn main() -> Result<()> {
    let mut token = std::env::var("GITHUB_TOKEN").unwrap_or_default().trim().to_string();
    if token.is_empty() {
        println!("GITHUB_TOKEN is not set.");
        println!("Create a token at https://github.com/settings/tokens with 'repo' and 'workflow' scopes.");
        token = rpassword::prompt_password("Paste your token here (input is hidden): ")?.trim().to_string();
        if token.is_empty() {
            bail!("No token provided, exiting.");
        }
    }

    let dir = std::env::current_exe()?.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    let client = ureq::AgentBuilder::new()
        .user_agent("larp-mirror")
        .timeout_connect(Duration::from_secs(30))
        .timeout_read(Duration::from_secs(120))
        .timeout_write(Duration::from_secs(120))
        .build();
    install_ctrlc();
    loop {
        // Re-read the config every cycle, so you can add a mirror without restarting
        match load_mirrors(&dir) {
            Err(e) => println!("\nCould not read mirrors.json: {e:#}"),
            Ok(mirrors) => {
                for m in mirrors {
                    println!("\n==================== {} -> {} ====================", m.src, m.dst);
                    let (src_host, src) = parse_src(&m.src)?;
                    let ctx = Ctx {
                        client: client.clone(),
                        token: token.clone(),
                        dir: dir.clone(),
                        src,
                        src_host,
                        dst: m.dst,
                    };
                    migrate_legacy_state(&ctx);
                    let mut state = load_state(&ctx.state_file());
                    if let Err(e) = run_cycle(&ctx, &mut state) {
                        println!("\nFailed for {}: {e:#}", ctx.src);
                        println!("Other mirrors continue; this one retries on the next check.");
                    }
                }
            }
        }
        wait(CHECK_INTERVAL);
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct Mirror {
    src: String,
    dst: String,
}

/// Accepts "owner/name" (GitHub) or a full URL like "https://codeberg.org/owner/name" (Forgejo/Gitea).
fn parse_src(src: &str) -> Result<(Option<String>, String)> {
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

/// mirrors.json lives next to the executable. It is created with defaults on first run.
fn load_mirrors(dir: &Path) -> Result<Vec<Mirror>> {
    let path = dir.join("mirrors.json");
    if !path.exists() {
        let defaults = vec![
            Mirror { src: "larpcity/larp".into(), dst: "xbox-series/larp-mirror".into() },
            Mirror { src: "skuza-oss/vodka".into(), dst: "xbox-series/vodka-mirror".into() },
        ];
        fs::write(&path, serde_json::to_string_pretty(&defaults)?)?;
        println!("Created {} with the default mirrors.", path.display());
        return Ok(defaults);
    }
    let list: Vec<Mirror> = serde_json::from_str(&fs::read_to_string(&path)?)?;
    for m in &list {
        parse_src(&m.src)?;
        if m.dst.matches('/').count() != 1 {
            bail!("destination must look like \"owner/name\": {}", m.dst);
        }
    }
    Ok(list)
}

/// Picks up the old single-repo larp-state.json so already-synced releases aren't re-checked.
fn migrate_legacy_state(ctx: &Ctx) {
    let old = ctx.dir.join("larp-state.json");
    if ctx.dst == "xbox-series/larp-mirror" && old.exists() && !ctx.state_file().exists() {
        if let Some(p) = ctx.state_file().parent() {
            fs::create_dir_all(p).ok();
        }
        fs::rename(&old, ctx.state_file()).ok();
    }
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
        let a: Asset = serde_json::from_str(r#"{"id":1,"name":"f.zip","size":5,"browser_download_url":"https://h/f.zip","uuid":"x"}"#).unwrap();
        assert_eq!(a.browser_download_url, "https://h/f.zip");
    }

    #[test]
    fn parses_sources() {
        assert_eq!(parse_src("owner/name").unwrap(), (None, "owner/name".to_string()));
        assert_eq!(
            parse_src("https://git.gtahub.st/a/b.git/").unwrap(),
            (Some("git.gtahub.st".to_string()), "a/b".to_string())
        );
        assert_eq!(parse_src("https://github.com/a/b").unwrap(), (None, "a/b".to_string()));
    }
}