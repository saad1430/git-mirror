//! System tray icon: hide the window to the tray and control Git-Mirror from its menu.
//! Windows only; elsewhere the calls fall back to plain window minimizing.
#[cfg(windows)]
use crate::sync::Cmd;
use crate::sync::CmdSender;
use eframe::egui;

/// Whether this system has a tray icon feature in Git-Mirror (Windows only for now).
pub const AVAILABLE: bool = cfg!(windows);

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::sync;
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{SetForegroundWindow, ShowWindow, SW_HIDE, SW_RESTORE, SW_SHOW};

    static HWND_RAW: AtomicIsize = AtomicIsize::new(0);
    static CMD: OnceLock<Mutex<CmdSender>> = OnceLock::new();
    static CTX: OnceLock<egui::Context> = OnceLock::new();
    static STORE: OnceLock<crate::store::Store> = OnceLock::new();

    // The tray and its menu items belong to the main thread, which is also where their events arrive.
    thread_local! {
        static TRAY: RefCell<Option<(TrayIcon, MenuItem)>> = const { RefCell::new(None) };
    }

    fn hwnd() -> Option<HWND> {
        let raw = HWND_RAW.load(Ordering::SeqCst);
        (raw != 0).then(|| HWND(raw as *mut _))
    }

    pub fn show_window() {
        if let Some(h) = hwnd() {
            unsafe {
                let _ = ShowWindow(h, SW_SHOW);
                let _ = ShowWindow(h, SW_RESTORE);
                let _ = SetForegroundWindow(h);
            }
        }
        if let Some(c) = CTX.get() {
            c.request_repaint();
        }
    }

    pub fn hide_window(_ctx: &egui::Context) {
        if let Some(h) = hwnd() {
            unsafe {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
    }

    /// Removes the tray icon (so no ghost icon stays behind) and quits.
    fn quit() -> ! {
        if let (Some(h), Some(store)) = (hwnd(), STORE.get()) {
            crate::window::save(store, h.0 as isize);
        }
        TRAY.with(|t| t.borrow_mut().take());
        std::process::exit(0)
    }

    pub fn shutdown() {
        TRAY.with(|t| t.borrow_mut().take());
    }

    pub fn init(hwnd_raw: Option<isize>, cmd_tx: CmdSender, ctx: egui::Context, store: crate::store::Store) {
        let Some(raw) = hwnd_raw else { return };
        STORE.set(store).ok();
        HWND_RAW.store(raw, Ordering::SeqCst);
        CMD.set(Mutex::new(cmd_tx)).ok();
        CTX.set(ctx).ok();

        let open = MenuItem::with_id("open", "Open Git-Mirror", true, None);
        let check = MenuItem::with_id("check", "Check again", true, None);
        let exit = MenuItem::with_id("exit", "Exit", true, None);
        let force = MenuItem::with_id("force", "Force exit (a check is running)", false, None);
        let menu = Menu::new();
        if menu.append_items(&[&open, &check, &PredefinedMenuItem::separator(), &exit, &force]).is_err() {
            return;
        }
        let rgba = include_bytes!("../assets/icon_32.rgba").to_vec();
        let Ok(icon) = Icon::from_rgba(rgba, 32, 32) else { return };
        let Ok(tray) = TrayIconBuilder::new().with_menu(Box::new(menu)).with_tooltip(crate::update::window_title()).with_icon(icon).build() else {
            return;
        };
        TRAY.with(|t| *t.borrow_mut() = Some((tray, force)));

        MenuEvent::set_event_handler(Some(|e: MenuEvent| match e.id.0.as_str() {
            "open" => show_window(),
            "check" => {
                if let Some(tx) = CMD.get().and_then(|m| m.lock().ok()) {
                    tx.send(Cmd::CheckNow).ok();
                }
            }
            "exit" => {
                if sync::is_busy() {
                    // Ask the running check to stop, give it a few seconds, then leave
                    sync::request_stop();
                    let until = Instant::now() + Duration::from_secs(8);
                    while sync::is_busy() && Instant::now() < until {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
                quit()
            }
            "force" => quit(),
            _ => {}
        }));

        TrayIconEvent::set_event_handler(Some(|e: TrayIconEvent| match e {
            // The menu opens right after a right-button press: this is the moment to enable "Force exit"
            TrayIconEvent::Click { button: MouseButton::Right, button_state: MouseButtonState::Down, .. } => {
                TRAY.with(|t| {
                    if let Some((_, force)) = t.borrow().as_ref() {
                        force.set_enabled(sync::is_busy());
                    }
                });
            }
            TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }
            | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } => show_window(),
            _ => {}
        }));
    }
}

#[cfg(windows)]
pub use imp::{hide_window, init, show_window, shutdown};

/// The window handle as a plain number, for the tray code.
#[cfg(windows)]
pub fn hwnd_of(cc: &eframe::CreationContext<'_>) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

#[cfg(not(windows))]
pub fn init(_: Option<isize>, _: CmdSender, _: egui::Context, _: crate::store::Store) {}
#[cfg(not(windows))]
pub fn hide_window(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
}
#[cfg(not(windows))]
pub fn shutdown() {}
#[cfg(not(windows))]
pub fn hwnd_of(_: &eframe::CreationContext<'_>) -> Option<isize> {
    None
}
