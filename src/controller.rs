//! Runs Git-Mirror without the desktop window. The Android app's screens call [`call`] with a method
//! name and JSON arguments, and get JSON back: `{"ok":true,"value":...}` or `{"ok":false,"error":"..."}`.
use crate::account;
use crate::config::{self, parse_src, validate_dst, Mirror};
use crate::stats::{self, fmt_bytes, fmt_duration, Snapshot};
use crate::store::{self, Scope, Settings, Store};
use crate::sync::{self, Cmd, CmdSender, Event};
use crate::timefmt::parse_stored;
use crate::{cache, live, selfquit, update};
use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const MAX_LOG_LINES: usize = 3000;

struct Controller {
    data_dir: PathBuf,
    store: Store,
    token: Arc<Mutex<String>>,
    cmd_tx: Mutex<CmdSender>,
    shared: Arc<Mutex<Shared>>,
}

#[derive(Default)]
struct Shared {
    log: VecDeque<String>,
    /// Number of lines dropped from the front, so line numbers stay stable for the reader.
    log_start: u64,
    status: HashMap<String, String>,
    busy: bool,
    current: Option<String>,
    progress: Option<(String, Option<f32>)>,
    next_check: Option<chrono::DateTime<chrono::Local>>,
    metered: bool,
    /// "none" (no token), "checking", "ok" or "bad".
    account: &'static str,
    login: Option<String>,
    account_message: Option<String>,
    /// "idle", "starting" (asking GitHub for a code) or "waiting" (the user enters the code on github.com).
    sign_in: &'static str,
    sign_in_code: Option<String>,
    sign_in_uri: Option<String>,
    sign_in_error: Option<String>,
    creating: bool,
    notice: Option<(u64, String)>,
    /// The newest failure notification for the app to show: (number, title, details).
    failure: Option<(u64, String, String)>,
    base: Snapshot,
    update: Option<update::Release>,
    update_checking: bool,
    update_error: Option<String>,
    update_checked: Option<String>,
}

static CONTROLLER: OnceLock<Controller> = OnceLock::new();
/// Rings when something changed that the Android notification shows, so its service doesn't have to keep asking.
static CHANGED: crate::bell::Bell = crate::bell::Bell::new();
static NOTICE_ID: AtomicU64 = AtomicU64::new(0);
static SIGN_IN_CANCEL: AtomicBool = AtomicBool::new(false);

/// Where the database lives. On Android it sits in `state/` so the data folder is tidy (downloads, logs, cache,
/// state, stats, backup); an older database in the folder's top level is moved there once. Desktop keeps it at
/// the top level, which is also what "portable mode" looks for.
fn db_path(data_dir: &std::path::Path) -> PathBuf {
    if !cfg!(target_os = "android") {
        return data_dir.join("git-mirror.db");
    }
    let state = data_dir.join("state");
    let new = state.join("git-mirror.db");
    let old = data_dir.join("git-mirror.db");
    if !new.exists() && old.exists() && std::fs::create_dir_all(&state).is_ok() {
        for ext in ["", "-journal", "-wal", "-shm"] {
            let from = data_dir.join(format!("git-mirror.db{ext}"));
            if from.exists() {
                std::fs::rename(&from, state.join(format!("git-mirror.db{ext}"))).ok();
            }
        }
    }
    std::fs::create_dir_all(&state).ok();
    new
}

/// Starts the engine once per process. Calling it again does nothing.
pub fn start(data_dir: PathBuf) -> Result<()> {
    start_with(data_dir, config::initial_token())
}

fn start_with(data_dir: PathBuf, initial: String) -> Result<()> {
    if CONTROLLER.get().is_some() {
        return Ok(());
    }
    stats::mark_started();
    let store = Store::open(db_path(&data_dir)).context("could not open the database")?;
    let settings = store.load_settings();
    if settings.log_to_file {
        sync::set_log_file(Some(data_dir.join("logs").join("git-mirror.log")));
    }

    let shared = Arc::new(Mutex::new(Shared {
        busy: sync::is_busy(),
        metered: sync::is_metered_now(),
        account: "none",
        sign_in: "idle",
        base: stats::snapshot(),
        ..Default::default()
    }));
    let (ev_tx, ev_rx) = channel::<Event>();
    sync::attach_ui(ev_tx, Box::new(|| {}));
    let events = shared.clone();
    std::thread::spawn(move || {
        while let Ok(e) = ev_rx.recv() {
            if let Event::TokenReceived(t) = &e {
                verify_in_background(t.clone()); // takes the lock itself
            }
            let shown = matches!(e, Event::Busy(_) | Event::NextCheck(_) | Event::Failed(..));
            if let Ok(mut s) = events.lock() {
                apply_event(&mut s, e);
            }
            if shown {
                CHANGED.ring();
            }
        }
    });

    let engine = sync::start_engine(data_dir.clone(), store.clone(), initial.clone());
    let controller = Controller {
        data_dir,
        store,
        token: engine.token.clone(),
        cmd_tx: Mutex::new(engine.cmd_tx.clone()),
        shared,
    };
    if CONTROLLER.set(controller).is_err() {
        return Ok(()); // another thread won the race; its engine is the one running
    }
    crate::metered::watch();
    if let Ok(c) = ctl() {
        crate::lan::start(c.store.clone(), engine);
    }
    if !initial.is_empty() {
        verify_in_background(initial);
    }
    update::watch(|| ctl().map(|c| c.store.load_settings().update_hours).unwrap_or(24), || {
        match ctl().map(|c| c.store.load_settings().update_check) {
            Ok(true) => check_for_update(false),
            _ => update::Looked::Off,
        }
    });
    Ok(())
}

/// Looks for a newer Git-Mirror. A manual check always reports its result; the daily one only speaks up
/// about a version it hasn't mentioned before.
fn check_for_update(manual: bool) -> update::Looked {
    let Ok(c) = ctl() else { return update::Looked::Failed };
    let include_pre = c.store.load_settings().update_prerelease;
    let already = with_shared(|s| std::mem::replace(&mut s.update_checking, true)).unwrap_or(true);
    if already {
        return update::Looked::Done;
    }
    let result = update::check(include_pre);
    let looked = if result.is_ok() { update::Looked::Done } else { update::Looked::Failed };
    let mut message = None;
    with_shared(|s| {
        s.update_checking = false;
        s.update_checked = Some(chrono::Local::now().format("%H:%M").to_string());
        match result {
            Ok(found) => {
                let is_new = found.as_ref().map(|r| r.version.clone()) != s.update.as_ref().map(|r| r.version.clone());
                message = match &found {
                    Some(r) if manual || is_new => Some(format!("Git-Mirror {} is available. See Settings to download it.", r.version)),
                    None if manual => Some(format!("You have the newest version ({}).", update::CURRENT)),
                    _ => None,
                };
                s.update = found;
                s.update_error = None;
            }
            Err(e) => {
                if manual {
                    message = Some(format!("Could not check for updates: {e:#}"));
                }
                s.update_error = Some(format!("{e:#}"));
            }
        }
    })
    .ok();
    if let Some(m) = message {
        notify(m);
    }
    CHANGED.ring();
    looked
}

fn apply_event(s: &mut Shared, e: Event) {
    match e {
        Event::Log(text) => {
            s.log.extend(text.split('\n').map(str::to_string));
            while s.log.len() > MAX_LOG_LINES {
                s.log.pop_front();
                s.log_start += 1;
            }
        }
        Event::Busy(b) => s.busy = b,
        Event::Current(c) => s.current = c,
        Event::Failed(title, text) => s.failure = Some((NOTICE_ID.fetch_add(1, Ordering::SeqCst) + 1, title, text)),
        Event::RunFinished => s.base = stats::snapshot(),
        Event::Metered(m) => s.metered = m,
        Event::Progress { label, frac } => s.progress = Some((label, frac)),
        Event::ProgressClear => s.progress = None,
        Event::Status { dst, text } => {
            s.status.insert(dst, text);
        }
        Event::NextCheck(t) => s.next_check = t,
        Event::TokenReceived(_) => {} // handled where events are received
        Event::MirrorsChanged => {} // the screens read the list again anyway
    }
}

fn ctl() -> Result<&'static Controller> {
    CONTROLLER.get().ok_or_else(|| anyhow!("Git-Mirror has not started yet"))
}

fn with_shared<R>(f: impl FnOnce(&mut Shared) -> R) -> Result<R> {
    let c = ctl()?;
    let mut g = c.shared.lock().map_err(|_| anyhow!("internal state is unavailable"))?;
    Ok(f(&mut g))
}

fn notify(text: impl Into<String>) {
    let id = NOTICE_ID.fetch_add(1, Ordering::SeqCst) + 1;
    with_shared(|s| s.notice = Some((id, text.into()))).ok();
}

fn token_value() -> String {
    ctl().ok().and_then(|c| c.token.lock().ok().map(|t| t.clone())).unwrap_or_default()
}

fn send(cmd: Cmd) -> Result<()> {
    let c = ctl()?;
    c.cmd_tx.lock().map_err(|_| anyhow!("the engine is unavailable"))?.send(cmd).map_err(|_| anyhow!("the engine has stopped"))
}

fn verify_in_background(token: String) {
    with_shared(|s| {
        s.account = "checking";
        s.account_message = None;
    })
    .ok();
    std::thread::spawn(move || {
        let result = account::verify_token(&token);
        with_shared(|s| match result {
            Ok((login, msg)) => {
                s.account = "ok";
                s.login = Some(login);
                s.account_message = Some(msg);
            }
            Err(msg) => {
                s.account = "bad";
                s.account_message = Some(msg);
            }
        })
        .ok();
    });
}

/// Puts a token to use: in memory for the engine, saved for next time, checked with GitHub, then a check runs.
fn use_token(token: String) -> Result<()> {
    let token = token.trim().to_string();
    if token.is_empty() {
        return Err(anyhow!("The token is empty."));
    }
    let c = ctl()?;
    if let Ok(mut g) = c.token.lock() {
        *g = token.clone();
    }
    if let Err(e) = config::save_token(&token) {
        notify(format!("The token works for now but could not be saved: {e}"));
    }
    verify_in_background(token);
    send(Cmd::CheckNow).ok();
    Ok(())
}

// ---------- the entry point used by the Android app ----------

/// Runs one request from the app. Never panics across the language boundary.
pub fn call(method: &str, args: &str) -> String {
    let result = std::panic::catch_unwind(|| {
        let args: Value = if args.trim().is_empty() { json!({}) } else { serde_json::from_str(args).unwrap_or(json!({})) };
        dispatch(method, &args)
    });
    let out = match result {
        Ok(Ok(value)) => json!({ "ok": true, "value": value }),
        Ok(Err(e)) => json!({ "ok": false, "error": format!("{e:#}") }),
        Err(_) => json!({ "ok": false, "error": "Something went wrong inside Git-Mirror." }),
    };
    out.to_string()
}

fn str_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key].as_str().ok_or_else(|| anyhow!("missing \"{key}\""))
}

fn dispatch(method: &str, args: &Value) -> Result<Value> {
    let c = ctl()?;
    match method {
        // "view": for the screens, which also show a check that runs on a connected device
        "state" => {
            if args["view"] == true {
                live::watching();
            }
            state(args["view"] == true)
        }
        // Blocks until something changed since the answer "seen", or for "secs" seconds
        "wait_change" => {
            let mut seen = args["seen"].as_u64().unwrap_or(0);
            CHANGED.wait(&mut seen, std::time::Duration::from_secs(args["secs"].as_u64().unwrap_or(60)));
            Ok(seen.into())
        }
        // The phone woke up for a check: look at the clock now. Also ends a "wait_change".
        "wake" => {
            sync::wake();
            CHANGED.ring();
            Ok(Value::Null)
        }
        "log" => log_since(args["from"].as_u64().unwrap_or(0)),
        "clear_log" => {
            with_shared(|s| {
                s.log_start += s.log.len() as u64;
                s.log.clear();
            })?;
            Ok(Value::Null)
        }
        "check_now" => check(Cmd::CheckNow, args),
        "check_one" => check(Cmd::CheckOne(str_arg(args, "dst")?.to_string()), args),
        "stop" => {
            live::stop_everywhere();
            Ok(Value::Null)
        }
        // A check on a connected device, by its id
        "check_on" => {
            let scope = parts(args).unwrap_or(Scope::ALL);
            live::check_on(str_arg(args, "id")?, args["dst"].as_str(), scope)?;
            Ok(Value::Null)
        }
        "set_enabled" => {
            c.store.set_enabled(str_arg(args, "dst")?, args["on"].as_bool().unwrap_or(true))?;
            Ok(Value::Null)
        }
        "set_issues" => {
            let on = args["on"].as_bool().unwrap_or(false);
            c.store.set_issues(str_arg(args, "dst")?, on)?;
            if on {
                notify("Issues and pull requests are copied slowly (at most 20 a minute and 300 an hour, comments included) so GitHub doesn't block your account. Big repos take several checks; each one carries on where the last stopped.");
            }
            Ok(Value::Null)
        }
        "move" => {
            c.store.move_mirror(str_arg(args, "dst")?, args["delta"].as_i64().unwrap_or(0).clamp(-1, 1) as i32)?;
            Ok(Value::Null)
        }
        "reorder" => {
            let order: Vec<String> = args["order"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
            c.store.set_order(&order)?;
            Ok(Value::Null)
        }
        "add_mirror" => add_mirror(args),
        "set_source" => {
            let dst = str_arg(args, "dst")?;
            if with_shared(|s| s.busy && s.current.as_deref() == Some(dst))? {
                return Err(anyhow!("{dst} is being checked right now. Stop the check or wait for it to finish."));
            }
            c.store.set_source(dst, str_arg(args, "src")?)?;
            with_shared(|s| s.status.remove(dst))?;
            Ok(Value::Null)
        }
        // The destination holds different code. Three ways out: this one, "new_dst", or "set_enabled" off
        "replace_dst" => {
            let dst = str_arg(args, "dst")?;
            if !c.store.list_mirrors()?.iter().any(|m| m.dst == dst) {
                return Err(anyhow!("There is no mirror into {dst}."));
            }
            check(Cmd::Replace(dst.to_string()), args)
        }
        "new_dst" => new_destination(args),
        "remove" => {
            let dst = str_arg(args, "dst")?;
            c.store.remove_mirror(dst, args["forget"].as_bool().unwrap_or(false))?;
            with_shared(|s| s.status.remove(dst))?;
            Ok(Value::Null)
        }
        "remove_many" => {
            let dsts: Vec<String> = args["dsts"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
            if dsts.is_empty() {
                return Err(anyhow!("Pick at least one mirror to remove."));
            }
            let removed = c.store.remove_mirrors(&dsts, args["forget"].as_bool().unwrap_or(false))?;
            with_shared(|s| {
                for d in &dsts {
                    s.status.remove(d);
                }
            })?;
            Ok(json!({ "removed": removed }))
        }
        "cache_size" => {
            let s = cache::sizes(&c.data_dir, &c.store)?;
            let part = |n: u64| json!({ "bytes": n, "text": fmt_bytes(n) });
            Ok(json!({ "all": part(s.all), "removed": part(s.removed), "off": part(s.off) }))
        }
        // "which": "all", "removed" (mirrors that are gone from the list) or "off"
        "clear_cache" => {
            let done = cache::clear(&c.data_dir, &c.store, serde_json::from_value(args["which"].clone())?)?;
            Ok(json!({ "text": done.message() }))
        }
        "use_token" => {
            use_token(str_arg(args, "token")?.to_string())?;
            Ok(Value::Null)
        }
        "sign_in" => {
            sign_in()?;
            Ok(Value::Null)
        }
        "cancel_sign_in" => {
            SIGN_IN_CANCEL.store(true, Ordering::SeqCst);
            with_shared(|s| {
                s.sign_in = "idle";
                s.sign_in_code = None;
                s.sign_in_uri = None;
            })?;
            Ok(Value::Null)
        }
        "sign_out" => {
            crate::lan::signed_out()?; // before the token goes, or a sync could bring it straight back
            if let Ok(mut g) = c.token.lock() {
                g.clear();
            }
            config::forget_token().map_err(|e| anyhow!(e))?;
            with_shared(|s| {
                s.account = "none";
                s.login = None;
                s.account_message = None;
            })?;
            Ok(Value::Null)
        }
        "settings" => Ok(serde_json::to_value(c.store.load_settings())?),
        "save_settings" => save_settings(args),
        "stats" => stats(),
        "reset_stats" => {
            c.store.reset_stats()?;
            with_shared(|s| s.base = stats::snapshot())?;
            Ok(Value::Null)
        }
        "stats_summary" => {
            let dir = c.data_dir.join("stats");
            std::fs::create_dir_all(&dir)?;
            stats::write_summary(&dir, &c.store);
            Ok(Value::String(std::fs::read_to_string(dir.join("summary.json"))?))
        }
        "export" => Ok(Value::String(serde_json::to_string_pretty(&c.store.export()?)?)),
        "import_preview" => {
            let (export, skipped) = store::parse_backup(str_arg(args, "text")?).map_err(|e| anyhow!(e))?;
            Ok(json!({ "mirrors": export.mirrors.len(), "skipped": skipped }))
        }
        "import" => import(args),
        "shutdown" => {
            shutdown();
            Ok(Value::Null)
        }
        // "Quit after the next check": lasts until the program ends, and is never saved
        "self_quit" => {
            selfquit::set_armed(args["on"].as_bool().unwrap_or(false));
            Ok(self_quit_json())
        }
        "cancel_self_quit" => {
            selfquit::cancel();
            Ok(self_quit_json())
        }
        "check_update" => {
            std::thread::spawn(|| check_for_update(true));
            Ok(Value::Null)
        }
        // Other devices on the network (see lan.rs)
        // Only the Devices page asks for this, so a scan goes on for as long as it is open
        "lan_info" => {
            crate::lan::devices_open();
            Ok(serde_json::to_value(crate::lan::info())?)
        }
        "lan_share" => {
            crate::lan::set_sharing(args["on"].as_bool().unwrap_or(false))?;
            Ok(Value::Null)
        }
        "lan_remove" => {
            crate::lan::remove_client(str_arg(args, "id")?)?;
            Ok(Value::Null)
        }
        "lan_refuse" => {
            crate::pair::refuse();
            Ok(Value::Null)
        }
        "lan_auto" => {
            crate::lan::set_auto(args["on"].as_bool().unwrap_or(true))?;
            Ok(Value::Null)
        }
        "lan_options" => {
            crate::lan::set_what(serde_json::from_value(args["what"].clone())?)?;
            Ok(Value::Null)
        }
        "lan_give_account" => {
            crate::lan::set_give_account(args["on"].as_bool().unwrap_or(false))?;
            Ok(Value::Null)
        }
        // Pairing: the shared device shows a code after "lan_ask", which "lan_enter" then sends
        "lan_ask" => {
            crate::pair::ask(str_arg(args, "address")?)?;
            Ok(Value::Null)
        }
        "lan_enter" => {
            crate::pair::enter(str_arg(args, "code")?)?;
            Ok(Value::Null)
        }
        "lan_cancel" => {
            crate::pair::cancel();
            Ok(Value::Null)
        }
        "lan_scan" => {
            crate::pair::scan(str_arg(args, "link")?)?;
            Ok(Value::Null)
        }
        "lan_scan_on" => {
            crate::lan::scan(args["on"].as_bool().unwrap_or(false));
            Ok(Value::Null)
        }
        "lan_search" => Ok(serde_json::to_value(crate::lan::search())?),
        "lan_name" => {
            crate::lan::set_device_name(str_arg(args, "name")?);
            Ok(Value::Null)
        }
        "lan_unpair" => {
            crate::lan::unpair()?;
            Ok(Value::Null)
        }
        "lan_sync" => crate::lan::sync_now().map(Value::String),
        "lan_remote" => crate::lan::remote(str_arg(args, "method")?, args["args"].clone()),
        _ => Err(anyhow!("unknown request: {method}")),
    }
}

fn parts(args: &Value) -> Option<Scope> {
    match args["parts"].as_str() {
        Some("code") => Some(Scope { code: true, releases: false, issues: false }),
        Some("releases") => Some(Scope { code: false, releases: true, issues: false }),
        _ => None,
    }
}

/// `parts` ("code" or "releases") narrows the check. `force` accepts a metered connection and battery saver. `limited` accepts a metered connection but keeps to the allowed parts.
/// `ignore_battery` is the answer to the battery saver question.
fn check(mut cmd: Cmd, args: &Value) -> Result<Value> {
    let c = ctl()?;
    if token_value().is_empty() {
        return Err(anyhow!("Connect your GitHub account first."));
    }
    let flag = |k: &str| args[k].as_bool().unwrap_or(false);
    let force = flag("force");
    let settings = c.store.load_settings();
    let mut parts = parts(args);
    if !force && settings.skip_metered && crate::metered::is_metered() {
        let can_limit = parts.is_none() && !matches!(cmd, Cmd::Replace(_)) && settings.metered_scope().any();
        if !(flag("limited") && can_limit) {
            with_shared(|s| s.metered = true)?;
            // the app asks first, then calls again with "force" or "limited"
            return Ok(json!({ "metered": true, "battery_saver": false, "can_limit": can_limit }));
        }
        parts = Some(settings.metered_scope());
    }
    if !force && !flag("ignore_battery") && settings.respect_battery_saver && crate::battery::is_saving() {
        return Ok(json!({ "metered": false, "battery_saver": true })); // same: the app asks first
    }
    if let Some(scope) = parts {
        cmd = match cmd {
            Cmd::CheckOne(d) => Cmd::CheckParts(Some(d), scope),
            _ => Cmd::CheckParts(None, scope),
        };
    }
    send(cmd)?;
    Ok(json!({ "metered": false, "battery_saver": false }))
}

fn mirror_json(m: &Mirror, all: &[Mirror], status: &HashMap<String, String>, current: Option<&str>) -> Value {
    let text = sync::shown_status(&m.dst, m.enabled, status.get(&m.dst).map(String::as_str));
    let conflict = m.enabled && crate::gitops::is_conflict(&text);
    json!({
        "src": m.src,
        "dst": m.dst,
        "enabled": m.enabled,
        "issues": m.issues,
        "status": text,
        "failed": text.starts_with("Failed"),
        // The destination holds different code and the user has to choose; the name is one to offer for a new repo
        "conflict": conflict,
        // It holds a file that GitHub refuses: removing the mirror is offered
        "too_big": m.enabled && crate::bigfiles::is_too_big(&text),
        "other_dst": conflict.then(|| sync::other_name(&m.dst, all)),
        "running": current == Some(m.dst.as_str()),
        "src_url": source_link(&m.src),
        "dst_url": format!("https://github.com/{}", m.dst),
    })
}

fn source_link(src: &str) -> String {
    parse_src(src).map(|s| s.link()).unwrap_or_else(|_| src.to_string())
}

fn self_quit_json() -> Value {
    let q = selfquit::status();
    json!({ "armed": q.armed, "seconds_left": q.seconds_left, "due": q.due })
}

fn state(view: bool) -> Result<Value> {
    let c = ctl()?;
    let mirrors = c.store.list_mirrors()?;
    let token_set = !token_value().is_empty();
    let battery_saver = c.store.load_settings().respect_battery_saver && crate::battery::is_saving();
    let linked = if view { live::linked() } else { Vec::new() };
    let there = linked.iter().find(|o| o.busy);
    with_shared(|s| {
        let there = there.filter(|_| !s.busy);
        let current = there.map_or(&s.current, |o| &o.current);
        let progress = there.map_or(&s.progress, |o| &o.progress);
        let list: Vec<Value> = mirrors.iter().map(|m| mirror_json(m, &mirrors, &s.status, current.as_deref())).collect();
        json!({
            "busy": s.busy || there.is_some(),
            // The name of the connected device the check runs on; null when it runs here
            "busy_on": there.map(|o| &o.name),
            "linked": linked.iter().map(|o| json!({ "id": o.id, "name": o.name, "busy": o.busy })).collect::<Vec<_>>(),
            "this_name": crate::lan::device_name(),
            // Another device wants to connect: its name and the code to type there
            "asking": crate::pair::asking().map(|(name, code)| json!({ "name": name, "code": code })),
            "current": current,
            "progress": progress.as_ref().map(|(label, frac)| json!({ "label": label, "frac": frac })),
            "next_check": s.next_check.map(|t| t.format("%H:%M").to_string()),
            // The same moment as a timestamp, so the Android service can set an alarm for it
            "next_check_ms": s.next_check.map(|t| t.timestamp_millis()),
            "metered": s.metered,
            "battery_saver": battery_saver,
            "token_set": token_set,
            "account": s.account,
            "login": s.login,
            "account_message": s.account_message,
            "sign_in_available": account::sign_in_available(),
            "sign_in": s.sign_in,
            "sign_in_code": s.sign_in_code,
            "sign_in_uri": s.sign_in_uri,
            "sign_in_error": s.sign_in_error,
            "creating": s.creating,
            "notice": s.notice.as_ref().map(|(id, text)| json!({ "id": id, "text": text })),
            "failure": s.failure.as_ref().map(|(id, title, text)| json!({ "id": id, "title": title, "text": text })),
            "log_end": s.log_start + s.log.len() as u64,
            "mirrors": list,
            "version": update::CURRENT,
            "update": s.update,
            "update_checking": s.update_checking,
            "update_error": s.update_error,
            "update_checked": s.update_checked,
            "self_quit": self_quit_json(),
        })
    })
}

fn log_since(from: u64) -> Result<Value> {
    with_shared(|s| {
        let start = from.max(s.log_start);
        let skip = (start - s.log_start) as usize;
        let lines: Vec<&String> = s.log.iter().skip(skip).collect();
        json!({ "next": s.log_start + s.log.len() as u64, "lines": lines })
    })
}

fn add_mirror(args: &Value) -> Result<Value> {
    let c = ctl()?;
    let src = str_arg(args, "src")?.trim().to_string();
    let dst = str_arg(args, "dst")?.trim().to_string();
    if src.is_empty() || dst.is_empty() {
        return Err(anyhow!("Fill in both boxes: where to copy from, and which repo to copy into."));
    }
    parse_src(&src)?;
    validate_dst(&dst)?;
    if c.store.list_mirrors()?.iter().any(|m| m.dst.eq_ignore_ascii_case(&dst)) {
        return Err(anyhow!("{dst} is already the destination of another mirror. Each mirror needs its own repo."));
    }
    let m = Mirror { src, dst, enabled: true, keep_files: false, issues: args["issues"].as_bool().unwrap_or(false) };
    if !args["create"].as_bool().unwrap_or(false) {
        c.store.add_mirror(&m)?;
        return Ok(json!({ "pending": false }));
    }

    let token = token_value();
    if token.is_empty() {
        return Err(anyhow!("Connect your GitHub account first, so the repo can be created for you."));
    }
    let private = args["private"].as_bool().unwrap_or(false);
    with_shared(|s| s.creating = true)?;
    CHANGED.ring();
    std::thread::spawn(move || {
        let msg = match sync::repo_exists(&token, &m.dst) {
            Ok(true) => add_after_create(&m, format!("{} already exists, so the mirror was added.", m.dst)),
            Ok(false) => match sync::create_repo(&token, &m.dst, private) {
                Ok(url) => add_after_create(&m, format!("Created {url} and added the mirror.")),
                Err(e) => format!("Could not create {}: {e:#}. Your account needs permission to create repositories there.", m.dst),
            },
            Err(e) => format!("Could not check {}: {e:#}", m.dst),
        };
        sync::log(msg.clone());
        with_shared(|s| s.creating = false).ok();
        CHANGED.ring();
        notify(msg);
    });
    Ok(json!({ "pending": true }))
}

/// Lets a mirror copy into a new repo ("new") that is created for it, instead of into "dst".
fn new_destination(args: &Value) -> Result<Value> {
    let c = ctl()?;
    let dst = str_arg(args, "dst")?.to_string();
    let new = str_arg(args, "new")?.trim().to_string();
    let private = args["private"].as_bool().unwrap_or(false);
    let token = token_value();
    if token.is_empty() {
        return Err(anyhow!("Connect your GitHub account first, so the repo can be created for you."));
    }
    sync::check_new_destination(&c.store, &dst, &new)?;
    with_shared(|s| s.creating = true)?;
    CHANGED.ring();
    std::thread::spawn(move || {
        let msg = match sync::use_new_destination(&c.store, &token, &dst, &new, private) {
            Ok(done) => done,
            Err(e) => format!("Could not switch to {new}: {e:#}"),
        };
        sync::log(msg.clone());
        with_shared(|s| s.creating = false).ok();
        CHANGED.ring();
        notify(msg);
    });
    Ok(Value::Null)
}

fn add_after_create(m: &Mirror, ok: String) -> String {
    match ctl().and_then(|c| c.store.add_mirror(m)) {
        Ok(()) => ok,
        Err(e) => format!("{e:#}"),
    }
}

fn sign_in() -> Result<()> {
    if !account::sign_in_available() {
        return Err(anyhow!("Sign in with GitHub is not set up in this build. Use a personal access token instead."));
    }
    let already = with_shared(|s| {
        let busy = s.sign_in != "idle";
        if !busy {
            s.sign_in = "starting";
            s.sign_in_code = None;
            s.sign_in_uri = None;
            s.sign_in_error = None;
        }
        busy
    })?;
    if already {
        return Ok(());
    }
    SIGN_IN_CANCEL.store(false, Ordering::SeqCst);
    std::thread::spawn(|| {
        let fail = |e: anyhow::Error| {
            let cancelled = SIGN_IN_CANCEL.load(Ordering::SeqCst);
            with_shared(|s| {
                s.sign_in = "idle";
                s.sign_in_code = None;
                s.sign_in_uri = None;
                s.sign_in_error = (!cancelled).then(|| format!("{e:#}"));
            })
            .ok();
        };
        let code = match account::start_sign_in() {
            Ok(c) => c,
            Err(e) => return fail(e),
        };
        with_shared(|s| {
            s.sign_in = "waiting";
            s.sign_in_code = Some(code.user_code.clone());
            s.sign_in_uri = Some(code.verification_uri.clone());
        })
        .ok();
        match account::finish_sign_in(&code, &SIGN_IN_CANCEL) {
            Ok(token) => {
                with_shared(|s| {
                    s.sign_in = "idle";
                    s.sign_in_code = None;
                    s.sign_in_uri = None;
                })
                .ok();
                if let Err(e) = use_token(token) {
                    notify(format!("{e:#}"));
                }
            }
            Err(e) => fail(e),
        }
    });
    Ok(())
}

fn save_settings(args: &Value) -> Result<Value> {
    let c = ctl()?;
    let current = c.store.load_settings();
    let mut merged = serde_json::to_value(&current)?;
    if let (Some(target), Some(changes)) = (merged.as_object_mut(), args.as_object()) {
        for (k, v) in changes {
            if target.contains_key(k) {
                target.insert(k.clone(), v.clone());
            }
        }
    }
    let mut next: Settings = serde_json::from_value(merged)?;
    next.downloads_dir = current.downloads_dir; // not part of the JSON on purpose
    next.check_minutes = next.check_minutes.clamp(1, 1440);
    if !store::is_swipe_action(&next.swipe_right) {
        next.swipe_right = current.swipe_right.clone();
    }
    if !store::is_swipe_action(&next.swipe_left) {
        next.swipe_left = current.swipe_left.clone();
    }
    c.store.save_settings(&next)?;
    if next.log_to_file != current.log_to_file {
        let path = c.data_dir.join("logs").join("git-mirror.log");
        sync::set_log_file(next.log_to_file.then(|| path.clone()));
        sync::log(if next.log_to_file { "Keeping a log file.".into() } else { "Stopped keeping a log file.".into() });
    }
    Ok(serde_json::to_value(next)?)
}

/// A stored local time as milliseconds since 1970.
fn ms_of(stored: &str) -> Option<i64> {
    parse_stored(stored).map(|d| d.timestamp_millis())
}

fn stats() -> Result<Value> {
    let c = ctl()?;
    let t = c.store.totals()?;
    let now = stats::snapshot();
    let base = with_shared(|s| s.base)?;
    let live = now.since(&base);
    let usage = c.store.mirror_usage()?;
    let mirrors: Vec<Value> = c
        .store
        .list_mirrors()?
        .iter()
        .map(|m| {
            let u = usage.get(&m.dst.to_lowercase()).cloned().unwrap_or_default();
            json!({
                "dst": m.dst,
                "releases": u.releases,
                "down": fmt_bytes(u.down as u64),
                "up": fmt_bytes(u.up as u64),
                "last_ok": u.last_ok,
                "last_ok_ms": u.last_ok.as_deref().and_then(ms_of),
            })
        })
        .collect();
    let all_down = t.down as u64 + live.down;
    let all_up = t.up as u64 + live.up;
    let started = stats::started_at();
    // Times come twice: as text (how they are stored) and as milliseconds since 1970. The Android screen turns the
    // milliseconds into the phone's own date and time format; the text is what older screens know.
    Ok(json!({
        "session": {
            "runs": now.runs, "releases": now.releases, "assets": now.assets, "issues": now.issues,
            "down": fmt_bytes(now.down), "up": fmt_bytes(now.up), "total": fmt_bytes(now.total()), "errors": now.errors,
            "started_ms": started.timestamp_millis(),
            "working_secs": stats::working_secs(), "working": fmt_duration(stats::working_secs()),
        },
        "all": {
            "runs": t.runs as u64 + live.runs, "skipped": t.skipped,
            "releases": t.releases as u64 + live.releases, "assets": t.assets as u64 + live.assets,
            "issues": t.issues as u64 + live.issues, "errors": t.errors as u64 + live.errors,
            "down": fmt_bytes(all_down), "up": fmt_bytes(all_up), "total": fmt_bytes(all_down + all_up),
            "since": t.first, "since_ms": t.first.as_deref().and_then(ms_of),
        },
        "last_run": c.store.last_run().map(|r| json!({
            "started": r.started, "started_ms": ms_of(&r.started), "kind": r.kind, "seconds": r.seconds,
            "took": fmt_duration(r.seconds.max(0) as u64), "mirrors": r.mirrors,
            "used": fmt_bytes((r.down + r.up) as u64),
        })),
        "mirrors": mirrors,
    }))
}

fn import(args: &Value) -> Result<Value> {
    let c = ctl()?;
    let (export, _) = store::parse_backup(str_arg(args, "text")?).map_err(|e| anyhow!(e))?;
    let replace = args["replace"].as_bool().unwrap_or(false);
    let message = if replace {
        c.store.replace_mirrors(&export.mirrors)?;
        format!("Imported: your list now has {} mirrors.", export.mirrors.len())
    } else {
        format!("Imported: {} new mirrors added.", c.store.merge_mirrors(&export.mirrors)?)
    };
    let settings = export.settings.imported_over(&c.store.load_settings());
    c.store.save_settings(&settings)?;
    Ok(Value::String(message))
}

/// Stops the running check and gives it a few seconds to finish the file it is on.
fn shutdown() {
    SIGN_IN_CANCEL.store(true, Ordering::SeqCst);
    sync::request_stop();
    let until = Instant::now() + Duration::from_secs(8);
    while sync::is_busy() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(method: &str, args: &str) -> Value {
        let out: Value = serde_json::from_str(&call(method, args)).unwrap();
        assert_eq!(out["ok"], true, "{method} failed: {out}");
        out["value"].clone()
    }

    fn err(method: &str, args: &str) -> String {
        let out: Value = serde_json::from_str(&call(method, args)).unwrap();
        assert_eq!(out["ok"], false, "{method} should have failed: {out}");
        out["error"].as_str().unwrap().to_string()
    }

    #[test]
    fn stored_times_become_milliseconds() {
        assert!(ms_of("2026-12-20 08:41:07").unwrap() > ms_of("2026-12-20 08:41").unwrap());
        assert_eq!(ms_of("-"), None);
    }

    #[test]
    fn requests_from_the_app() {
        let dir = std::env::temp_dir().join(format!("git-mirror-controller-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        start_with(dir.clone(), String::new()).unwrap();

        let s = ok("state", "");
        assert!(s["mirrors"].as_array().unwrap().is_empty());

        assert!(err("add_mirror", r#"{"src":"","dst":"me/x"}"#).contains("Fill in both"));
        assert!(err("add_mirror", r#"{"src":"owner/repo","dst":"bad name"}"#).contains("destination"));
        ok("add_mirror", r#"{"src":"owner/repo","dst":"me/one"}"#);
        ok("add_mirror", r#"{"src":"https://codeberg.org/a/b","dst":"me/two","issues":true}"#);
        assert!(err("add_mirror", r#"{"src":"x/y","dst":"ME/ONE"}"#).contains("already"));

        let s = ok("state", "");
        let names: Vec<&str> = s["mirrors"].as_array().unwrap().iter().map(|m| m["dst"].as_str().unwrap()).collect();
        assert_eq!(names, ["me/one", "me/two"]);
        assert_eq!(s["mirrors"][1]["src_url"], "https://codeberg.org/a/b");

        // Different code at the destination is offered to be resolved, unless the mirror is off
        assert_eq!(s["mirrors"][0]["conflict"], false);
        let failed = format!("Failed: {}", "the destination repo already has different history on \"main\", so nothing was overwritten.");
        with_shared(|s| s.status.insert("me/one".into(), failed)).unwrap();
        let one = ok("state", "")["mirrors"][0].clone();
        assert_eq!((one["conflict"].as_bool(), one["other_dst"].as_str()), (Some(true), Some("me/one-mirror")));
        assert!(err("replace_dst", r#"{"dst":"me/none"}"#).contains("no mirror"));
        assert!(err("replace_dst", r#"{"dst":"me/one"}"#).contains("Connect your GitHub account"));
        assert!(err("new_dst", r#"{"dst":"me/one","new":"me/three"}"#).contains("Connect your GitHub account"));
        assert_eq!(one["too_big"], false);
        let big = crate::bigfiles::TooBig { path: "a.dll".into(), size: "254.1 MB".into(), found: crate::bigfiles::Found::BeforeDownload };
        with_shared(|s| s.status.insert("me/one".into(), format!("Failed: {big}"))).unwrap();
        assert_eq!(ok("state", "")["mirrors"][0]["too_big"], true);
        with_shared(|s| s.status.remove("me/one")).unwrap();

        ok("move", r#"{"dst":"me/two","delta":-1}"#);
        ok("set_enabled", r#"{"dst":"me/one","on":false}"#);
        let s = ok("state", "");
        assert_eq!(s["mirrors"][0]["dst"], "me/two");
        assert_eq!(s["mirrors"][1]["status"], "Off");

        let saved = ok("save_settings", r#"{"check_minutes":5000,"skip_metered":true,"unknown":1}"#);
        assert_eq!((saved["swipe_right"].as_str(), saved["swipe_left"].as_str()), (Some("check"), Some("toggle"))); // the defaults
        let saved2 = ok("save_settings", r#"{"swipe_left":"remove","swipe_right":"launch_rockets"}"#);
        assert_eq!((saved2["swipe_right"].as_str(), saved2["swipe_left"].as_str()), (Some("check"), Some("remove"))); // an unknown action is refused
        ok("save_settings", r#"{"swipe_left":"toggle"}"#);
        assert_eq!((saved["check_minutes"].as_u64(), saved["skip_metered"].as_bool()), (Some(1440), Some(true)));
        assert_eq!(saved["skip_startup_check"].as_bool(), Some(false)); // off unless the user turns it on
        assert_eq!(saved["respect_battery_saver"].as_bool(), Some(false));
        let saved = ok("save_settings", r#"{"skip_startup_check":true}"#);
        assert_eq!(saved["skip_startup_check"].as_bool(), Some(true));

        let backup = ok("export", "");
        let preview = ok("import_preview", &json!({ "text": backup }).to_string());
        assert_eq!(preview["mirrors"], 2);
        ok("remove", r#"{"dst":"me/one"}"#);
        ok("import", &json!({ "text": backup, "replace": false }).to_string());
        assert_eq!(ok("state", "")["mirrors"].as_array().unwrap().len(), 2);

        ok("reorder", r#"{"order":["me/two","me/one"]}"#);
        assert_eq!(ok("state", "")["mirrors"][0]["dst"], "me/two");
        assert!(err("remove_many", r#"{"dsts":[]}"#).contains("at least one"));
        assert_eq!(ok("remove_many", r#"{"dsts":["me/one","me/two"],"forget":true}"#)["removed"], 2);
        assert!(ok("state", "")["mirrors"].as_array().unwrap().is_empty());

        // A Radicle source is accepted from the explorer link, and is opened there again
        let rad = "https://radicle.network/nodes/iris.radicle.network/rad%3Az2K8fticzSEZb5PF9YDFk2GHY3V3b";
        ok("add_mirror", &json!({ "src": rad, "dst": "me/rad" }).to_string());
        assert_eq!(ok("state", "")["mirrors"][0]["src_url"], rad);
        assert!(err("add_mirror", r#"{"src":"rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b","dst":"me/rad2"}"#).contains("seed node"));
        ok("remove", r#"{"dst":"me/rad"}"#);

        // "Quit after the next check" is off at the start, can be switched on, and is not part of the saved settings
        assert_eq!(ok("state", "")["self_quit"]["armed"], false);
        let q = ok("self_quit", r#"{"on":true}"#);
        assert_eq!((q["armed"].as_bool(), q["seconds_left"].is_null(), q["due"].as_bool()), (Some(true), true, Some(false)));
        assert_eq!(ok("state", "")["self_quit"]["armed"], true);
        assert!(ok("settings", "").get("self_quit").is_none());
        assert_eq!(ok("cancel_self_quit", "")["armed"], false);

        std::fs::create_dir_all(dir.join("cache").join("x.git")).unwrap();
        std::fs::write(dir.join("cache").join("x.git").join("HEAD"), "ref").unwrap();
        assert_eq!((ok("cache_size", "")["all"]["bytes"].as_u64(), ok("cache_size", "")["off"]["bytes"].as_u64()), (Some(3), Some(0)));
        ok("clear_cache", r#"{"which":"off"}"#);
        assert_eq!(ok("cache_size", "")["removed"]["bytes"], 3); // no mirror uses it
        ok("clear_cache", r#"{"which":"removed"}"#);
        assert_eq!(ok("cache_size", "")["all"]["bytes"], 0);
        ok("clear_cache", r#"{"which":"all"}"#);

        // Signing out ends the copying of the sign-in in both directions, and leaves the other choices alone
        ok("lan_options", r#"{"what":{"mirrors":true,"settings":true,"history":false,"account":true}}"#);
        ok("lan_give_account", r#"{"on":true}"#);
        crate::lan::signed_out().unwrap();
        let info = ok("lan_info", "");
        assert_eq!((info["what"]["account"].as_bool(), info["give_account"].as_bool()), (Some(false), Some(false)));
        assert_eq!((info["what"]["mirrors"].as_bool(), info["what"]["settings"].as_bool()), (Some(true), Some(true)));

        let st = ok("stats", "");
        assert!(st["all"]["runs"].is_number());
        assert!(st["session"]["started_ms"].as_i64().unwrap() > 1_700_000_000_000); // when Git-Mirror started
        assert!(st["session"]["working"].is_string() && st["session"]["working_secs"].is_number());
        assert!(st["all"]["since_ms"].is_null() && st["last_run"].is_null()); // nothing has been checked yet
        assert!(err("check_now", "").contains("Connect your GitHub account"));
        assert!(err("nope", "").contains("unknown request"));
        let log = ok("log", r#"{"from":0}"#);
        assert!(log["lines"].is_array());
    }
}
