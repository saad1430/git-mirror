//! Only one Git Mirror runs at a time. The first copy listens on one of a few local ports; a later copy asks
//! each of them, and when one answers as Git Mirror it is asked to show its window and the new copy quits.
use eframe::egui;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

/// Tried in order, so another program holding one of them doesn't stop Git Mirror.
const PORTS: [u16; 3] = [41_430, 51_430, 61_430];
const ASK: &str = "git mirror by saad1430: show";
const ANSWER: &str = "git mirror by saad1430: running";

static CTX: OnceLock<egui::Context> = OnceLock::new();
/// A "show" request that arrived before the window existed.
static PENDING: AtomicBool = AtomicBool::new(false);

/// False when Git Mirror is already running; that copy has been asked to come to the front.
/// If every port belongs to some other program, this copy runs anyway.
pub fn claim() -> bool {
    let addr = |port| SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    if PORTS.iter().any(|&p| ask_running(addr(p))) {
        return false;
    }
    for (i, &port) in PORTS.iter().enumerate() {
        let Ok(listener) = TcpListener::bind(addr(port)) else { continue };
        // Two copies started together may land on different ports: the one on the later port gives way.
        if PORTS[..i].iter().any(|&p| ask_running(addr(p))) {
            return false;
        }
        std::thread::spawn(move || serve(listener));
        return true;
    }
    true
}

/// Called once the window exists, so requests can bring it forward.
pub fn attach(ctx: egui::Context) {
    CTX.set(ctx).ok();
    if PENDING.swap(false, Ordering::SeqCst) {
        show();
    }
}

fn ask_running(addr: SocketAddr) -> bool {
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(1)) else { return false };
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
    if writeln!(stream, "{ASK}").is_err() {
        return false;
    }
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).is_ok() && line.trim() == ANSWER
}

fn serve(listener: TcpListener) {
    for stream in listener.incoming().flatten() {
        stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
        let mut line = String::new();
        if BufReader::new(&stream).read_line(&mut line).is_err() || line.trim() != ASK {
            continue;
        }
        PENDING.store(true, Ordering::SeqCst);
        if CTX.get().is_some() && PENDING.swap(false, Ordering::SeqCst) {
            show();
        }
        (&stream).write_all(format!("{ANSWER}\n").as_bytes()).ok();
    }
}

fn show() {
    let Some(ctx) = CTX.get() else { return };
    #[cfg(windows)]
    crate::tray::show_window(); // also undoes "Hide to tray"
    #[cfg(not(windows))]
    {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }
    ctx.request_repaint();
}
