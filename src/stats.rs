//! Counters for data used and work done, plus the files in the stats folder.
use crate::store::{Run, Store};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub static DOWN: AtomicU64 = AtomicU64::new(0);
pub static UP: AtomicU64 = AtomicU64::new(0);
pub static RELEASES: AtomicU64 = AtomicU64::new(0);
pub static ASSETS: AtomicU64 = AtomicU64::new(0);
pub static ISSUES: AtomicU64 = AtomicU64::new(0);
pub static ERRORS: AtomicU64 = AtomicU64::new(0);
pub static RUNS: AtomicU64 = AtomicU64::new(0);

/// When this run of the program started. Set by [`mark_started`] (or on first use).
static STARTED: OnceLock<chrono::DateTime<chrono::Local>> = OnceLock::new();

/// Remembers "now" as the moment Git-Mirror started. Calling it again changes nothing.
pub fn mark_started() {
    STARTED.get_or_init(chrono::Local::now);
}

/// When Git-Mirror started running (this session).
pub fn started_at() -> chrono::DateTime<chrono::Local> {
    *STARTED.get_or_init(chrono::Local::now)
}

/// Adds up the time spent actually checking mirrors, as opposed to waiting for the next check.
#[derive(Default)]
struct WorkClock {
    done: Duration,
    since: Option<Instant>,
}

impl WorkClock {
    fn begin(&mut self, now: Instant) {
        if self.since.is_none() {
            self.since = Some(now);
        }
    }
    fn end(&mut self, now: Instant) {
        if let Some(t) = self.since.take() {
            self.done += now.saturating_duration_since(t);
        }
    }
    /// Finished work plus the check that is running right now, if any.
    fn total(&self, now: Instant) -> Duration {
        self.done + self.since.map(|t| now.saturating_duration_since(t)).unwrap_or_default()
    }
}

static WORK: Mutex<WorkClock> = Mutex::new(WorkClock { done: Duration::ZERO, since: None });

/// A check started: the clock for "time spent working" runs until [`work_end`].
pub fn work_begin() {
    if let Ok(mut w) = WORK.lock() {
        w.begin(Instant::now());
    }
}

pub fn work_end() {
    if let Ok(mut w) = WORK.lock() {
        w.end(Instant::now());
    }
}

/// Whole seconds spent checking mirrors since Git-Mirror started, counting a check that is still running.
pub fn working_secs() -> u64 {
    WORK.lock().map(|w| w.total(Instant::now()).as_secs()).unwrap_or(0)
}

pub fn add_down(n: u64) {
    DOWN.fetch_add(n, Relaxed);
}
pub fn add_up(n: u64) {
    UP.fetch_add(n, Relaxed);
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Snapshot {
    pub down: u64,
    pub up: u64,
    pub releases: u64,
    pub assets: u64,
    pub issues: u64,
    pub errors: u64,
    pub runs: u64,
}

impl Snapshot {
    pub fn since(&self, earlier: &Snapshot) -> Snapshot {
        Snapshot {
            down: self.down.saturating_sub(earlier.down),
            up: self.up.saturating_sub(earlier.up),
            releases: self.releases.saturating_sub(earlier.releases),
            assets: self.assets.saturating_sub(earlier.assets),
            issues: self.issues.saturating_sub(earlier.issues),
            errors: self.errors.saturating_sub(earlier.errors),
            runs: self.runs.saturating_sub(earlier.runs),
        }
    }
    pub fn total(&self) -> u64 {
        self.down + self.up
    }
}

/// Everything counted since the program started.
pub fn snapshot() -> Snapshot {
    Snapshot {
        down: DOWN.load(Relaxed),
        up: UP.load(Relaxed),
        releases: RELEASES.load(Relaxed),
        assets: ASSETS.load(Relaxed),
        issues: ISSUES.load(Relaxed),
        errors: ERRORS.load(Relaxed),
        runs: RUNS.load(Relaxed),
    }
}

pub fn fmt_bytes(n: u64) -> String {
    let mut v = n as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if v < 1024.0 {
            return if unit == "B" { format!("{n} B") } else { format!("{v:.1} {unit}") };
        }
        v /= 1024.0;
    }
    format!("{v:.2} TB")
}

/// A length of time people can read: "42 s", "45 min 6 s", "3 h 20 min", "2 d 4 h". Two units at most, the
/// second one left out when it is zero.
pub fn fmt_duration(secs: u64) -> String {
    const MIN: u64 = 60;
    const HOUR: u64 = 60 * MIN;
    const DAY: u64 = 24 * HOUR;
    let two = |big: u64, big_unit: &str, rest: u64, small_unit: &str| {
        if rest == 0 { format!("{big} {big_unit}") } else { format!("{big} {big_unit} {rest} {small_unit}") }
    };
    if secs < MIN {
        format!("{secs} s")
    } else if secs < HOUR {
        two(secs / MIN, "min", secs % MIN, "s")
    } else if secs < DAY {
        two(secs / HOUR, "h", (secs % HOUR) / MIN, "min")
    } else {
        two(secs / DAY, "d", (secs % DAY) / HOUR, "h")
    }
}

/// Appends this check to stats/runs.csv and rewrites stats/summary.json.
pub fn write_files(data_dir: &Path, store: &Store, run: &Run) {
    let dir = data_dir.join("stats");
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let csv = dir.join("runs.csv");
    let fresh = !csv.exists();
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&csv) {
        if fresh {
            writeln!(f, "started,kind,seconds,mirrors,releases,assets,issues,downloaded_bytes,uploaded_bytes,total_bytes,errors").ok();
        }
        writeln!(
            f,
            "{},{},{},{},{},{},{},{},{},{},{}",
            run.started,
            run.kind.replace(',', ";"),
            run.seconds,
            run.mirrors,
            run.releases,
            run.assets,
            run.issues,
            run.down,
            run.up,
            run.down + run.up,
            run.errors
        )
        .ok();
    }
    write_summary(&dir, store);
}

pub fn write_summary(dir: &Path, store: &Store) {
    let Ok(t) = store.totals() else { return };
    let usage = store.mirror_usage().unwrap_or_default();
    let mirrors: Vec<_> = store
        .list_mirrors()
        .unwrap_or_default()
        .iter()
        .map(|m| {
            let u = usage.get(&m.dst.to_lowercase()).cloned().unwrap_or_default();
            serde_json::json!({
                "from": m.src, "into": m.dst, "enabled": m.enabled,
                "releases_copied": u.releases,
                "downloaded": fmt_bytes(u.down as u64), "uploaded": fmt_bytes(u.up as u64),
                "downloaded_bytes": u.down, "uploaded_bytes": u.up, "last_success": u.last_ok,
            })
        })
        .collect();
    let doc = serde_json::json!({
        "generated": chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        "checks_run": t.runs, "checks_skipped_metered": t.skipped, "errors": t.errors,
        "releases_copied": t.releases, "files_copied": t.assets, "issues_and_prs_copied": t.issues,
        "downloaded": fmt_bytes(t.down as u64), "uploaded": fmt_bytes(t.up as u64),
        "total_internet_used": fmt_bytes((t.down + t.up) as u64),
        "downloaded_bytes": t.down, "uploaded_bytes": t.up,
        "first_check": t.first, "last_check": t.last,
        "mirrors": mirrors,
    });
    if let Ok(text) = serde_json::to_string_pretty(&doc) {
        fs::write(dir.join("summary.json"), text).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_difference_and_formatting() {
        let a = Snapshot { down: 10, up: 5, ..Default::default() };
        let b = Snapshot { down: 30, up: 6, ..Default::default() };
        let d = b.since(&a);
        assert_eq!((d.down, d.up, d.total()), (20, 1, 21));
        assert_eq!(a.since(&b).down, 0);
        assert_eq!(fmt_bytes(512), "512 B");
        assert_eq!(fmt_bytes(1536), "1.5 KB");
        assert_eq!(fmt_bytes(5 * 1024 * 1024 * 1024), "5.0 GB");
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(fmt_duration(0), "0 s");
        assert_eq!(fmt_duration(42), "42 s");
        assert_eq!(fmt_duration(60), "1 min");
        assert_eq!(fmt_duration(2706), "45 min 6 s"); // the case that was unreadable as "2706s"
        assert_eq!(fmt_duration(3599), "59 min 59 s");
        assert_eq!(fmt_duration(3600), "1 h");
        assert_eq!(fmt_duration(3600 + 20 * 60 + 59), "1 h 20 min"); // seconds drop out once hours show
        assert_eq!(fmt_duration(86_399), "23 h 59 min");
        assert_eq!(fmt_duration(86_400), "1 d");
        assert_eq!(fmt_duration(2 * 86_400 + 4 * 3600 + 59 * 60), "2 d 4 h");
    }

    #[test]
    fn work_clock_counts_only_while_running() {
        let t0 = Instant::now();
        let mut w = WorkClock::default();
        assert_eq!(w.total(t0), Duration::ZERO);
        w.begin(t0);
        w.begin(t0 + Duration::from_secs(5)); // a second begin does not restart the check
        assert_eq!(w.total(t0 + Duration::from_secs(10)), Duration::from_secs(10)); // live, still running
        w.end(t0 + Duration::from_secs(10));
        assert_eq!(w.total(t0 + Duration::from_secs(500)), Duration::from_secs(10)); // idle time is not counted
        w.begin(t0 + Duration::from_secs(600));
        w.end(t0 + Duration::from_secs(605));
        w.end(t0 + Duration::from_secs(900)); // an end without a begin changes nothing
        assert_eq!(w.total(t0 + Duration::from_secs(1000)), Duration::from_secs(15));
    }
}
