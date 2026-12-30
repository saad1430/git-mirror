//! Lets a background thread sleep until there is something to do, instead of looking again every moment. That
//! matters most on a phone, where each look costs battery.
use std::sync::{Condvar, Mutex};
use std::time::Duration;

pub(crate) struct Bell {
    rings: Mutex<u64>,
    rung: Condvar,
}

impl Bell {
    pub(crate) const fn new() -> Self {
        Self { rings: Mutex::new(0), rung: Condvar::new() }
    }

    pub(crate) fn ring(&self) {
        *self.rings.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        self.rung.notify_all();
    }

    /// Waits for a ring that this listener has not `heard` yet, for at most this long. False when none came. A ring
    /// while the listener was busy with something else counts, so none is missed.
    pub(crate) fn wait(&self, heard: &mut u64, most: Duration) -> bool {
        let rings = self.rings.lock().unwrap_or_else(|e| e.into_inner());
        let (rings, _) = self.rung.wait_timeout_while(rings, most, |n| *n == *heard).unwrap_or_else(|e| e.into_inner());
        let new = *rings != *heard;
        *heard = *rings;
        new
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listener_hears_a_ring_once() {
        let bell = Bell::new();
        let (mut a, mut b) = (0, 0);
        assert!(!bell.wait(&mut a, Duration::from_millis(5)));
        bell.ring(); // nobody waits right now
        assert!(bell.wait(&mut a, Duration::from_secs(5)));
        assert!(bell.wait(&mut b, Duration::from_secs(5)));
        assert!(!bell.wait(&mut a, Duration::from_millis(5)));
    }
}
