//! Getting two devices to know each other. The shared device shows six digits, the user types them on the other
//! one, and both end up with a long random key of their own, which every later connection uses (see lan.rs).
//!
//! Six digits are far too few to encrypt with: whoever recorded the exchange could try them all. SPAKE2 is made for
//! this. Neither side learns anything about the other's code except whether it was the same, so every guess needs
//! a live attempt, and those are few: three per code, one device at a time, with a growing pause after failures.
//! The QR code works the same way with a long random secret in place of the digits.
use crate::lan::{self, Peer};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub(crate) const MAGIC: &[u8; 4] = b"GMP1";
const TRIES: u8 = 3;
/// How long the code can be typed.
const PATIENCE: Duration = Duration::from_secs(120);

/// A device that wants to connect, and the code to type there.
struct Asking {
    name: String,
    code: String,
    stream: TcpStream,
}

/// This device is waiting for the user to type the code of a shared one.
struct Attempt {
    stream: TcpStream,
    peer: Peer,
    addr: SocketAddr,
}

static ASKING: Mutex<Option<Asking>> = Mutex::new(None);
static ATTEMPT: Mutex<Option<Attempt>> = Mutex::new(None);
/// Failed codes in a row, and until when no new one is shown.
static FAILED: Mutex<(u32, Option<Instant>)> = Mutex::new((0, None));
/// The secret in the QR code. It is used once.
static TICKET: Mutex<String> = Mutex::new(String::new());

fn open<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn new_code() -> Result<String> {
    let b = lan::random()?;
    Ok(format!("{:06}", u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) % 1_000_000))
}

fn new_key() -> Result<String> {
    Ok(lan::random()?.iter().chain(&lan::random()?).map(|b| format!("{b:02x}")).collect())
}

/// Easier to read in two halves.
fn spaced(code: &str) -> String {
    format!("{} {}", &code[..3], &code[3..])
}

fn names(client: &str, server: &str) -> (Identity, Identity) {
    (Identity::new(client.as_bytes()), Identity::new(server.as_bytes()))
}

// ---------- the shared device ----------

pub(crate) fn ticket() -> String {
    let mut t = open(&TICKET);
    if t.is_empty() {
        *t = new_key().unwrap_or_default();
    }
    t.clone()
}

/// Forgets open requests and earlier failures: sharing was switched on or off.
pub(crate) fn reset() {
    refuse();
    cancel();
    open(&TICKET).clear();
    *open(&FAILED) = (0, None);
}

/// The device that asks to connect right now, and the code to type on it.
pub(crate) fn asking() -> Option<(String, String)> {
    open(&ASKING).as_ref().map(|a| (a.name.clone(), spaced(&a.code)))
}

pub fn refuse() {
    if let Some(a) = open(&ASKING).take() {
        a.stream.shutdown(Shutdown::Both).ok(); // ends the wait for the code
    }
}

/// Answers a device that wants to be paired. The caller has read the magic bytes.
pub(crate) fn serve(mut s: TcpStream) -> Result<()> {
    let hello: Value = serde_json::from_slice(&lan::read_frame_of(&mut s, 4096)?)?;
    let from = Peer::read(&hello["from"]);
    if from.id.is_empty() {
        bail!("no id");
    }
    let by_picture = hello["qr"] == true;
    let secret = if by_picture { Ok(ticket()) } else { ask_user(&from, &s) };
    let problem = secret.as_ref().err().map(|e| e.to_string());
    lan::write_frame(&mut s, &serde_json::to_vec(&json!({ "from": Peer::me(), "error": problem }))?)?;
    let secret = secret?;
    if !by_picture {
        s.set_read_timeout(Some(PATIENCE))?;
    }
    let mut wrong = 0;
    let result = check(&mut s, &secret, &from, &lan::own_id(), if by_picture { 1 } else { TRIES }, &mut wrong);
    if !by_picture {
        let mut asking = open(&ASKING);
        if asking.as_ref().is_some_and(|a| a.code == secret) {
            *asking = None;
        }
    }
    match &result {
        Ok(true) => {
            open(&TICKET).clear();
            *open(&FAILED) = (0, None);
        }
        // Also when it hung up after a wrong one, or guessing would never lead to a pause
        _ if !by_picture && wrong > 0 => {
            let mut f = open(&FAILED);
            f.0 += 1;
            f.1 = Some(Instant::now() + Duration::from_secs(30 << f.0.min(7)));
        }
        _ => {}
    }
    result.map(drop)
}

/// Shows a new code. One device at a time, and not right after a wrong code.
fn ask_user(from: &Peer, s: &TcpStream) -> Result<String> {
    if let Some(left) = open(&FAILED).1.and_then(|t| t.checked_duration_since(Instant::now())) {
        bail!("The wrong code was entered too often. Try again in {} seconds.", left.as_secs() + 1);
    }
    let mut asking = open(&ASKING);
    if asking.is_some() {
        bail!("{} is already waiting for the code of another device.", lan::device_name());
    }
    let code = new_code()?;
    *asking = Some(Asking { name: from.name.clone(), code: code.clone(), stream: s.try_clone()? });
    drop(asking);
    let (title, text) = (format!("{} wants to connect", from.name), format!("Enter {} there. If this wasn't you, ignore it.", spaced(&code)));
    crate::sync::notify_user(title, text);
    Ok(code)
}

/// True when the other side proved that it has `secret`; it then got its key. False after too many wrong ones.
fn check(s: &mut TcpStream, secret: &str, from: &Peer, me: &str, tries: u8, wrong: &mut u8) -> Result<bool> {
    for left in (0..tries).rev() {
        let theirs = lan::read_frame_of(s, 64)?;
        let (a, b) = names(&from.id, me);
        let (state, mine) = Spake2::<Ed25519Group>::start_b(&Password::new(secret.as_bytes()), &a, &b);
        lan::write_frame(s, &mine)?;
        let proof = lan::read_frame_of(s, 256)?;
        let shared = state.finish(&theirs).map_err(|_| anyhow!("a bad message"))?;
        let (up, down) = session(&shared)?;
        if lan::open(&up, proof).is_ok_and(|p| p == from.id.as_bytes()) {
            let key = new_key()?;
            // Known here first, or the other side could connect before this one is ready
            lan::add_client(from, &key)?;
            lan::write_frame(s, &[&[1u8][..], &lan::seal(&down, key.into_bytes())?].concat())?;
            return Ok(true);
        }
        *wrong += 1;
        lan::write_frame(s, &[0, left])?;
    }
    Ok(false)
}

fn session(shared: &[u8]) -> Result<(ring::aead::LessSafeKey, ring::aead::LessSafeKey)> {
    let hex: String = shared.iter().map(|b| format!("{b:02x}")).collect();
    lan::keys(&hex, b"pair", b"pair")
}

// ---------- the device that connects ----------

fn begin(addr: SocketAddr, qr: bool) -> Result<(TcpStream, Peer)> {
    use std::io::Write;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(4)).with_context(|| format!("Could not reach {}", addr.ip()))?;
    lan::timeouts(&s)?;
    s.write_all(MAGIC)?;
    lan::write_frame(&mut s, &serde_json::to_vec(&json!({ "from": Peer::me(), "qr": qr }))?)?;
    let answer = lan::read_frame_of(&mut s, 4096)
        .map_err(|_| anyhow!("That device did not answer. It has to be shared, with the same version of Git-Mirror as this one."))?;
    let answer: Value = serde_json::from_slice(&answer)?;
    if let Some(e) = answer["error"].as_str() {
        bail!("{e}");
    }
    Ok((s, Peer::read(&answer["from"])))
}

enum Outcome {
    Key(String),
    /// Not the right secret, and how many more can be tried.
    Wrong(u8),
}

fn prove(s: &mut TcpStream, secret: &str, me: &str, server: &str) -> Result<Outcome> {
    let (a, b) = names(me, server);
    let (state, mine) = Spake2::<Ed25519Group>::start_a(&Password::new(secret.as_bytes()), &a, &b);
    lan::write_frame(s, &mine)?;
    let shared = state.finish(&lan::read_frame_of(s, 64)?).map_err(|_| anyhow!("a bad message"))?;
    let (up, down) = session(&shared)?;
    lan::write_frame(s, &lan::seal(&up, me.as_bytes().to_vec())?)?;
    let answer = lan::read_frame_of(s, 256)?;
    match answer.split_first() {
        Some((1, key)) => Ok(Outcome::Key(String::from_utf8(lan::open(&down, key.to_vec())?)?)),
        Some((0, [left])) => Ok(Outcome::Wrong(*left)),
        _ => bail!("an unexpected answer"),
    }
}

/// Asks a shared device to show a code. `enter` comes next.
pub fn ask(address: &str) -> Result<()> {
    lan::may_connect()?;
    cancel();
    let addr = lan::resolve(address.trim())?;
    let (stream, peer) = begin(addr, false)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    *open(&ATTEMPT) = Some(Attempt { stream, peer, addr });
    Ok(())
}

/// The name of the device whose code is waited for.
pub(crate) fn entering() -> Option<String> {
    open(&ATTEMPT).as_ref().map(|a| a.peer.name.clone())
}

pub fn cancel() {
    if let Some(a) = open(&ATTEMPT).take() {
        a.stream.shutdown(Shutdown::Both).ok();
    }
}

/// Connects with the code that the shared device shows. After a wrong one it can be entered again.
pub fn enter(code: &str) -> Result<()> {
    let digits: String = code.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        bail!("The code is 6 digits.");
    }
    let Some(mut a) = open(&ATTEMPT).take() else { bail!("Press Connect first.") };
    let name = a.peer.name.clone();
    let outcome = prove(&mut a.stream, &digits, &lan::own_id(), &a.peer.id);
    match outcome.map_err(|_| anyhow!("{name} ended the request. It was refused there, or took too long. Press Connect to try again."))? {
        Outcome::Key(key) => lan::paired_with(a.peer, a.addr, &key),
        Outcome::Wrong(0) => bail!("That code was wrong too. Press Connect again in a minute for a new one."),
        Outcome::Wrong(_) => {
            *open(&ATTEMPT) = Some(a);
            bail!("That is not the code {name} shows. Try again.")
        }
    }
}

/// Connects with the text of a scanned QR code.
pub fn scan(link: &str) -> Result<()> {
    lan::may_connect()?;
    cancel();
    let Some((secret, hosts)) = lan::read_link(link) else { bail!("That is not the QR code of a shared Git-Mirror.") };
    let mut problem = anyhow!("The other device is not connected to a network.");
    for addr in hosts.split(',').filter_map(|h| lan::resolve(h.trim()).ok()).filter(lan::answers) {
        match begin(addr, true) {
            Ok((mut s, peer)) => {
                return match prove(&mut s, &secret, &lan::own_id(), &peer.id)? {
                    Outcome::Key(key) => lan::paired_with(peer, addr, &key),
                    Outcome::Wrong(_) => bail!("That QR code was used already. Scan the one {} shows now.", peer.name),
                }
            }
            Err(e) => problem = e,
        }
    }
    Err(problem.context("Could not connect. Check that both devices are on the same network and that the firewall there lets Git-Mirror through"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn peer(id: &str) -> Peer {
        Peer::read(&json!({ "id": id, "name": "Phone", "version": "1.0.0" }))
    }

    fn ends() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (c, l.accept().unwrap().0)
    }

    #[test]
    fn codes_have_six_digits() {
        for _ in 0..50 {
            let c = new_code().unwrap();
            assert!(c.len() == 6 && c.bytes().all(|b| b.is_ascii_digit()));
        }
        assert_eq!(spaced("012345"), "012 345");
        assert!(enter("12345").unwrap_err().to_string().contains("6 digits"));
        assert!(enter("12a456").unwrap_err().to_string().contains("6 digits"));
    }

    #[test]
    fn wrong_codes_run_out() {
        let (mut client, mut server) = ends();
        let t = std::thread::spawn(move || check(&mut server, "123456", &peer("me"), "srv", TRIES, &mut 0).unwrap());
        for left in [2, 1, 0] {
            assert!(matches!(prove(&mut client, "123457", "me", "srv").unwrap(), Outcome::Wrong(l) if l == left));
        }
        assert!(!t.join().unwrap());
        assert!(prove(&mut client, "123456", "me", "srv").is_err()); // even the right one comes too late
    }

    #[test]
    fn the_right_code_only_counts_for_the_device_that_asked() {
        let (mut client, mut server) = ends();
        let t = std::thread::spawn(move || check(&mut server, "123456", &peer("someone-else"), "srv", 1, &mut 0).unwrap());
        assert!(matches!(prove(&mut client, "123456", "me", "srv").unwrap(), Outcome::Wrong(0)));
        assert!(!t.join().unwrap());
    }
}
