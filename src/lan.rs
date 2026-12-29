//! Two copies of Git-Mirror on the same network. A device that is **shared** is the server; one that is not is a
//! client: it lists the shared devices around it and gets into one with that device's pairing code. The client
//! keeps both mirror lists in step and can control the server. Both must run the same version: until they do,
//! nothing is synced and both say which one to update.
//!
//! The pairing code is an 80-bit random key. Each TCP connection carries one request and one answer,
//! sealed with ChaCha20-Poly1305 under keys made from that code and a fresh value from both sides, so
//! nothing can be read, changed or replayed. The GitHub token is never sent.
use crate::config::{parse_src, validate_dst, Mirror};
use crate::store::{Scope, Store};
use crate::sync::{self, Cmd, Engine, Event};
use crate::update::CURRENT;
use anyhow::{anyhow, bail, Context, Result};
use ring::rand::{SecureRandom, SystemRandom};
use ring::{aead, hmac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::cmp::Ordering as Order;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const PORT: u16 = 47615;
const MAGIC: &[u8; 4] = b"GM01";
const FIND: &[u8] = b"GMFIND1";
const HERE: &[u8] = b"GMHERE1";
/// "Who is shared here?" needs no code. The answer is only a name and a version; getting in takes the code.
const LIST: &[u8] = b"GMLIST1";
const LISTED: &[u8] = b"GMITEM1";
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
static NAME: Mutex<String> = Mutex::new(String::new());
/// The device this one is connected to, as it last answered.
static PEER: Mutex<Option<Peer>> = Mutex::new(None);
static ONLINE: AtomicBool = AtomicBool::new(false);
/// The devices that have used this one's code since it started.
static CLIENTS: Mutex<Vec<(Peer, Instant)>> = Mutex::new(Vec::new());
static FOUND: Mutex<Vec<(Found, Instant)>> = Mutex::new(Vec::new());
static SWEPT: Mutex<Option<Instant>> = Mutex::new(None);

/// Which of two devices has to be updated before they can work together.
#[derive(Clone, Copy, Serialize, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Versions {
    Same,
    UpdateThis,
    UpdateOther,
}

/// `theirs` is None for versions that did not say yet (0.10.3 and older).
fn versions(mine: &str, theirs: Option<&str>) -> Versions {
    match theirs {
        Some(t) if t == mine => Versions::Same,
        None => Versions::UpdateOther,
        Some(t) => match crate::update::compare(mine, t) {
            Some(Order::Equal) => Versions::Same,
            Some(Order::Greater) => Versions::UpdateOther,
            // A version this one can't read is most likely from a newer Git-Mirror
            Some(Order::Less) | None => Versions::UpdateThis,
        },
    }
}

/// The other end of a connection, as it described itself.
#[derive(Clone, PartialEq, Debug, Default)]
struct Peer {
    id: String,
    name: String,
    version: Option<String>,
}

impl Peer {
    fn me() -> Value {
        json!({ "id": own_id(), "name": device_name(), "version": CURRENT })
    }

    fn read(v: &Value) -> Self {
        let name = tidy(v["name"].as_str().unwrap_or(""));
        Self {
            id: tidy(v["id"].as_str().unwrap_or("")),
            name: if name.is_empty() { "The other device".into() } else { name },
            version: v["version"].as_str().map(tidy).filter(|v| !v.is_empty()),
        }
    }

    fn versions(&self) -> Versions {
        versions(CURRENT, self.version.as_deref())
    }

    /// What to update, in words that are right on either screen. None when both run the same version.
    fn advice(&self) -> Option<String> {
        let (me, theirs) = (device_name(), self.version.as_deref().unwrap_or("an older version"));
        let behind = match self.versions() {
            Versions::Same => return None,
            Versions::UpdateThis => &me,
            Versions::UpdateOther => &self.name,
        };
        Some(format!("{me} has Git-Mirror {CURRENT}, {} has {theirs}. Update Git-Mirror on {behind}, then they sync again.", self.name))
    }

    fn info(&self, online: bool) -> Device {
        Device { name: self.name.clone(), version: self.version.clone(), versions: self.versions(), advice: self.advice(), online }
    }
}

/// Another device, for the screens.
#[derive(Serialize, Clone)]
pub struct Device {
    pub name: String,
    pub version: Option<String>,
    pub versions: Versions,
    /// What to update, when the versions differ.
    pub advice: Option<String>,
    pub online: bool,
}

/// A shared device on this network. It can be connected to with its code.
#[derive(Serialize, Clone, PartialEq, Debug)]
pub struct Found {
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    pub versions: Versions,
    pub address: String,
}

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
    /// This device's own name and version, as other devices see them.
    pub name: String,
    pub version: &'static str,
    /// Connected to a shared device. Never true while this one is shared itself.
    pub paired: bool,
    /// The shared device, once it has answered since the start; `paired_name` is known earlier.
    pub peer: Option<Device>,
    pub paired_name: String,
    /// The devices that have connected to this one.
    pub clients: Vec<Device>,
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
        if is_client() && setting("lan_auto") != "0" && !sync::is_busy() {
            sync_now().ok(); // the outcome is kept for the screen
        }
    });
}

// ---------- what the screens call ----------

fn is_sharing() -> bool {
    setting("lan_share") == "1"
}

/// Connected to a shared device. A shared device is always the server, whatever it was connected to before.
fn is_client() -> bool {
    !is_sharing() && !setting("lan_peer").is_empty()
}

/// One line of printable text of a sensible length: names come from other devices.
fn tidy(text: &str) -> String {
    text.trim().chars().filter(|c| !c.is_control()).take(40).collect()
}

/// The name other devices see. Android sets it; computers use their own name.
pub fn set_device_name(name: &str) {
    if let Ok(mut n) = NAME.lock() {
        *n = tidy(name);
    }
}

pub fn device_name() -> String {
    let Ok(mut name) = NAME.lock() else { return "This device".into() };
    if name.is_empty() {
        let found = if cfg!(windows) {
            std::env::var("COMPUTERNAME").ok()
        } else if cfg!(target_os = "android") {
            None
        } else {
            let asked = std::process::Command::new("hostname").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
            asked.filter(|n| !n.trim().is_empty()).or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        };
        *name = tidy(found.as_deref().unwrap_or("").trim().trim_end_matches(".local"));
        if name.is_empty() {
            *name = if cfg!(target_os = "android") { "Android device" } else { "Computer" }.into();
        }
    }
    name.clone()
}

/// A random value that tells this device apart from others with the same name.
fn own_id() -> String {
    static LOCK: Mutex<()> = Mutex::new(());
    let _one = LOCK.lock();
    let mut id = setting("lan_id");
    if id.is_empty() {
        id = random().map(|b| b.iter().take(8).map(|b| format!("{b:02x}")).collect()).unwrap_or_default();
        put("lan_id", &id).ok();
    }
    id
}

pub fn info() -> Info {
    let sharing = is_sharing();
    let hosts: Vec<String> = if sharing { networks().iter().take(4).map(|ip| ip.to_string()).collect() } else { Vec::new() };
    let link = match (sharing, hosts.is_empty()) {
        (true, false) => format!("{LINK}code={}&host={}", setting("lan_key"), hosts.join(",")),
        (true, true) => format!("{LINK}code={}", setting("lan_key")),
        _ => String::new(),
    };
    let paired = is_client();
    let peer = PEER.lock().ok().and_then(|p| p.clone()).filter(|_| paired);
    let clients = CLIENTS.lock().map(|c| c.iter().map(|(p, seen)| p.info(seen.elapsed() < Duration::from_secs(90))).collect());
    Info {
        what: what(),
        give_account: setting("lan_give_account") == "1",
        qr: qr(&link),
        link,
        sharing,
        code: setting("lan_key"),
        address: hosts.first().cloned(),
        name: device_name(),
        version: CURRENT,
        paired,
        peer: peer.map(|p| p.info(ONLINE.load(Ordering::SeqCst))),
        paired_name: Some(setting("lan_peer_name")).filter(|n| !n.is_empty()).unwrap_or_else(|| "the other device".into()),
        clients: clients.unwrap_or_default(),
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
    if let Ok(mut c) = CLIENTS.lock() {
        c.clear();
    }
    put("lan_share", if on { "1" } else { "0" })
}

/// A new code disconnects every device that knows the old one.
pub fn reset_code() -> Result<()> {
    if let Ok(mut c) = CLIENTS.lock() {
        c.clear();
    }
    put("lan_key", &new_code()?)
}

pub fn set_auto(on: bool) -> Result<()> {
    put("lan_auto", if on { "1" } else { "0" })
}

/// Connects to a shared device with its code or pairing link. `address` may be empty: it is then found on the
/// network. A device with another version is remembered too, so that syncing starts once both are up to date.
pub fn pair(code: &str, address: &str) -> Result<()> {
    if is_sharing() {
        bail!("This device is shared. Turn off \"Share this device\" to connect to another one.");
    }
    let (code, from_link) = read_link(code);
    let code = normalize(&code)?;
    let given = if address.trim().is_empty() { from_link.as_str() } else { address.trim() };
    // An address from a link may be out of date, or be of a network this device is not on: then search as usual
    let usable = given.split(',').filter_map(|a| resolve(a.trim()).ok()).find(answers);
    let addr = match usable {
        Some(a) => a,
        None => find(&code, true).context(
            "No shared device with that code answered. Check that both are on the same network, that \"Share this device\" is on there, and that its firewall lets Git-Mirror through.",
        )?,
    };
    let (peer, result) = request(&code, addr, "hello", json!({}))?;
    result?;
    let _one = SYNC_LOCK.lock().map_err(|_| anyhow!("sync is unavailable"))?;
    put("lan_peer", &code)?;
    put("lan_addr", &addr.to_string())?;
    put("lan_settings_base", "")?;
    put("lan_base", "[]")?; // a first sync joins both lists and removes nothing
    if let Ok(mut last) = LAST.lock() {
        last.clear();
    }
    met(peer)
}

pub fn unpair() -> Result<()> {
    for key in ["lan_peer", "lan_addr", "lan_base", "lan_settings_base", "lan_peer_name"] {
        put(key, "")?;
    }
    if let Ok(mut p) = PEER.lock() {
        *p = None;
    }
    if let Ok(mut last) = LAST.lock() {
        last.clear();
    }
    Ok(())
}

/// Remembers what the shared device said about itself.
fn met(peer: Peer) -> Result<()> {
    if setting("lan_peer_name") != peer.name {
        put("lan_peer_name", &peer.name)?;
    }
    ONLINE.store(true, Ordering::SeqCst);
    if let Ok(mut p) = PEER.lock() {
        *p = Some(peer);
    }
    Ok(())
}

fn answers(a: &SocketAddr) -> bool {
    TcpStream::connect_timeout(a, Duration::from_millis(1500)).is_ok()
}

/// Runs a request on the paired device, looking for it again if its address changed.
pub fn remote(method: &str, args: Value) -> Result<Value> {
    if !is_client() {
        bail!("Connect to a device first.");
    }
    let code = setting("lan_peer");
    let ask = |method: &str, args: Value| -> Result<Result<Value>> {
        let saved: Option<SocketAddr> = setting("lan_addr").parse().ok();
        let addr = match saved.filter(answers) {
            Some(a) => a,
            None => {
                // Asking every address of the network is for people who are waiting, so rarely done from here
                let a = find(&code, sweep_due(Duration::from_secs(600))).with_context(|| {
                    format!("{} was not found on this network. It has to be on, and shared.", info_name())
                })?;
                put("lan_addr", &a.to_string())?;
                a
            }
        };
        let (peer, result) = request(&code, addr, method, args)?;
        met(peer)?;
        Ok(result)
    };
    let same = || PEER.lock().map(|p| p.as_ref().is_some_and(|p| p.versions() == Versions::Same)).unwrap_or(false);
    let run = || {
        // Older versions don't refuse by themselves, so the version is settled before anything else is asked
        if !same() {
            ask("hello", json!({}))??;
        }
        if let Some(advice) = PEER.lock().ok().and_then(|p| p.as_ref().and_then(Peer::advice)) {
            return Ok(Err(anyhow!(advice)));
        }
        ask(method, args)
    };
    match run() {
        Ok(result) => result,
        Err(e) => {
            ONLINE.store(false, Ordering::SeqCst);
            Err(e)
        }
    }
}

fn info_name() -> String {
    Some(setting("lan_peer_name")).filter(|n| !n.is_empty()).unwrap_or_else(|| "The other device".into())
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
                    let line = sync::shown_status(&m.dst, m.enabled, status.get(&m.dst).map(String::as_str));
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
    while !is_sharing() {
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
        if !local || !is_sharing() || OPEN.load(Ordering::SeqCst) >= 8 {
            continue; // dropping the stream closes it
        }
        OPEN.fetch_add(1, Ordering::SeqCst);
        std::thread::spawn(move || {
            answer(stream, &setting("lan_key"), serve_client).ok();
            OPEN.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

/// Runs what a device that knows the code asked for, if it has the same version.
fn serve_client(from: Peer, method: &str, args: &Value) -> Result<Value> {
    let advice = from.advice();
    if let Ok(mut all) = CLIENTS.lock() {
        all.retain(|(p, _)| p.id != from.id); // versions too old to send an id share one line
        all.insert(0, (from, Instant::now()));
        all.truncate(8);
    }
    match advice {
        Some(a) if method != "hello" => Err(anyhow!(a)),
        _ => handle(method, args),
    }
}

fn answer(mut s: TcpStream, code: &str, handle: impl Fn(Peer, &str, &Value) -> Result<Value>) -> Result<()> {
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
    let out = match handle(Peer::read(&request["from"]), request["method"].as_str().unwrap_or(""), &request["args"]) {
        Ok(v) => json!({ "ok": true, "value": v, "from": Peer::me() }),
        Err(e) => json!({ "ok": false, "error": format!("{e:#}"), "from": Peer::me() }),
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
        if !is_sharing() || !is_local(from.ip()) {
            continue;
        }
        if &buf[..n] == LIST {
            socket.send_to(&[LISTED, Peer::me().to_string().as_bytes()].concat(), from).ok();
        } else if buf[..n] == [FIND, &tag(&setting("lan_key"))].concat() {
            socket.send_to(HERE, from).ok();
        }
    }
}

// ---------- the connecting side ----------

/// True when it is time to ask every address again, instead of only calling out to the whole network.
fn sweep_due(every: Duration) -> bool {
    let Ok(mut last) = SWEPT.lock() else { return false };
    let due = last.is_none_or(|t| t.elapsed() >= every);
    if due {
        *last = Some(Instant::now());
    }
    due
}

/// Sends a question to every network this device is on and passes on each answer until `done` says so, or about a
/// second has gone by. `sweep` also asks each address by itself: many phones and routers drop broadcasts.
fn call_out(question: &[u8], sweep: bool, mut done: impl FnMut(&[u8], SocketAddr) -> bool) {
    let mut sockets = Vec::new();
    for ip in networks() {
        let Ok(socket) = UdpSocket::bind((ip, 0)) else { continue };
        socket.set_broadcast(true).ok();
        if socket.set_read_timeout(Some(Duration::from_millis(40))).is_err() {
            continue;
        }
        // The all-ones broadcast, plus the usual /24 one for routers and systems that drop the first
        let [a, b, c, own] = ip.octets();
        for to in [Ipv4Addr::BROADCAST, Ipv4Addr::new(a, b, c, 255)] {
            socket.send_to(question, (to, PORT)).ok();
        }
        if sweep && ip.is_private() {
            for d in (1..255).filter(|d| *d != own) {
                socket.send_to(question, (Ipv4Addr::new(a, b, c, d), PORT)).ok();
            }
        }
        // This computer may run the shared copy itself
        socket.send_to(question, (ip, PORT)).ok();
        sockets.push(socket);
    }
    let end = Instant::now() + Duration::from_millis(1200);
    let mut buf = [0u8; 512];
    while Instant::now() < end && !sockets.is_empty() {
        for socket in &sockets {
            // Errors are normal here: Windows reports each address that refused the question
            if let Ok((n, from)) = socket.recv_from(&mut buf) {
                if is_local(from.ip()) && done(&buf[..n], from) {
                    return;
                }
            }
        }
    }
}

/// The shared devices on this network. Takes about a second, so not for the screen's own thread.
pub fn search() -> Vec<Found> {
    if is_sharing() {
        return Vec::new();
    }
    let own = own_id();
    call_out(LIST, sweep_due(Duration::from_secs(20)), |answer, from| {
        let peer = answer.strip_prefix(LISTED).and_then(|t| serde_json::from_slice::<Value>(t).ok()).map(|v| Peer::read(&v));
        if let Some(p) = peer.filter(|p| !p.id.is_empty() && p.id != own) {
            let found = Found { versions: p.versions(), id: p.id, name: p.name, version: p.version, address: from.ip().to_string() };
            if let Ok(mut all) = FOUND.lock() {
                all.retain(|(f, _)| f.id != found.id);
                all.push((found, Instant::now()));
            }
        }
        false
    });
    let Ok(mut all) = FOUND.lock() else { return Vec::new() };
    all.retain(|(_, seen)| seen.elapsed() < Duration::from_secs(30)); // one lost answer doesn't make it vanish
    all.sort_by(|(a, _), (b, _)| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    all.iter().map(|(f, _)| f.clone()).collect()
}

/// The shared device with this code.
fn find(code: &str, sweep: bool) -> Option<SocketAddr> {
    let mut found = None;
    call_out(&[FIND, &tag(code)].concat(), sweep, |answer, from| {
        if answer == HERE {
            found = Some(SocketAddr::new(from.ip(), PORT));
        }
        found.is_some()
    });
    found
}

fn resolve(text: &str) -> Result<SocketAddr> {
    let full = if text.contains(':') { text.to_string() } else { format!("{text}:{PORT}") };
    full.to_socket_addrs()?.find(|a| is_local(a.ip())).ok_or_else(|| anyhow!("{text} is not an address on your network."))
}

/// Who answered, and what they said to the request. The outer error means that nobody with that code answered.
fn request(code: &str, addr: SocketAddr, method: &str, args: Value) -> Result<(Peer, Result<Value>)> {
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(4)).with_context(|| format!("Could not reach {addr}"))?;
    timeouts(&s)?;
    let client = random()?;
    s.write_all(&[&MAGIC[..], &client].concat())?;
    let mut server = [0u8; 16];
    s.read_exact(&mut server)?;
    let (up, down) = keys(code, &client, &server)?;
    write_frame(&mut s, &seal(&up, serde_json::to_vec(&json!({ "method": method, "args": args, "from": Peer::me() }))?)?)?;
    let reply = read_frame(&mut s).map_err(|_| anyhow!("The other device did not accept the code. Check it, and that it has not been changed there."))?;
    let out: Value = serde_json::from_slice(&open(&down, reply)?)?;
    let result = match out["ok"] == true {
        true => Ok(out["value"].clone()),
        false => Err(anyhow!("{}", out["error"].as_str().unwrap_or("The other device refused."))),
    };
    Ok((Peer::read(&out["from"]), result))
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

/// This device's addresses on local networks, the one it reaches the internet through first and VPNs last.
fn networks() -> Vec<Ipv4Addr> {
    static KNOWN: Mutex<Option<(Instant, Vec<Ipv4Addr>)>> = Mutex::new(None);
    let Ok(mut known) = KNOWN.lock() else { return Vec::new() };
    if let Some((at, list)) = known.as_ref() {
        if at.elapsed() < Duration::from_secs(5) {
            return list.clone();
        }
    }
    // Nothing is sent to find this out
    let main = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).and_then(|s| s.connect(("192.0.2.1", 9)).and_then(|()| s.local_addr())).ok();
    let main = main.and_then(|a| if let IpAddr::V4(v) = a.ip() { Some(v) } else { None });
    let mut list: Vec<Ipv4Addr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| if let IpAddr::V4(v) = i.ip() { Some(v) } else { None })
        .chain(main)
        .filter(|v| is_local(IpAddr::V4(*v)) && !v.is_loopback() && !v.is_link_local())
        .collect();
    list.sort_by_key(|v| (!v.is_private(), Some(*v) != main, *v));
    list.dedup();
    *known = Some((Instant::now(), list.clone()));
    list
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
    fn the_device_that_is_behind_is_named() {
        assert_eq!(versions("0.10.4", Some("0.10.4")), Versions::Same);
        assert_eq!(versions("0.10.4", Some("0.10.3")), Versions::UpdateOther);
        assert_eq!(versions("0.10.4-rc1", Some("0.10.4")), Versions::UpdateThis);
        assert_eq!(versions("0.10.4", None), Versions::UpdateOther); // too old to say
        let other = |v: Option<&str>| Peer { id: "x".into(), name: "Phone".into(), version: v.map(String::from) };
        assert_eq!(other(Some(CURRENT)).advice(), None);
        assert!(other(Some("0.1.0")).advice().unwrap().contains("Update Git-Mirror on Phone"));
        assert!(!other(Some("999.0.0")).advice().unwrap().contains("Update Git-Mirror on Phone"));
    }

    #[test]
    fn another_version_can_say_hello_and_nothing_else() {
        let old = || Peer { id: "old".into(), name: "Phone".into(), version: Some("0.1.0".into()) };
        let refused = |m: &str| serve_client(old(), m, &json!({})).unwrap_err().to_string();
        assert!(refused("token_get").contains("Update Git-Mirror on Phone"));
        assert!(refused("apply").contains("Update Git-Mirror on Phone"));
        assert_eq!(CLIENTS.lock().unwrap().iter().filter(|(p, _)| p.id == "old").count(), 1); // listed once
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
                answer(s, &right, |_, m, _| Ok(json!(m))).ok();
            }
        });
        let (peer, said) = request(&code, addr, "hello", json!({})).unwrap();
        assert_eq!((said.unwrap(), peer.versions()), (json!("hello"), Versions::Same));
        assert!(request(&new_code().unwrap(), addr, "hello", json!({})).is_err());
    }
}
