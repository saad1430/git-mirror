//! Two copies of Git-Mirror on the same network. One **shares** (server); the other **connects** with the
//! pairing code (client). The client keeps both mirror lists in step and can control the server.
//!
//! The pairing code is an 80-bit random key. Each TCP connection carries one request and one answer,
//! sealed with ChaCha20-Poly1305 under keys made from that code and a fresh value from both sides, so
//! nothing can be read, changed or replayed. The GitHub token is never sent.
use crate::config::{parse_src, validate_dst, Mirror};
use crate::store::{Scope, Store};
use crate::sync::{self, Cmd, Engine, Event};
use anyhow::{anyhow, bail, Context, Result};
use ring::rand::{SecureRandom, SystemRandom};
use ring::{aead, hmac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

pub const PORT: u16 = 47615;
const MAGIC: &[u8; 4] = b"GM01";
const FIND: &[u8] = b"GMFIND1";
const HERE: &[u8] = b"GMHERE1";
const MAX_FRAME: usize = 8 << 20;
const LINK: &str = "gitmirror://pair?";
/// Settings that belong to one device and are never copied.
const OWN_SETTINGS: [&str; 4] = ["close_to_tray", "swipe_right", "swipe_left", "log_to_file"];
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

struct Lan {
    store: Store,
    engine: &'static Engine,
}

static LAN: OnceLock<Lan> = OnceLock::new();
static SYNC_LOCK: Mutex<()> = Mutex::new(());
static LAST: Mutex<String> = Mutex::new(String::new());
static SERVE_ERROR: Mutex<Option<String>> = Mutex::new(None);
static OPEN: AtomicUsize = AtomicUsize::new(0);

/// What is shared between the two lists. "Keep files" stays per device.
#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct Item {
    src: String,
    dst: String,
    enabled: bool,
    issues: bool,
}

/// What the connecting device has chosen to sync.
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug)]
#[serde(default)]
pub struct What {
    pub mirrors: bool,
    pub settings: bool,
    pub history: bool,
    pub account: bool,
}

impl Default for What {
    fn default() -> Self {
        Self { mirrors: true, settings: false, history: false, account: false }
    }
}

#[derive(Serialize, Clone)]
pub struct Info {
    pub what: What,
    pub give_account: bool,
    /// Code and address in one, for copying or a QR code.
    pub link: String,
    /// The QR code of `link`, a row per string, '1' for a dark square.
    pub qr: Vec<String>,
    pub sharing: bool,
    pub code: String,
    pub address: Option<String>,
    pub paired: bool,
    pub auto: bool,
    pub last: String,
    pub error: Option<String>,
}

fn lan() -> Result<&'static Lan> {
    LAN.get().ok_or_else(|| anyhow!("Git-Mirror has not started yet"))
}

fn setting(key: &str) -> String {
    lan().ok().and_then(|l| l.store.get(key)).unwrap_or_default()
}

fn put(key: &str, value: &str) -> Result<()> {
    lan()?.store.set(key, value)
}

/// Starts listening (if sharing is on) and the automatic sync. Safe to call more than once.
pub fn start(store: Store, engine: &'static Engine) {
    if LAN.set(Lan { store, engine }).is_err() {
        return;
    }
    std::thread::spawn(serve);
    std::thread::spawn(discovery);
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_secs(30));
        if !setting("lan_peer").is_empty() && setting("lan_auto") != "0" && !sync::is_busy() {
            sync_now().ok(); // the outcome is kept for the screen
        }
    });
}

// ---------- what the screens call ----------

pub fn info() -> Info {
    let sharing = setting("lan_share") == "1";
    let link = match (sharing, local_ip()) {
        (true, Some(ip)) => format!("{LINK}code={}&host={ip}", setting("lan_key")),
        (true, None) => format!("{LINK}code={}", setting("lan_key")),
        _ => String::new(),
    };
    Info {
        what: what(),
        give_account: setting("lan_give_account") == "1",
        qr: qr(&link),
        link,
        sharing,
        code: setting("lan_key"),
        address: local_ip().map(|ip| ip.to_string()),
        paired: !setting("lan_peer").is_empty(),
        auto: setting("lan_auto") != "0",
        last: LAST.lock().map(|s| s.clone()).unwrap_or_default(),
        error: SERVE_ERROR.lock().ok().and_then(|e| e.clone()),
    }
}

fn qr(text: &str) -> Vec<String> {
    let Some(code) = (!text.is_empty()).then(|| qrcode::QrCode::new(text).ok()).flatten() else { return Vec::new() };
    let dots: String = code.to_colors().iter().map(|c| if *c == qrcode::Color::Dark { '1' } else { '0' }).collect();
    dots.as_bytes().chunks(code.width()).map(|row| String::from_utf8_lossy(row).into_owned()).collect()
}

/// Takes a pairing link, or a bare code, apart into code and address.
fn read_link(text: &str) -> (String, String) {
    let Some(query) = text.trim().strip_prefix(LINK) else { return (text.trim().to_string(), String::new()) };
    let part = |key: &str| query.split('&').find_map(|p| p.strip_prefix(key)).unwrap_or("").to_string();
    (part("code="), part("host="))
}

fn what() -> What {
    serde_json::from_str(&setting("lan_what")).unwrap_or_default()
}

pub fn set_what(what: What) -> Result<()> {
    put("lan_what", &serde_json::to_string(&what)?)
}

/// Whether a connected device may copy this one's GitHub sign-in, or give it one.
pub fn set_give_account(on: bool) -> Result<()> {
    put("lan_give_account", if on { "1" } else { "0" })
}

/// The user signed out here: from now on no other device may bring the sign-in back. Both choices can be switched
/// on again on the Devices page.
pub fn signed_out() -> Result<()> {
    set_what(What { account: false, ..what() })?;
    set_give_account(false)
}

/// Turns sharing on or off. The first time, a pairing code is made.
pub fn set_sharing(on: bool) -> Result<()> {
    if on && setting("lan_key").is_empty() {
        put("lan_key", &new_code()?)?;
    }
    put("lan_share", if on { "1" } else { "0" })
}

/// A new code disconnects every device that knows the old one.
pub fn reset_code() -> Result<()> {
    put("lan_key", &new_code()?)
}

pub fn set_auto(on: bool) -> Result<()> {
    put("lan_auto", if on { "1" } else { "0" })
}

/// Connects to a sharing device. `address` may be empty: it is then found on the network.
pub fn pair(code: &str, address: &str) -> Result<()> {
    let (code, from_link) = read_link(code);
    let code = normalize(&code)?;
    let given = if address.trim().is_empty() { from_link.as_str() } else { address.trim() };
    // An address from a link may be out of date, or be from another network card: then search as usual
    let usable = resolve(given).ok().filter(|a| TcpStream::connect_timeout(a, Duration::from_secs(2)).is_ok());
    let addr = match usable.map_or("", |_| given) {
        "" => find(&code).context("No device with that code answered. Check that sharing is on, or type its address.")?,
        a => resolve(a)?,
    };
    request(&code, addr, "hello", json!({}))?;
    put("lan_peer", &code)?;
    put("lan_addr", &addr.to_string())?;
    put("lan_settings_base", "")?;
    put("lan_base", "[]") // a first sync joins both lists and removes nothing
}

pub fn unpair() -> Result<()> {
    for key in ["lan_peer", "lan_addr", "lan_base", "lan_settings_base"] {
        put(key, "")?;
    }
    Ok(())
}

/// Runs a request on the paired device, looking for it again if its address changed.
pub fn remote(method: &str, args: Value) -> Result<Value> {
    let code = setting("lan_peer");
    if code.is_empty() {
        bail!("Connect to a device first.");
    }
    let saved: Option<SocketAddr> = setting("lan_addr").parse().ok();
    let addr = match saved.filter(|a| TcpStream::connect_timeout(a, Duration::from_secs(2)).is_ok()) {
        Some(a) => a,
        None => {
            let a = find(&code).or(saved).context("The other device was not found on this network.")?;
            put("lan_addr", &a.to_string())?;
            a
        }
    };
    request(&code, addr, method, args)
}

/// Brings both lists to the same state.
pub fn sync_now() -> Result<String> {
    let _one = SYNC_LOCK.lock().map_err(|_| anyhow!("sync is unavailable"))?;
    let result = sync_inner();
    let now = chrono::Local::now().format("%H:%M");
    let text = match &result {
        Ok(()) => format!("Synced at {now}."),
        Err(e) => format!("Sync failed at {now}: {e:#}"),
    };
    if let Ok(mut last) = LAST.lock() {
        *last = text.clone();
    }
    result.map(|()| text)
}

fn sync_inner() -> Result<()> {
    let what = what();
    // First, so that the rest is followed by a working sign-in. When the other device refuses, the rest still syncs.
    let account = if what.account { sync_account() } else { Ok(()) };
    if what.mirrors {
        sync_mirrors()?;
    }
    if what.settings {
        sync_settings()?;
    }
    if what.history {
        let store = &lan()?.store;
        store.merge_history(&remote("history", json!({}))?)?;
        remote("merge_history", store.dump_history()?)?;
    }
    account
}

fn token() -> String {
    lan().ok().and_then(|l| l.engine.token.lock().ok().map(|t| t.clone())).unwrap_or_default()
}

fn take_token(token: &str) -> Result<()> {
    if let Ok(mut t) = lan()?.engine.token.lock() {
        *t = token.to_string();
    }
    crate::config::save_token(token).map_err(|e| anyhow!("The sign-in could not be saved: {e}"))?;
    sync::emit(Event::TokenReceived(token.to_string()));
    Ok(())
}

/// Copies the sign-in to whichever side has none. A device that is signed in is never changed.
fn sync_account() -> Result<()> {
    let mine = token();
    if mine.is_empty() {
        match remote("token_get", json!({}))?.as_str() {
            Some(t) if !t.is_empty() => take_token(t),
            _ => Ok(()),
        }
    } else {
        remote("token_offer", json!({ "token": mine })).map(drop)
    }
}

fn shared_settings(store: &Store) -> Result<serde_json::Map<String, Value>> {
    let Value::Object(mut all) = serde_json::to_value(store.load_settings())? else { bail!("settings are unreadable") };
    all.retain(|k, _| !OWN_SETTINGS.contains(&k.as_str()) && k != "downloads_dir");
    Ok(all)
}

fn apply_settings(store: &Store, changes: &serde_json::Map<String, Value>) -> Result<()> {
    let now = store.load_settings();
    let Value::Object(mut all) = serde_json::to_value(&now)? else { bail!("settings are unreadable") };
    for (k, v) in changes {
        if !OWN_SETTINGS.contains(&k.as_str()) {
            all.insert(k.clone(), v.clone());
        }
    }
    let mut next: crate::store::Settings = serde_json::from_value(all.into())?;
    next.downloads_dir = now.downloads_dir.clone();
    if next != now {
        store.save_settings(&next)?;
        sync::emit(Event::MirrorsChanged);
    }
    Ok(())
}

/// Setting by setting: what changed since the last sync wins, and the sharing device wins a tie.
fn sync_settings() -> Result<()> {
    let store = &lan()?.store;
    let base: Value = serde_json::from_str(&setting("lan_settings_base")).unwrap_or_default();
    let Value::Object(theirs) = remote("settings", json!({}))? else { bail!("the other device sent no settings") };
    let mine = shared_settings(store)?;
    let merged: serde_json::Map<String, Value> = theirs
        .iter()
        .map(|(k, t)| {
            let pick = match mine.get(k) {
                Some(m) if base.get(k) == Some(t) => m,
                _ => t,
            };
            (k.clone(), pick.clone())
        })
        .collect();
    if merged != theirs {
        remote("apply_settings", Value::Object(merged.clone()))?;
    }
    apply_settings(store, &merged)?;
    put("lan_settings_base", &Value::Object(merged).to_string())
}

fn sync_mirrors() -> Result<()> {
    let store = &lan()?.store;
    let base: Vec<Item> = serde_json::from_str(&setting("lan_base")).unwrap_or_default();
    let theirs: Vec<Item> = serde_json::from_value(remote("list", json!({}))?)?;
    let mine = items(store)?;
    let merged = merge(&base, &mine, &theirs);
    if merged != theirs {
        // The other side applies it only if its list is still the one that was merged
        remote("apply", json!({ "expect": theirs, "items": merged }))?;
    }
    if merged != mine {
        apply(store, &merged)?;
    }
    put("lan_base", &serde_json::to_string(&merged)?)
}

// ---------- merging ----------

fn items(store: &Store) -> Result<Vec<Item>> {
    Ok(store.list_mirrors()?.into_iter().map(|m| Item { src: m.src, dst: m.dst, enabled: m.enabled, issues: m.issues }).collect())
}

fn lookup<'a>(list: &'a [Item], dst: &str) -> Option<&'a Item> {
    list.iter().find(|i| i.dst.eq_ignore_ascii_case(dst))
}

/// Three-way merge against the list as of the last sync. A change on one side wins over no change; if both
/// changed, the sharing device (`theirs`) wins, except that a change always beats a removal. The order follows the
/// same rule: ours is used when only ours was changed.
fn merge(base: &[Item], mine: &[Item], theirs: &[Item]) -> Vec<Item> {
    // The order of the mirrors all three lists have, so that added and removed ones don't look like a move
    let order = |list: &[Item]| -> Vec<String> {
        list.iter()
            .filter(|i| [base, mine, theirs].iter().all(|l| lookup(l, &i.dst).is_some()))
            .map(|i| i.dst.to_ascii_lowercase())
            .collect()
    };
    let mine_leads = order(theirs) == order(base) && order(mine) != order(base);
    let (first, second) = if mine_leads { (mine, theirs) } else { (theirs, mine) };
    let mut names: Vec<&str> = first.iter().map(|i| i.dst.as_str()).collect();
    names.extend(second.iter().filter(|i| lookup(first, &i.dst).is_none()).map(|i| i.dst.as_str()));
    names
        .into_iter()
        .filter_map(|d| {
            let (b, m, t) = (lookup(base, d), lookup(mine, d), lookup(theirs, d));
            if m == t || t == b {
                m
            } else if m == b {
                t
            } else {
                t.or(m)
            }
            .cloned()
        })
        .collect()
}

fn apply(store: &Store, list: &[Item]) -> Result<()> {
    let have = items(store)?;
    for old in &have {
        if lookup(list, &old.dst).is_none() {
            store.remove_mirror(&old.dst, false)?;
        }
    }
    for i in list {
        parse_src(&i.src)?;
        validate_dst(&i.dst)?;
        match lookup(&have, &i.dst) {
            Some(old) => {
                if old.src != i.src {
                    store.set_source(&old.dst, &i.src)?;
                }
                store.set_enabled(&old.dst, i.enabled)?;
                store.set_issues(&old.dst, i.issues)?;
            }
            None => store.add_mirror(&Mirror { src: i.src.clone(), dst: i.dst.clone(), enabled: i.enabled, keep_files: false, issues: i.issues })?,
        }
    }
    store.set_order(&list.iter().map(|i| i.dst.clone()).collect::<Vec<_>>())?;
    sync::emit(Event::MirrorsChanged);
    Ok(())
}

// ---------- the sharing side ----------

fn handle(method: &str, args: &Value) -> Result<Value> {
    let Lan { store, engine } = lan()?;
    let text = |k: &str| args[k].as_str().ok_or_else(|| anyhow!("missing {k}"));
    let on = || args["on"].as_bool().unwrap_or(false);
    let idle = |dst: &str| match sync::current_mirror().as_deref() == Some(dst) {
        true => Err(anyhow!("{dst} is being checked right now. Try again afterwards.")),
        false => Ok(()),
    };
    // Only what is listed here can be done from another device. The token moves only if this device allows it.
    let may_share = || match setting("lan_give_account") == "1" {
        true => Ok(()),
        false => Err(anyhow!("Turn on sharing the GitHub sign-in on the other device first.")),
    };
    match method {
        "hello" => Ok(Value::Null),
        "settings" => Ok(shared_settings(store)?.into()),
        "apply_settings" => {
            apply_settings(store, args.as_object().context("no settings")?)?;
            Ok(Value::Null)
        }
        "history" => store.dump_history(),
        "merge_history" => {
            store.merge_history(args)?;
            Ok(Value::Null)
        }
        "token_get" => {
            may_share()?;
            Ok(token().into())
        }
        "token_offer" => {
            if token().is_empty() {
                may_share()?;
                take_token(text("token")?)?;
            }
            Ok(Value::Null)
        }
        "list" => Ok(serde_json::to_value(items(store)?)?),
        "apply" => {
            let expect: Vec<Item> = serde_json::from_value(args["expect"].clone())?;
            let next: Vec<Item> = serde_json::from_value(args["items"].clone())?;
            if items(store)? != expect {
                bail!("The list changed while syncing. It will be tried again.");
            }
            if let Some(d) = sync::current_mirror() {
                if lookup(&expect, &d) != lookup(&next, &d) {
                    idle(&d)?;
                }
            }
            apply(store, &next)?;
            Ok(Value::Null)
        }
        "state" => {
            let status = sync::statuses();
            let mirrors: Vec<Value> = store
                .list_mirrors()?
                .into_iter()
                .map(|m| {
                    let line = status.get(&m.dst).cloned().unwrap_or_else(|| if m.enabled { "Waiting".into() } else { "Off".into() });
                    json!({ "src": m.src, "dst": m.dst, "enabled": m.enabled, "issues": m.issues, "status": line })
                })
                .collect();
            Ok(json!({ "busy": sync::is_busy(), "current": sync::current_mirror(), "mirrors": mirrors }))
        }
        "check" => {
            if engine.token.lock().map(|t| t.is_empty()).unwrap_or(true) {
                bail!("The other device is not connected to GitHub.");
            }
            let settings = store.load_settings();
            if (settings.skip_metered && crate::metered::is_metered()) || (settings.respect_battery_saver && crate::battery::is_saving()) {
                bail!("The other device is holding checks back (metered connection or battery saver).");
            }
            let dst = args["dst"].as_str().map(String::from);
            let scope = |code, releases, issues| Some(Scope { code, releases, issues });
            let parts = match args["parts"].as_str() {
                Some("code") => scope(true, false, false),
                Some("releases") => scope(false, true, false),
                _ => None,
            };
            let cmd = match (dst, parts) {
                (d, Some(s)) => Cmd::CheckParts(d, s),
                (Some(d), None) => Cmd::CheckOne(d),
                (None, None) => Cmd::CheckNow,
            };
            engine.cmd_tx.send(cmd).map_err(|_| anyhow!("the engine has stopped"))?;
            Ok(Value::Null)
        }
        "stop" => {
            sync::request_stop();
            Ok(Value::Null)
        }
        "set_enabled" => {
            store.set_enabled(text("dst")?, on())?;
            sync::emit(Event::MirrorsChanged);
            Ok(Value::Null)
        }
        "set_source" => {
            idle(text("dst")?)?;
            store.set_source(text("dst")?, text("src")?)?;
            sync::emit(Event::MirrorsChanged);
            Ok(Value::Null)
        }
        _ => bail!("That can't be done from another device."),
    }
}

/// Only addresses of the local network (and VPNs such as Tailscale) are answered.
fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_private() || v.is_loopback() || v.is_link_local() || (v.octets()[0] == 100 && (64..128).contains(&v.octets()[1])),
        IpAddr::V6(v) => v.is_loopback(),
    }
}

/// Waits until sharing is switched on, so nothing listens on the network before that.
fn wait_for_sharing() {
    while setting("lan_share") != "1" {
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn serve() {
    let listener = loop {
        wait_for_sharing();
        match TcpListener::bind((Ipv4Addr::UNSPECIFIED, PORT)) {
            Ok(l) => break l,
            Err(e) => {
                if let Ok(mut g) = SERVE_ERROR.lock() {
                    *g = Some(format!("Could not share on port {PORT}: {e}"));
                }
                std::thread::sleep(Duration::from_secs(10));
            }
        }
    };
    if let Ok(mut g) = SERVE_ERROR.lock() {
        *g = None;
    }
    for stream in listener.incoming().flatten() {
        let local = stream.peer_addr().map(|a| is_local(a.ip())).unwrap_or(false);
        if !local || setting("lan_share") != "1" || OPEN.load(Ordering::SeqCst) >= 8 {
            continue; // dropping the stream closes it
        }
        OPEN.fetch_add(1, Ordering::SeqCst);
        std::thread::spawn(move || {
            answer(stream, &setting("lan_key"), handle).ok();
            OPEN.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

fn answer(mut s: TcpStream, code: &str, handle: impl Fn(&str, &Value) -> Result<Value>) -> Result<()> {
    timeouts(&s)?;
    let mut hello = [0u8; 20];
    s.read_exact(&mut hello)?;
    if &hello[..4] != MAGIC {
        bail!("not Git-Mirror");
    }
    let server = random()?;
    s.write_all(&server)?;
    let (up, down) = keys(code, &hello[4..], &server)?;
    let request: Value = serde_json::from_slice(&open(&up, read_frame(&mut s)?)?)?; // fails on a wrong code
    let out = match handle(request["method"].as_str().unwrap_or(""), &request["args"]) {
        Ok(v) => json!({ "ok": true, "value": v }),
        Err(e) => json!({ "ok": false, "error": format!("{e:#}") }),
    };
    write_frame(&mut s, &seal(&down, serde_json::to_vec(&out)?)?)
}

fn discovery() {
    let socket = loop {
        wait_for_sharing();
        match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, PORT)) {
            Ok(s) => break s,
            Err(_) => std::thread::sleep(Duration::from_secs(10)),
        }
    };
    let mut buf = [0u8; 64];
    loop {
        let Ok((n, from)) = socket.recv_from(&mut buf) else {
            std::thread::sleep(Duration::from_secs(1));
            continue;
        };
        if setting("lan_share") == "1" && is_local(from.ip()) && buf[..n] == [FIND, &tag(&setting("lan_key"))].concat() {
            socket.send_to(HERE, from).ok();
        }
    }
}

// ---------- the connecting side ----------

fn find(code: &str) -> Option<SocketAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.set_broadcast(true).ok()?;
    socket.set_read_timeout(Some(Duration::from_millis(1500))).ok()?;
    let ask = [FIND, &tag(code)].concat();
    // The all-ones broadcast, plus the usual /24 one for routers and systems that drop the first
    let mut targets = vec![Ipv4Addr::BROADCAST];
    if let Some(IpAddr::V4(ip)) = local_ip() {
        let [a, b, c, _] = ip.octets();
        targets.push(Ipv4Addr::new(a, b, c, 255));
    }
    for t in targets {
        socket.send_to(&ask, (t, PORT)).ok();
    }
    let mut buf = [0u8; 64];
    let (n, from) = socket.recv_from(&mut buf).ok()?;
    (&buf[..n] == HERE).then(|| SocketAddr::new(from.ip(), PORT))
}

fn resolve(text: &str) -> Result<SocketAddr> {
    let full = if text.contains(':') { text.to_string() } else { format!("{text}:{PORT}") };
    full.to_socket_addrs()?.find(|a| is_local(a.ip())).ok_or_else(|| anyhow!("{text} is not an address on your network."))
}

fn request(code: &str, addr: SocketAddr, method: &str, args: Value) -> Result<Value> {
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(4)).with_context(|| format!("Could not reach {addr}"))?;
    timeouts(&s)?;
    let client = random()?;
    s.write_all(&[&MAGIC[..], &client].concat())?;
    let mut server = [0u8; 16];
    s.read_exact(&mut server)?;
    let (up, down) = keys(code, &client, &server)?;
    write_frame(&mut s, &seal(&up, serde_json::to_vec(&json!({ "method": method, "args": args }))?)?)?;
    let reply = read_frame(&mut s).context("The other device did not accept the pairing code")?;
    let out: Value = serde_json::from_slice(&open(&down, reply)?)?;
    if out["ok"] != true {
        bail!("{}", out["error"].as_str().unwrap_or("The other device refused."));
    }
    Ok(out["value"].clone())
}

// ---------- codes, keys and frames ----------

fn random() -> Result<[u8; 16]> {
    let mut out = [0u8; 16];
    SystemRandom::new().fill(&mut out).map_err(|_| anyhow!("no random numbers available"))?;
    Ok(out)
}

fn new_code() -> Result<String> {
    // 32 symbols divide 256 evenly, so every symbol is equally likely
    Ok(group(random()?.iter().map(|b| ALPHABET[(b % 32) as usize] as char)))
}

fn group(chars: impl Iterator<Item = char>) -> String {
    let all: Vec<char> = chars.collect();
    all.chunks(4).map(|c| c.iter().collect::<String>()).collect::<Vec<_>>().join("-")
}

fn normalize(code: &str) -> Result<String> {
    let clean: Vec<char> = code
        .to_ascii_uppercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| match c {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect();
    if clean.len() != 16 || !clean.iter().all(|c| ALPHABET.contains(&(*c as u8))) {
        bail!("The pairing code is 16 letters and numbers.");
    }
    Ok(group(clean.into_iter()))
}

fn mac(code: &str, parts: &[&[u8]]) -> hmac::Tag {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, code.as_bytes()), &parts.concat())
}

fn tag(code: &str) -> Vec<u8> {
    mac(code, &[b"find"]).as_ref()[..8].to_vec()
}

fn keys(code: &str, client: &[u8], server: &[u8]) -> Result<(aead::LessSafeKey, aead::LessSafeKey)> {
    if code.is_empty() {
        bail!("no pairing code");
    }
    let key = |way: &[u8]| {
        aead::UnboundKey::new(&aead::CHACHA20_POLY1305, mac(code, &[way, client, server]).as_ref())
            .map(aead::LessSafeKey::new)
            .map_err(|_| anyhow!("could not make a key"))
    };
    Ok((key(b"up")?, key(b"down")?))
}

/// Each key seals exactly one message, so a fixed nonce is safe.
fn nonce() -> aead::Nonce {
    aead::Nonce::assume_unique_for_key([0; 12])
}

fn seal(key: &aead::LessSafeKey, mut data: Vec<u8>) -> Result<Vec<u8>> {
    key.seal_in_place_append_tag(nonce(), aead::Aad::empty(), &mut data).map_err(|_| anyhow!("could not encrypt"))?;
    Ok(data)
}

fn open(key: &aead::LessSafeKey, mut data: Vec<u8>) -> Result<Vec<u8>> {
    let len = key.open_in_place(nonce(), aead::Aad::empty(), &mut data).map_err(|_| anyhow!("The pairing code does not match."))?.len();
    data.truncate(len);
    Ok(data)
}

fn timeouts(s: &TcpStream) -> Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    s.set_write_timeout(Some(Duration::from_secs(10)))?;
    Ok(())
}

fn write_frame(s: &mut TcpStream, data: &[u8]) -> Result<()> {
    if data.len() > MAX_FRAME {
        bail!("too much data");
    }
    s.write_all(&(data.len() as u32).to_be_bytes())?;
    Ok(s.write_all(data)?)
}

fn read_frame(s: &mut TcpStream) -> Result<Vec<u8>> {
    let mut len = [0u8; 4];
    s.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        bail!("too much data");
    }
    let mut data = vec![0; len];
    s.read_exact(&mut data)?;
    Ok(data)
}

/// The address this device has on the local network. Nothing is sent to find it out.
fn local_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect(("10.255.255.255", 9)).or_else(|_| s.connect(("192.0.2.1", 9))).ok()?;
    Some(s.local_addr().ok()?.ip())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(dst: &str, src: &str) -> Item {
        Item { src: src.into(), dst: dst.into(), enabled: true, issues: false }
    }

    #[test]
    fn merging_keeps_changes_from_both_sides() {
        let base = [item("me/a", "o/a"), item("me/b", "o/b")];
        let mine = [item("me/a", "o/a2"), item("me/b", "o/b"), item("me/new", "o/n")];
        let theirs = [item("me/a", "o/a")]; // they removed b
        assert_eq!(merge(&base, &mine, &theirs), [item("me/a", "o/a2"), item("me/new", "o/n")]);
        // Never synced: both lists are joined
        assert_eq!(merge(&[], &mine[2..], &theirs).len(), 2);
    }

    #[test]
    fn a_new_order_on_either_side_is_kept() {
        let list = |names: &str| names.chars().map(|c| item(&format!("me/{c}"), "o/x")).collect::<Vec<_>>();
        let base = list("abc");
        assert_eq!(merge(&base, &list("cab"), &base), list("cab")); // moved here
        assert_eq!(merge(&base, &base, &list("cab")), list("cab")); // moved there
        assert_eq!(merge(&base, &list("cab"), &list("bac")), list("bac")); // both: the sharing device wins
        assert_eq!(merge(&base, &list("cab"), &list("abcd")), list("cabd")); // moved here, added there
        assert_eq!(merge(&base, &list("abcd"), &list("cab")), list("cabd")); // added here, moved there
        assert_eq!(merge(&base, &list("cb"), &base), list("cb")); // moved and removed here
        assert_eq!(merge(&[], &list("ba"), &list("ab")), list("ab")); // the first sync
    }

    #[test]
    fn a_link_carries_code_and_address() {
        assert_eq!(read_link("gitmirror://pair?code=AB&host=10.0.0.2"), ("AB".to_string(), "10.0.0.2".to_string()));
        assert_eq!(read_link(" AB-CD "), ("AB-CD".to_string(), String::new()));
        let dots = qr("gitmirror://pair?code=AB");
        assert_eq!(dots.len(), dots[0].len());
    }

    #[test]
    fn history_merges_without_doubling() {
        let dir = std::env::temp_dir().join(format!("gm-history-{}", std::process::id()));
        let store = Store::open(dir.join("a.db")).unwrap();
        let data = json!({ "runs": [["2026-01-01", "manual", 5, 1, 1, 1, 0, 10, 10, 0]], "synced": [["me/a", "v1", "s"]] });
        store.merge_history(&data).unwrap();
        store.merge_history(&data).unwrap();
        let all = store.dump_history().unwrap();
        assert_eq!((all["runs"].as_array().unwrap().len(), all["synced"].as_array().unwrap().len()), (1, 1));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn only_the_right_code_gets_an_answer() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let code = new_code().unwrap();
        assert_eq!(normalize(&code.to_lowercase()).unwrap(), code);
        let right = code.clone();
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                answer(s, &right, |m, _| Ok(json!(m))).ok();
            }
        });
        assert_eq!(request(&code, addr, "hello", json!({})).unwrap(), "hello");
        assert!(request(&new_code().unwrap(), addr, "hello", json!({})).is_err());
    }
}
