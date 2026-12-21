//! "Quit after the next check", for this run of the program only.
//!
//! The switch is never saved: every start begins with it off. Once it is on, the program waits for a check to
//! finish (or for the next one, when none is running), then counts down [`GRACE_SECS`] seconds. Those seconds are
//! the user's chance to cancel; when they pass with no answer the program quits without asking anything. The
//! screens (desktop window, Android activity and notification) show the countdown and do the actual quitting,
//! because closing a program works differently on each system; this module only keeps the state.
use chrono::{DateTime, Local};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long the user has to cancel, counted from the end of the check.
pub const GRACE_SECS: u64 = 60;

/// What the screens need to know.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    /// The switch is on.
    pub armed: bool,
    /// Seconds until the program quits, once a check has finished; None while nothing is counting down.
    pub seconds_left: Option<u64>,
    /// The time is up: quit now.
    pub due: bool,
}

#[derive(Default)]
struct Clock {
    armed: bool,
    deadline: Option<(Instant, DateTime<Local>)>,
}

impl Clock {
    fn set_armed(&mut self, on: bool) {
        self.armed = on;
        if !on {
            self.deadline = None;
        }
    }

    /// A check began: a countdown that was running waits until that check is over too.
    fn task_started(&mut self) {
        self.deadline = None;
    }

    fn task_finished(&mut self, now: Instant, wall: DateTime<Local>) {
        if self.armed {
            let grace = Duration::from_secs(GRACE_SECS);
            self.deadline = Some((now + grace, wall + chrono::Duration::seconds(GRACE_SECS as i64)));
        }
    }

    /// The deadline is kept on the wall clock as well as on `Instant`, which stops counting while a phone sleeps.
    /// Whichever clock gets there first decides.
    fn status(&self, now: Instant, wall: DateTime<Local>) -> Status {
        let seconds_left = self.deadline.map(|(at, at_wall)| {
            let by_instant = at.saturating_duration_since(now);
            let by_wall = (at_wall - wall).to_std().unwrap_or(Duration::ZERO);
            let left = by_instant.min(by_wall);
            left.as_secs() + u64::from(left.subsec_nanos() > 0) // a started second still counts
        });
        Status { armed: self.armed, seconds_left, due: seconds_left == Some(0) }
    }
}

static CLOCK: Mutex<Clock> = Mutex::new(Clock { armed: false, deadline: None });

fn with<R>(f: impl FnOnce(&mut Clock) -> R) -> R {
    let mut g = CLOCK.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut g)
}

/// Turns the switch on or off. Turning it on while idle changes nothing yet: it waits for the next check.
pub fn set_armed(on: bool) {
    with(|c| c.set_armed(on));
}

/// "Cancel" during the countdown: the program stays, and the switch goes back to off.
pub fn cancel() {
    set_armed(false);
}

/// The sync engine calls this when a check begins.
pub fn task_started() {
    with(Clock::task_started);
}

/// The sync engine calls this when a check has finished (not when the user stopped it).
pub fn task_finished() {
    with(|c| c.task_finished(Instant::now(), Local::now()));
}

pub fn status() -> Status {
    with(|c| c.status(Instant::now(), Local::now()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64, t0: Instant, w0: DateTime<Local>) -> (Instant, DateTime<Local>) {
        (t0 + Duration::from_secs(secs), w0 + chrono::Duration::seconds(secs as i64))
    }

    #[test]
    fn off_by_default_and_nothing_counts_down() {
        let (t0, w0) = (Instant::now(), Local::now());
        let mut c = Clock::default();
        c.task_finished(t0, w0); // a check ends with the switch off
        assert_eq!(c.status(t0, w0), Status { armed: false, seconds_left: None, due: false });
    }

    #[test]
    fn switching_on_while_idle_waits_for_the_next_check() {
        let (t0, w0) = (Instant::now(), Local::now());
        let mut c = Clock::default();
        c.set_armed(true);
        let (t, w) = at(500, t0, w0);
        assert_eq!(c.status(t, w), Status { armed: true, seconds_left: None, due: false });
    }

    #[test]
    fn counts_down_from_the_end_of_the_check_and_then_is_due() {
        let (t0, w0) = (Instant::now(), Local::now());
        let mut c = Clock::default();
        c.set_armed(true);
        c.task_started();
        c.task_finished(t0, w0);
        assert_eq!(c.status(t0, w0).seconds_left, Some(GRACE_SECS));
        let (t, w) = at(25, t0, w0);
        assert_eq!(c.status(t, w), Status { armed: true, seconds_left: Some(35), due: false });
        let (t, w) = at(59, t0, w0);
        assert_eq!(c.status(t, w).seconds_left, Some(1));
        let (t, w) = at(60, t0, w0);
        assert_eq!(c.status(t, w), Status { armed: true, seconds_left: Some(0), due: true });
        let (t, w) = at(500, t0, w0);
        assert!(c.status(t, w).due);
    }

    #[test]
    fn a_new_check_pauses_the_countdown_until_it_is_over() {
        let (t0, w0) = (Instant::now(), Local::now());
        let mut c = Clock::default();
        c.set_armed(true);
        c.task_finished(t0, w0);
        let (t, w) = at(30, t0, w0);
        c.task_started(); // the next scheduled check begins
        assert_eq!(c.status(t, w), Status { armed: true, seconds_left: None, due: false });
        c.task_finished(t, w);
        assert_eq!(c.status(t, w).seconds_left, Some(GRACE_SECS)); // a fresh full minute
    }

    #[test]
    fn cancelling_turns_it_off_for_good() {
        let (t0, w0) = (Instant::now(), Local::now());
        let mut c = Clock::default();
        c.set_armed(true);
        c.task_finished(t0, w0);
        c.set_armed(false);
        assert_eq!(c.status(t0, w0), Status { armed: false, seconds_left: None, due: false });
        c.task_finished(t0, w0);
        assert_eq!(c.status(t0, w0).seconds_left, None);
    }

    #[test]
    fn the_wall_clock_counts_when_a_sleeping_phone_stopped_the_other() {
        let (t0, w0) = (Instant::now(), Local::now());
        let mut c = Clock::default();
        c.set_armed(true);
        c.task_finished(t0, w0);
        // Only 5 seconds of `Instant` time passed (the phone slept), but the clock on the wall says 90
        let status = c.status(t0 + Duration::from_secs(5), w0 + chrono::Duration::seconds(90));
        assert!(status.due);
    }
}
