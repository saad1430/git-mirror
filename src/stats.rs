//! Counters for data used and work done, plus the files in the stats folder.
use crate::store::{Run, Store};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub static DOWN: AtomicU64 = AtomicU64::new(0);
pub static UP: AtomicU64 = AtomicU64::new(0);
pub static RELEASES: AtomicU64 = AtomicU64::new(0);
pub static ASSETS: AtomicU64 = AtomicU64::new(0);
pub static ISSUES: AtomicU64 = AtomicU64::new(0);
pub static ERRORS: AtomicU64 = AtomicU64::new(0);
pub static RUNS: AtomicU64 = AtomicU64::new(0);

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

/// Reads the size git prints at the end of a transfer, e.g.
/// "Receiving objects: 100% (11837/11837), 24.15 MiB | 3.39 MiB/s, done."
/// Returns (is_download, bytes).
pub fn parse_git_bytes(line: &str) -> Option<(bool, u64)> {
    let down = line.starts_with("Receiving objects:");
    if !down && !line.starts_with("Writing objects:") {
        return None;
    }
    if !line.contains("done") {
        return None;
    }
    let rest = line.split_once("), ")?.1;
    let mut parts = rest.split_whitespace();
    let num: f64 = parts.next()?.parse().ok()?;
    let mult = match parts.next()?.trim_end_matches(',') {
        "bytes" | "B" => 1.0,
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((down, (num * mult) as u64))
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
    fn reads_sizes_from_git_progress_lines() {
        let (d, n) = parse_git_bytes("Receiving objects: 100% (11837/11837), 24.15 MiB | 3.39 MiB/s, done.").unwrap();
        assert!(d);
        assert_eq!(n, (24.15 * 1024.0 * 1024.0) as u64);
        let (d, n) = parse_git_bytes("Writing objects: 100% (3/3), 1.50 KiB | 1.50 MiB/s, done.").unwrap();
        assert!(!d);
        assert_eq!(n, 1536);
        assert!(parse_git_bytes("Receiving objects:  50% (10/20), 1.00 MiB | 1.00 MiB/s").is_none());
        assert!(parse_git_bytes("Receiving objects: 100% (3/3), done.").is_none());
        assert!(parse_git_bytes("Counting objects: 100% (354/354), done.").is_none());
    }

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
}
