//! Puts the window back where it was when Git-Mirror was closed: the same monitor, place and size, maximized or not.
//! Windows does the remembering in its own terms, so monitors left of the main one or with another scaling work, and
//! a place on a monitor that is gone is moved to one that is there. (Elsewhere eframe does this, see desktop.rs.)
use crate::store::Store;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowPlacement, IsZoomed, SetWindowPlacement, SW_HIDE, SW_SHOWMINIMIZED, WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
};

const KEY: &str = "window";

fn empty() -> WINDOWPLACEMENT {
    WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() }
}

fn as_text(r: RECT, maximized: bool) -> String {
    format!("{} {} {} {} {}", r.left, r.top, r.right, r.bottom, i32::from(maximized))
}

fn from_text(text: &str) -> Option<(RECT, bool)> {
    let n: Vec<i32> = text.split(' ').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    let [left, top, right, bottom, maximized] = n[..] else { return None };
    (right > left && bottom > top).then_some((RECT { left, top, right, bottom }, maximized == 1))
}

/// Remembers where the window is now; when it is maximized or minimized, also where it goes back to.
pub fn save(store: &Store, hwnd: isize) {
    let h = HWND(hwnd as *mut _);
    let mut p = empty();
    if unsafe { GetWindowPlacement(h, &mut p) }.is_err() {
        return;
    }
    let minimized = p.showCmd == SW_SHOWMINIMIZED.0 as u32;
    let maximized = unsafe { IsZoomed(h) }.as_bool() || (minimized && p.flags.contains(WPF_RESTORETOMAXIMIZED));
    let text = as_text(p.rcNormalPosition, maximized);
    if store.get(KEY).as_deref() != Some(text.as_str()) {
        store.set(KEY, &text).ok();
    }
}

/// Moves the window, which is not shown yet. Returns whether it has to be maximized there.
pub fn restore(store: &Store, hwnd: isize) -> bool {
    let Some((rect, maximized)) = store.get(KEY).as_deref().and_then(from_text) else { return false };
    let mut p = empty();
    p.showCmd = SW_HIDE.0 as u32;
    p.rcNormalPosition = rect;
    // Arriving on a monitor with another scaling makes the window resize itself, so the size is set once more there
    for _ in 0..2 {
        unsafe { SetWindowPlacement(HWND(hwnd as *mut _), &p) }.ok();
    }
    maximized
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_survive_being_stored() {
        let r = RECT { left: -1900, top: 40, right: -860, bottom: 720 };
        assert_eq!(from_text(&as_text(r, true)), Some((r, true)));
        for bad in ["", "1 2 3", "10 10 5 5 0", "a b c d e", "1 2 3 4 5 6"] {
            assert_eq!(from_text(bad), None);
        }
    }
}
