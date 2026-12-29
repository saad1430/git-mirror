//! What connected devices show each other while they are connected: the console, the status of each mirror and
//! what is running, plus checks that one starts on the other. The client asks the shared device about once a
//! second (see lan.rs); question and answer have the same shape, so both sides end up with the same picture.
//!
//! Each side numbers what it reports and says up to which number it has the other's, so a lost answer only means
//! that the same lines are sent again, and nothing is shown twice.
use crate::store::Scope;
use crate::sync::{self, Event};
use crate::lan;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Reported lines kept for a device that connects later or was away for a moment.
const KEEP: usize = 2000;
/// How many of them a newly connected device gets, and the most that one answer carries.
const FIRST: usize = 300;
const MOST: usize = 500;
/// A device that has been silent this long is no longer connected.
const SILENT: Duration = Duration::from_secs(8);
/// A check asked for on a device that did not pick it up in this time is dropped: it would come as a surprise.
const ASK_LASTS: Duration = Duration::from_secs(20);

/// What a device is doing.
#[derive(Clone, Serialize, Deserialize, Default, Debug, PartialEq)]
#[serde(default)]
pub struct Side {
    pub id: String,
    pub name: String,
    pub busy: bool,
    pub current: Option<String>,
    pub queued: Vec<String>,
    pub progress: Option<(String, Option<f32>)>,
}

/// A console line, or with `dst` the status of that mirror. `age` in milliseconds, as clocks differ.
#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct Line {
    n: u64,
    age: u64,
    dst: Option<String>,
    text: String,
}

/// Something the other device should do: "check" or "stop".
#[derive(Clone, Serialize, Deserialize)]
struct Ask {
    n: u64,
    method: String,
    args: Value,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub(crate) struct Packet {
    side: Side,
    /// Differs each time the program starts, as the numbers start again then.
    run: u32,
    lines: Vec<Line>,
    asks: Vec<Ask>,
    /// The receiver's run, and how far its lines and requests have arrived here.
    your_run: u32,
    have: u64,
    did: u64,
    /// Changes whenever the mirror list does.
    pub(crate) list: String,
}

impl Packet {
    pub(crate) fn id(&self) -> &str {
        &self.side.id
    }
}

/// How far the exchange with one device is.
#[derive(Default)]
struct Position {
    id: String,
    run: u32,
    have: u64,
    did: u64,
    they_have: u64,
    they_did: u64,
}

/// A request on its way to the device `to`.
struct Waiting {
    to: String,
    at: Instant,
    ask: Ask,
}

struct Reported {
    n: u64,
    at: Instant,
    dst: Option<String>,
    text: String,
}

struct Shown {
    at: Instant,
    /// What this device itself last said about the mirror.
    own: Option<String>,
}

static REPORTED: Mutex<(u64, VecDeque<Reported>)> = Mutex::new((0, VecDeque::new()));
static PROGRESS: Mutex<Option<(String, Option<f32>)>> = Mutex::new(None);
static POSITIONS: Mutex<Vec<Position>> = Mutex::new(Vec::new());
static LINKED: Mutex<Vec<(Side, Instant)>> = Mutex::new(Vec::new());
/// The last number given out, and what is still to be done.
static ASKED: Mutex<(u64, Vec<Waiting>)> = Mutex::new((0, Vec::new()));
static STATUS: OnceLock<Mutex<HashMap<String, Shown>>> = OnceLock::new();
static HURRY: AtomicBool = AtomicBool::new(false);

/// A panic elsewhere must not end the exchange for good.
fn open<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn status() -> MutexGuard<'static, HashMap<String, Shown>> {
    open(STATUS.get_or_init(Default::default))
}

fn run() -> u32 {
    static RUN: OnceLock<u32> = OnceLock::new();
    *RUN.get_or_init(|| lan::random().map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) | 1).unwrap_or(1))
}

// ---------- what this device reports ----------

/// Called for everything that happens on this device itself.
pub(crate) fn record(e: &Event) {
    let (dst, text) = match e {
        Event::Log(t) => (None, t),
        Event::Status { dst, text } => {
            status().insert(dst.clone(), Shown { at: Instant::now(), own: Some(text.clone()) });
            (Some(dst.clone()), text)
        }
        Event::Progress { label, frac } => {
            *open(&PROGRESS) = Some((label.clone(), *frac));
            return;
        }
        Event::ProgressClear => {
            *open(&PROGRESS) = None;
            return;
        }
        Event::Busy(_) => {
            HURRY.store(true, Ordering::SeqCst);
            return;
        }
        _ => return,
    };
    let mut r = open(&REPORTED);
    r.0 += 1;
    let n = r.0;
    r.1.push_back(Reported { n, at: Instant::now(), dst, text: text.clone() });
    if r.1.len() > KEEP {
        r.1.pop_front();
    }
}

fn own_side() -> Side {
    let busy = sync::is_busy();
    Side {
        id: lan::own_id(),
        name: lan::device_name(),
        busy,
        current: sync::current_mirror(),
        queued: sync::queued(),
        progress: open(&PROGRESS).clone().filter(|_| busy),
    }
}

/// The lines after number `have`. A device that has none yet gets the last ones only.
fn lines_after(have: u64) -> Vec<Line> {
    let r = open(&REPORTED);
    let skip = match have {
        0 => r.1.len().saturating_sub(FIRST),
        _ => r.1.partition_point(|l| l.n <= have),
    };
    r.1.iter()
        .skip(skip)
        .take(MOST)
        .map(|l| Line { n: l.n, age: l.at.elapsed().as_millis() as u64, dst: l.dst.clone(), text: l.text.clone() })
        .collect()
}

/// Everything the device `to` has not seen yet.
pub(crate) fn pack(to: &str) -> Packet {
    let (your_run, have, did, they_have, they_did) =
        open(&POSITIONS).iter().find(|p| p.id == to).map(|p| (p.run, p.have, p.did, p.they_have, p.they_did)).unwrap_or_default();
    let mut asked = open(&ASKED);
    asked.1.retain(|w| w.at.elapsed() < ASK_LASTS && (w.to != to || w.ask.n > they_did));
    let asks = asked.1.iter().filter(|w| w.to == to).map(|w| w.ask.clone()).collect();
    drop(asked);
    Packet { side: own_side(), run: run(), lines: lines_after(they_have), asks, your_run, have, did, list: lan::list_mark() }
}

// ---------- what the other one reports ----------

/// Shows what another device reported, and does what it asked for.
pub(crate) fn take(p: Packet) {
    if p.side.id.is_empty() {
        return;
    }
    let name = p.side.name.clone();
    let (lines, asks) = {
        let mut all = open(&POSITIONS);
        let at = all.iter().position(|x| x.id == p.side.id).unwrap_or_else(|| {
            all.push(Position { id: p.side.id.clone(), ..Default::default() });
            all.len() - 1
        });
        let x = &mut all[at];
        if x.run != p.run {
            (x.run, x.have, x.did) = (p.run, 0, 0);
        }
        (x.they_have, x.they_did) = if p.your_run == run() { (p.have, p.did) } else { (0, 0) };
        let lines: Vec<Line> = p.lines.into_iter().filter(|l| l.n > x.have).collect();
        let asks: Vec<Ask> = p.asks.into_iter().filter(|a| a.n > x.did).collect();
        x.have = lines.iter().map(|l| l.n).max().unwrap_or(x.have);
        x.did = asks.iter().map(|a| a.n).max().unwrap_or(x.did);
        (lines, asks)
    };
    let new = {
        let mut all = open(&LINKED);
        let before = all.len();
        all.retain(|(s, _)| s.id != p.side.id);
        let new = all.len() == before;
        all.push((p.side, Instant::now()));
        all.sort_by(|(a, _), (b, _)| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        new
    };
    if new {
        sync::show(Event::Log(format!("Connected to {name}. What it does shows up here too, marked [{name}].")));
    }
    for l in lines {
        match l.dst {
            None => sync::show(Event::Log(marked(&name, &l.text))),
            Some(dst) => {
                // Whichever device said something about this mirror last is right
                let at = Instant::now().checked_sub(Duration::from_millis(l.age)).unwrap_or_else(Instant::now);
                let mut all = status();
                if all.get(&dst).is_some_and(|s| s.at > at) {
                    continue;
                }
                let own = all.remove(&dst).and_then(|s| s.own);
                all.insert(dst.clone(), Shown { at, own });
                drop(all);
                sync::show(Event::Status { dst, text: l.text });
            }
        }
    }
    for a in asks {
        if let Err(e) = lan::do_asked(&a.method, &a.args) {
            sync::log(format!("{name} asked for something here that could not be done: {e:#}"));
        }
    }
}

/// Console lines of another device, each with its name in front.
fn marked(name: &str, text: &str) -> String {
    text.split('\n').map(|l| if l.trim().is_empty() { String::new() } else { format!("[{name}] {l}") }).collect::<Vec<_>>().join("\n")
}

// ---------- who is connected ----------

/// The devices that are connected right now, whichever side connected.
pub fn linked() -> Vec<Side> {
    open(&LINKED).iter().filter(|(_, seen)| seen.elapsed() < SILENT).map(|(s, _)| s.clone()).collect()
}

/// Whether another device has this mirror waiting in its check.
pub(crate) fn queued_elsewhere(dst: &str) -> bool {
    open(&LINKED).iter().any(|(s, seen)| s.busy && seen.elapsed() < SILENT && s.queued.iter().any(|q| q == dst))
}

/// Ends the connection with the devices `which` picks, so that nothing keeps looking as if it still ran.
fn part(which: impl Fn(&Side, &Instant) -> bool) {
    let mut gone = Vec::new();
    open(&LINKED).retain(|(s, seen)| {
        let ends = which(s, seen);
        if ends {
            gone.push(s.clone());
        }
        !ends
    });
    for s in gone {
        sync::show(Event::Log(format!("No longer connected to {}.", s.name)));
        open(&ASKED).1.retain(|w| w.to != s.id);
        if let Some(dst) = s.current.filter(|_| s.busy) {
            let own = status().get(&dst).and_then(|x| x.own.clone());
            let text = own.unwrap_or_else(|| format!("Was being checked on {}", s.name));
            sync::show(Event::Status { dst, text });
        }
    }
}

pub(crate) fn part_all() {
    part(|_, _| true);
}

pub(crate) fn part_from(id: &str) {
    part(|s, _| s.id == id);
}

// ---------- doing something on the other device ----------

fn ask(id: &str, method: &str, args: Value) -> Result<()> {
    if lan::is_client() {
        // The shared device can be asked directly, so a refusal is known at once
        lan::remote(method, args)?;
    } else {
        let mut all = open(&ASKED);
        all.0 += 1;
        let n = all.0;
        all.1.push(Waiting { to: id.to_string(), at: Instant::now(), ask: Ask { n, method: method.to_string(), args } });
    }
    HURRY.store(true, Ordering::SeqCst);
    Ok(())
}

/// Starts a check on a connected device: of one mirror or all, and of the parts in `scope`. Takes a moment.
pub fn check_on(id: &str, dst: Option<&str>, scope: Scope) -> Result<()> {
    ask(id, "check", json!({ "dst": dst, "code": scope.code, "releases": scope.releases, "issues": scope.issues }))
}

/// Stops whatever is running, here and on the connected devices.
pub fn stop_everywhere() {
    if sync::is_busy() {
        sync::request_stop();
    }
    for s in linked().into_iter().filter(|s| s.busy) {
        std::thread::spawn(move || {
            if let Err(e) = ask(&s.id, "stop", json!({})) {
                sync::log(format!("Could not stop the check on {}: {e:#}", s.name));
            }
        });
    }
}

// ---------- the exchange ----------

/// Keeps the connection going for as long as the program runs.
pub(crate) fn start() {
    std::thread::spawn(|| {
        let mut misses = 0u32;
        loop {
            part(|_, seen| seen.elapsed() >= SILENT);
            let wait = if !lan::is_client() {
                misses = 0;
                1000
            } else if exchange().is_ok() {
                misses = 0;
                // Close to live while something happens, and easy on a phone's battery while nothing does
                if sync::is_busy() || linked().iter().any(|s| s.busy) { 1000 } else { 2000 }
            } else {
                misses += 1;
                if misses < 3 { 2000 } else { 10_000 }
            };
            let until = Instant::now() + Duration::from_millis(wait);
            while Instant::now() < until && !HURRY.swap(false, Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    });
}

/// Asks for the next exchange now instead of in a moment.
pub(crate) fn hurry() {
    HURRY.store(true, Ordering::SeqCst);
}

fn exchange() -> Result<()> {
    let to = lan::peer_id();
    let answer: Packet = serde_json::from_value(lan::remote("live", serde_json::to_value(pack(&to))?)?)?;
    if !lan::is_client() {
        return Ok(()); // disconnected while the answer was on its way
    }
    let theirs = answer.list.clone();
    take(answer);
    lan::follow_list(&theirs);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(id: &str, run_no: u32, lines: Vec<Line>) -> Packet {
        Packet { side: Side { id: id.into(), name: "Phone".into(), ..Default::default() }, run: run_no, lines, your_run: run(), ..Default::default() }
    }

    fn line(n: u64) -> Line {
        Line { n, text: format!("line {n}"), ..Default::default() }
    }

    fn have(id: &str) -> u64 {
        pack(id).have
    }

    #[test]
    fn lines_arrive_once_and_start_again_with_the_other_program() {
        take(from("t-once", 5, vec![line(1), line(2)]));
        assert_eq!(have("t-once"), 2);
        take(from("t-once", 5, vec![line(2), line(3)])); // 2 was sent again because an answer was lost
        assert_eq!(have("t-once"), 3);
        take(from("t-once", 5, vec![]));
        assert_eq!(have("t-once"), 3);
        take(from("t-once", 6, vec![line(1)])); // the other program was restarted
        assert_eq!(have("t-once"), 1);
        assert!(linked().iter().any(|s| s.id == "t-once"));
        part_from("t-once");
        assert!(!linked().iter().any(|s| s.id == "t-once"));
    }

    #[test]
    fn a_request_is_sent_until_it_was_done() {
        open(&ASKED).1.push(Waiting { to: "t-ask".into(), at: Instant::now(), ask: Ask { n: 7, method: "stop".into(), args: json!({}) } });
        assert_eq!(pack("t-ask").asks.len(), 1);
        assert_eq!(pack("t-ask").asks.len(), 1); // the answer may have been lost
        assert!(pack("t-someone-else").asks.is_empty());
        take(Packet { did: 7, ..from("t-ask", 1, vec![]) });
        assert!(pack("t-ask").asks.is_empty());
    }

    #[test]
    fn the_newest_status_wins() {
        let said = |age| Line { n: age, age, dst: Some("me/t-status".into()), text: "theirs".into() };
        record(&Event::Status { dst: "me/t-status".into(), text: "mine".into() });
        let at = status()["me/t-status"].at;
        take(from("t-status", 1, vec![said(60_000)]));
        assert_eq!(status()["me/t-status"].at, at); // older than what is shown
        std::thread::sleep(Duration::from_millis(5));
        take(from("t-status", 2, vec![Line { age: 0, n: 1, ..said(1) }]));
        assert!(status()["me/t-status"].at > at);
        assert_eq!(status()["me/t-status"].own.as_deref(), Some("mine"));
    }

    #[test]
    fn marks_every_line() {
        assert_eq!(marked("Phone", "\n[v1]\n  done"), "\n[Phone] [v1]\n[Phone]   done");
    }
}
