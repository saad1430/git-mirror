//! The SQLite database: mirrors, settings and what has already been copied.
use crate::config::Mirror;
use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// One finished check, as stored and written to stats/runs.csv.
#[derive(Clone, Debug, Default)]
pub struct Run {
    pub started: String,
    pub kind: String,
    pub seconds: i64,
    pub mirrors: i64,
    pub releases: i64,
    pub assets: i64,
    pub issues: i64,
    pub down: i64,
    pub up: i64,
    pub errors: i64,
}

#[derive(Clone, Debug, Default)]
pub struct Totals {
    pub runs: i64,
    pub skipped: i64,
    pub releases: i64,
    pub assets: i64,
    pub issues: i64,
    pub down: i64,
    pub up: i64,
    pub errors: i64,
    pub first: Option<String>,
    pub last: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Usage {
    pub releases: i64,
    pub down: i64,
    pub up: i64,
    pub last_ok: Option<String>,
}

pub type Signature = BTreeMap<String, u64>;

/// What swiping a mirror card can do on Android. These are the ids kept in the settings.
pub const SWIPE_ACTIONS: [&str; 8] = ["none", "check", "toggle", "open_src", "open_dst", "issues", "select", "remove"];

pub fn is_swipe_action(id: &str) -> bool {
    SWIPE_ACTIONS.contains(&id)
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    pub theme: String, // "system" | "dark" | "light"
    pub log_to_file: bool,
    pub check_minutes: u32,
    /// Pure black background when the dark theme is on.
    pub amoled: bool,
    /// Skip scheduled checks while the connection is metered.
    pub skip_metered: bool,
    /// What a held-back check may still do on a metered connection. All off means the check is skipped.
    pub metered_code: bool,
    /// Releases need their tags, so this includes the source code.
    pub metered_releases: bool,
    pub metered_issues: bool,
    /// Whether "Make the new repo private" starts out ticked.
    pub new_private: bool,
    /// Users and organizations offered when adding a mirror, separated by commas or spaces.
    pub dst_owners: String,
    /// The owner picked first when adding a mirror. Empty means the signed-in account.
    pub default_owner: String,
    /// Show a system notification when a mirror fails.
    pub notify_failures: bool,
    /// Skip scheduled checks while the system's battery saver is on.
    pub respect_battery_saver: bool,
    /// Open without running a check at start-up: the first check waits for the schedule (or "Check now").
    pub skip_startup_check: bool,
    /// The window's close button hides it to the tray instead of quitting.
    pub close_to_tray: bool,
    /// Look for a newer Git-Mirror on start and once a day.
    pub update_check: bool,
    /// Hours between the automatic update checks.
    pub update_hours: u32,
    /// Also offer pre-releases (release candidates such as 0.7.0-rc1).
    pub update_prerelease: bool,
    /// What swiping a mirror card to the right does (Android): one of [`SWIPE_ACTIONS`].
    pub swipe_right: String,
    /// What swiping a mirror card to the left does (Android): one of [`SWIPE_ACTIONS`].
    pub swipe_left: String,
    /// Where kept files go. Empty means the "downloads" folder inside the data folder.
    #[serde(skip_serializing)]
    pub downloads_dir: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            log_to_file: false,
            check_minutes: 30,
            amoled: false,
            skip_metered: false,
            metered_code: false,
            metered_releases: false,
            metered_issues: false,
            new_private: false,
            dst_owners: String::new(),
            default_owner: String::new(),
            notify_failures: true,
            respect_battery_saver: false,
            skip_startup_check: false,
            close_to_tray: false,
            update_check: true,
            update_prerelease: false,
            update_hours: 24,
            swipe_right: "check".into(),
            swipe_left: "toggle".into(),
            downloads_dir: String::new(),
        }
    }
}

/// Which parts of a mirror a check works on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    pub code: bool,
    pub releases: bool,
    pub issues: bool,
}

impl Scope {
    pub const ALL: Scope = Scope { code: true, releases: true, issues: true };

    pub fn any(self) -> bool {
        self.code || self.releases || self.issues
    }
}

impl Settings {
    /// Settings from a backup, for use on this device: the downloads folder is not part of a backup, so the one
    /// in use here stays.
    pub fn imported_over(self, current: &Settings) -> Settings {
        Settings { downloads_dir: current.downloads_dir.clone(), ..self }
    }

    /// What may still be updated while the connection is metered.
    pub fn metered_scope(&self) -> Scope {
        Scope { code: self.metered_code || self.metered_releases, releases: self.metered_releases, issues: self.metered_issues }
    }

    /// The saved destination owners, cleaned up and without repeats.
    pub fn owners(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for o in self.dst_owners.split(|c: char| c == ',' || c.is_whitespace()) {
            let o = o.trim_start_matches('@');
            let valid = !o.is_empty() && o.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
            if valid && !out.iter().any(|x| x.eq_ignore_ascii_case(o)) {
                out.push(o.to_string());
            }
        }
        out
    }
}

/// The backup file format. The token is never part of it.
#[derive(Serialize, Deserialize, Clone)]
pub struct Export {
    pub version: u32,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub mirrors: Vec<Mirror>,
}

/// Reads a backup and drops entries that are not valid. Returns the backup and how many were dropped.
pub fn parse_backup(text: &str) -> std::result::Result<(Export, usize), String> {
    let mut export: Export = serde_json::from_str(text).map_err(|_| "That is not a Git-Mirror backup.".to_string())?;
    let before = export.mirrors.len();
    export.mirrors.retain(|m| crate::config::parse_src(&m.src).is_ok() && crate::config::validate_dst(&m.dst).is_ok());
    let skipped = before - export.mirrors.len();
    Ok((export, skipped))
}

/// Setting that names the GitHub repo a destination's issues came from, while its source has been changed and
/// nobody has looked yet whether the new source is the same project (see [`Store::set_source`]).
const ISSUES_FROM: &str = "issues_from:";

/// Set while a destination is being emptied, so that the next check finishes what was cut off.
fn replacing_key(dst: &str) -> String {
    format!("replacing:{}", dst.to_ascii_lowercase())
}

fn issues_from_key(dst: &str) -> String {
    format!("{ISSUES_FROM}{}", dst.to_lowercase())
}

const ISSUE_TABLES: [&str; 3] = ["issue_map", "comment_map", "issue_sync"];

const HISTORY: [(&str, &str); 6] = [
    ("synced", "dst,tag,signature"),
    ("issue_map", "dst,src_number,dst_number,src_updated"),
    ("comment_map", "dst,src_comment"),
    ("issue_sync", "dst,since"),
    ("mirror_usage", "dst,releases,down,up,last_ok"),
    ("runs", "started,kind,seconds,mirrors,releases,assets,issues,down,up,errors"),
];

#[derive(Clone)]
pub struct Store {
    path: PathBuf,
}

impl Store {
    pub fn open(path: PathBuf) -> Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let s = Self { path };
        s.conn()?.execute_batch(
            "CREATE TABLE IF NOT EXISTS mirrors(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                src TEXT NOT NULL,
                dst TEXT NOT NULL UNIQUE COLLATE NOCASE,
                enabled INTEGER NOT NULL DEFAULT 1,
                keep_files INTEGER NOT NULL DEFAULT 0,
                issues INTEGER NOT NULL DEFAULT 0,
                position INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS synced(
                dst TEXT NOT NULL COLLATE NOCASE,
                tag TEXT NOT NULL,
                signature TEXT NOT NULL,
                PRIMARY KEY(dst, tag));
             CREATE TABLE IF NOT EXISTS issue_map(
                dst TEXT NOT NULL COLLATE NOCASE,
                src_number INTEGER NOT NULL,
                dst_number INTEGER NOT NULL,
                src_updated TEXT NOT NULL,
                PRIMARY KEY(dst, src_number));
             CREATE TABLE IF NOT EXISTS comment_map(
                dst TEXT NOT NULL COLLATE NOCASE,
                src_comment INTEGER NOT NULL,
                PRIMARY KEY(dst, src_comment));
             CREATE TABLE IF NOT EXISTS runs(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                started TEXT NOT NULL, kind TEXT NOT NULL, seconds INTEGER NOT NULL,
                mirrors INTEGER NOT NULL, releases INTEGER NOT NULL, assets INTEGER NOT NULL,
                issues INTEGER NOT NULL, down INTEGER NOT NULL, up INTEGER NOT NULL, errors INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS mirror_usage(
                dst TEXT PRIMARY KEY COLLATE NOCASE,
                releases INTEGER NOT NULL DEFAULT 0, down INTEGER NOT NULL DEFAULT 0,
                up INTEGER NOT NULL DEFAULT 0, last_ok TEXT);
             CREATE TABLE IF NOT EXISTS issue_sync(dst TEXT PRIMARY KEY COLLATE NOCASE, since TEXT NOT NULL);",
        )?;
        // Databases from earlier versions don't have the newer columns yet; "duplicate column" is fine.
        for col in ["keep_files", "issues", "position"] {
            let _ = s.conn()?.execute(&format!("ALTER TABLE mirrors ADD COLUMN {col} INTEGER NOT NULL DEFAULT 0"), []);
        }
        Ok(s)
    }

    // Each thread opens its own short-lived connection; SQLite handles the locking.
    fn conn(&self) -> Result<Connection> {
        let c = Connection::open(&self.path).with_context(|| format!("opening {}", self.path.display()))?;
        c.busy_timeout(Duration::from_secs(5))?;
        // WAL keeps a memory-mapped side file, which phone shared storage (where the user may put the data
        // folder) does not handle reliably, so Android uses the plain rollback journal.
        c.execute_batch(if cfg!(target_os = "android") { "PRAGMA journal_mode=DELETE;" } else { "PRAGMA journal_mode=WAL;" })?;
        Ok(c)
    }

    // ---- mirrors ----

    pub fn list_mirrors(&self) -> Result<Vec<Mirror>> {
        let c = self.conn()?;
        let mut st = c.prepare("SELECT src, dst, enabled, keep_files, issues FROM mirrors ORDER BY position, id")?;
        let rows = st.query_map([], |r| {
            Ok(Mirror {
                src: r.get(0)?,
                dst: r.get(1)?,
                enabled: r.get::<_, i64>(2)? != 0,
                keep_files: r.get::<_, i64>(3)? != 0,
                issues: r.get::<_, i64>(4)? != 0,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn add_mirror(&self, m: &Mirror) -> Result<()> {
        let n = self.conn()?.execute(
            "INSERT OR IGNORE INTO mirrors(src, dst, enabled, keep_files, issues, position)
             VALUES (?1, ?2, ?3, ?4, ?5, (SELECT COALESCE(MAX(position), 0) + 1 FROM mirrors))",
            params![m.src, m.dst, m.enabled as i64, m.keep_files as i64, m.issues as i64],
        )?;
        if n == 0 {
            bail!("{} is already the destination of another mirror. Each mirror needs its own repo.", m.dst);
        }
        Ok(())
    }

    pub fn set_enabled(&self, dst: &str, enabled: bool) -> Result<()> {
        self.conn()?.execute("UPDATE mirrors SET enabled=?1 WHERE dst=?2", params![enabled as i64, dst])?;
        Ok(())
    }

    /// Moves a mirror up (-1) or down (+1) in the order checks run.
    pub fn move_mirror(&self, dst: &str, delta: i32) -> Result<()> {
        let mut order: Vec<String> = self.list_mirrors()?.into_iter().map(|m| m.dst).collect();
        let Some(i) = order.iter().position(|d| d.eq_ignore_ascii_case(dst)) else { return Ok(()) };
        let j = i as i64 + delta as i64;
        if j < 0 || j >= order.len() as i64 {
            return Ok(());
        }
        order.swap(i, j as usize);
        let mut c = self.conn()?;
        let tx = c.transaction()?;
        for (pos, d) in order.iter().enumerate() {
            tx.execute("UPDATE mirrors SET position=?1 WHERE dst=?2", params![pos as i64 + 1, d])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_keep_files(&self, dst: &str, on: bool) -> Result<()> {
        self.conn()?.execute("UPDATE mirrors SET keep_files=?1 WHERE dst=?2", params![on as i64, dst])?;
        Ok(())
    }

    pub fn set_issues(&self, dst: &str, on: bool) -> Result<()> {
        self.conn()?.execute("UPDATE mirrors SET issues=?1 WHERE dst=?2", params![on as i64, dst])?;
        Ok(())
    }

    /// Points a mirror at another source, keeping its place and settings. When that is really a different repo
    /// or server, the record of copied releases is dropped: the new host describes the same files differently, so
    /// each release is checked against the destination again and files already there are not uploaded twice.
    ///
    /// The record of copied issues is kept for now. It is still right when the repo was only renamed, and wrong
    /// when this is another project; only GitHub can tell, so the next issue copy asks (see `issues_from`).
    pub fn set_source(&self, dst: &str, src: &str) -> Result<()> {
        let src = src.trim();
        let new = crate::config::parse_src(src)?;
        let Some(old) = self.list_mirrors()?.into_iter().find(|m| m.dst.eq_ignore_ascii_case(dst)) else {
            bail!("there is no mirror into {dst}");
        };
        let mut c = self.conn()?;
        let tx = c.transaction()?;
        tx.execute("UPDATE mirrors SET src=?1 WHERE dst=?2", params![src, dst])?;
        tx.execute("DELETE FROM settings WHERE key=?1", params![replacing_key(dst)])?;
        if crate::config::parse_src(&old.src).ok() != Some(new) {
            tx.execute("DELETE FROM synced WHERE dst=?1", params![dst])?;
            if let Ok(crate::config::Source { host: None, path, .. }) = crate::config::parse_src(&old.src) {
                // An earlier change that was not looked at yet still names where the issues came from
                tx.execute("INSERT OR IGNORE INTO settings(key, value) VALUES (?1, ?2)", params![issues_from_key(dst), path])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Lets a mirror copy into another, new repo, keeping its place and settings. What was copied into the old one is
    /// forgotten, as nothing of it is in the new one.
    pub fn set_destination(&self, dst: &str, new: &str) -> Result<()> {
        let mirrors = self.list_mirrors()?;
        if !mirrors.iter().any(|m| m.dst.eq_ignore_ascii_case(dst)) {
            bail!("there is no mirror into {dst}");
        }
        if mirrors.iter().any(|m| m.dst.eq_ignore_ascii_case(new)) {
            bail!("{new} is already the destination of a mirror. Each mirror needs its own repo.");
        }
        let mut c = self.conn()?;
        let tx = c.transaction()?;
        tx.execute("UPDATE mirrors SET dst=?1 WHERE dst=?2", params![new, dst])?;
        for name in [dst, new] {
            for table in ["synced", "issue_map", "comment_map", "issue_sync"] {
                tx.execute(&format!("DELETE FROM {table} WHERE dst=?1"), params![name])?;
            }
            for key in [issues_from_key(name), replacing_key(name)] {
                tx.execute("DELETE FROM settings WHERE key=?1", params![key])?;
            }
        }
        Ok(tx.commit()?)
    }

    /// The destination now holds this mirror's code instead of what was there: its releases have to be copied again,
    /// and the rest of the old content is still to be removed.
    pub fn start_replacing(&self, dst: &str) -> Result<()> {
        let mut c = self.conn()?;
        let tx = c.transaction()?;
        tx.execute("DELETE FROM synced WHERE dst=?1", params![dst])?;
        tx.execute("INSERT OR REPLACE INTO settings(key, value) VALUES (?1, '1')", params![replacing_key(dst)])?;
        Ok(tx.commit()?)
    }

    pub fn is_replacing(&self, dst: &str) -> bool {
        self.get(&replacing_key(dst)).is_some()
    }

    pub fn done_replacing(&self, dst: &str) -> Result<()> {
        self.conn()?.execute("DELETE FROM settings WHERE key=?1", params![replacing_key(dst)])?;
        Ok(())
    }

    pub fn remove_mirror(&self, dst: &str, forget_history: bool) -> Result<()> {
        let c = self.conn()?;
        c.execute("DELETE FROM mirrors WHERE dst=?1", params![dst])?;
        c.execute("DELETE FROM settings WHERE key=?1", params![replacing_key(dst)])?;
        if forget_history {
            for table in ["synced", "issue_map", "comment_map", "issue_sync"] {
                c.execute(&format!("DELETE FROM {table} WHERE dst=?1"), params![dst])?;
            }
            c.execute("DELETE FROM settings WHERE key=?1", params![issues_from_key(dst)])?;
        }
        Ok(())
    }

    /// Removes several mirrors at once (all or none). Returns how many were on the list.
    pub fn remove_mirrors(&self, dsts: &[String], forget_history: bool) -> Result<usize> {
        let mut c = self.conn()?;
        let tx = c.transaction()?;
        let mut removed = 0;
        for dst in dsts {
            removed += tx.execute("DELETE FROM mirrors WHERE dst=?1", params![dst])?;
            tx.execute("DELETE FROM settings WHERE key=?1", params![replacing_key(dst)])?;
            if forget_history {
                for table in ["synced", "issue_map", "comment_map", "issue_sync"] {
                    tx.execute(&format!("DELETE FROM {table} WHERE dst=?1"), params![dst])?;
                }
                tx.execute("DELETE FROM settings WHERE key=?1", params![issues_from_key(dst)])?;
            }
        }
        tx.commit()?;
        Ok(removed)
    }

    /// Puts the mirrors in the given order (by destination). Any mirror not named keeps its place after the named ones.
    pub fn set_order(&self, order: &[String]) -> Result<()> {
        let existing: Vec<String> = self.list_mirrors()?.into_iter().map(|m| m.dst).collect();
        let mut result: Vec<String> = Vec::with_capacity(existing.len());
        for d in order {
            if let Some(e) = existing.iter().find(|e| e.eq_ignore_ascii_case(d)) {
                if !result.contains(e) {
                    result.push(e.clone());
                }
            }
        }
        for e in &existing {
            if !result.contains(e) {
                result.push(e.clone());
            }
        }
        let mut c = self.conn()?;
        let tx = c.transaction()?;
        for (pos, d) in result.iter().enumerate() {
            tx.execute("UPDATE mirrors SET position=?1 WHERE dst=?2", params![pos as i64 + 1, d])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Adds what is missing, returns how many were new.
    pub fn merge_mirrors(&self, list: &[Mirror]) -> Result<usize> {
        let mut added = 0;
        for m in list {
            if self.add_mirror(m).is_ok() {
                added += 1;
            }
        }
        Ok(added)
    }

    pub fn replace_mirrors(&self, list: &[Mirror]) -> Result<()> {
        let mut c = self.conn()?;
        let tx = c.transaction()?;
        tx.execute("DELETE FROM mirrors", [])?;
        for m in list {
            tx.execute(
                "INSERT OR IGNORE INTO mirrors(src, dst, enabled, keep_files, issues, position)
             VALUES (?1, ?2, ?3, ?4, ?5, (SELECT COALESCE(MAX(position), 0) + 1 FROM mirrors))",
                params![m.src, m.dst, m.enabled as i64, m.keep_files as i64, m.issues as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    // ---- settings ----

    pub(crate) fn get(&self, key: &str) -> Option<String> {
        self.conn().ok()?.query_row("SELECT value FROM settings WHERE key=?1", params![key], |r| r.get(0)).ok()
    }

    pub(crate) fn set(&self, key: &str, value: &str) -> Result<()> {
        self.conn()?.execute(
            "INSERT INTO settings(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn load_settings(&self) -> Settings {
        let d = Settings::default();
        Settings {
            theme: self.get("theme").filter(|t| matches!(t.as_str(), "system" | "dark" | "light")).unwrap_or(d.theme),
            log_to_file: self.get("log_to_file").map(|v| v == "1").unwrap_or(d.log_to_file),
            check_minutes: self.get("check_minutes").and_then(|v| v.parse().ok()).unwrap_or(d.check_minutes).clamp(1, 1440),
            skip_metered: self.get("skip_metered").map(|v| v == "1").unwrap_or(d.skip_metered),
            respect_battery_saver: self.get("respect_battery_saver").map(|v| v == "1").unwrap_or(d.respect_battery_saver),
            skip_startup_check: self.get("skip_startup_check").map(|v| v == "1").unwrap_or(d.skip_startup_check),
            metered_code: self.get("metered_code").map(|v| v == "1").unwrap_or(d.metered_code),
            metered_releases: self.get("metered_releases").map(|v| v == "1").unwrap_or(d.metered_releases),
            metered_issues: self.get("metered_issues").map(|v| v == "1").unwrap_or(d.metered_issues),
            new_private: self.get("new_private").map(|v| v == "1").unwrap_or(d.new_private),
            dst_owners: self.get("dst_owners").unwrap_or(d.dst_owners),
            default_owner: self.get("default_owner").unwrap_or(d.default_owner),
            notify_failures: self.get("notify_failures").map(|v| v == "1").unwrap_or(d.notify_failures),
            close_to_tray: self.get("close_to_tray").map(|v| v == "1").unwrap_or(d.close_to_tray),
            amoled: self.get("amoled").map(|v| v == "1").unwrap_or(d.amoled),
            update_check: self.get("update_check").map(|v| v == "1").unwrap_or(d.update_check),
            update_hours: self.get("update_hours").and_then(|v| v.parse().ok()).unwrap_or(d.update_hours).clamp(1, 720),
            update_prerelease: self.get("update_prerelease").map(|v| v == "1").unwrap_or(d.update_prerelease),
            swipe_right: self.get("swipe_right").filter(|v| is_swipe_action(v)).unwrap_or(d.swipe_right),
            swipe_left: self.get("swipe_left").filter(|v| is_swipe_action(v)).unwrap_or(d.swipe_left),
            downloads_dir: self.get("downloads_dir").unwrap_or(d.downloads_dir),
        }
    }

    pub fn save_settings(&self, s: &Settings) -> Result<()> {
        self.set("theme", &s.theme)?;
        self.set("log_to_file", if s.log_to_file { "1" } else { "0" })?;
        self.set("check_minutes", &s.check_minutes.clamp(1, 1440).to_string())?;
        self.set("amoled", if s.amoled { "1" } else { "0" })?;
        self.set("skip_metered", if s.skip_metered { "1" } else { "0" })?;
        self.set("respect_battery_saver", if s.respect_battery_saver { "1" } else { "0" })?;
        self.set("skip_startup_check", if s.skip_startup_check { "1" } else { "0" })?;
        self.set("close_to_tray", if s.close_to_tray { "1" } else { "0" })?;
        self.set("update_check", if s.update_check { "1" } else { "0" })?;
        self.set("update_hours", &s.update_hours.clamp(1, 720).to_string())?;
        self.set("update_prerelease", if s.update_prerelease { "1" } else { "0" })?;
        self.set("metered_code", if s.metered_code { "1" } else { "0" })?;
        self.set("metered_releases", if s.metered_releases { "1" } else { "0" })?;
        self.set("metered_issues", if s.metered_issues { "1" } else { "0" })?;
        self.set("new_private", if s.new_private { "1" } else { "0" })?;
        self.set("notify_failures", if s.notify_failures { "1" } else { "0" })?;
        self.set("dst_owners", s.dst_owners.trim())?;
        self.set("default_owner", s.default_owner.trim())?;
        self.set("swipe_right", &s.swipe_right)?;
        self.set("swipe_left", &s.swipe_left)?;
        self.set("downloads_dir", s.downloads_dir.trim())?;
        crate::sync::settings_changed();
        Ok(())
    }

    // ---- what was already copied ----

    pub fn load_done(&self, dst: &str) -> Result<BTreeMap<String, Signature>> {
        let c = self.conn()?;
        let mut st = c.prepare("SELECT tag, signature FROM synced WHERE dst=?1")?;
        let rows = st.query_map(params![dst], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = BTreeMap::new();
        for row in rows {
            let (tag, sig) = row?;
            if let Ok(sig) = serde_json::from_str(&sig) {
                out.insert(tag, sig);
            }
        }
        Ok(out)
    }

    pub fn mark_done(&self, dst: &str, tag: &str, sig: &Signature) -> Result<()> {
        self.conn()?.execute(
            "INSERT INTO synced(dst, tag, signature) VALUES (?1, ?2, ?3)
             ON CONFLICT(dst, tag) DO UPDATE SET signature=excluded.signature",
            params![dst, tag, serde_json::to_string(sig)?],
        )?;
        Ok(())
    }

    // ---- issues and pull requests ----

    /// The GitHub repo the recorded issues came from, when the source was changed since they were copied.
    pub fn issues_from(&self, dst: &str) -> Option<String> {
        self.get(&issues_from_key(dst))
    }

    /// Answers the question `issues_from` leaves open. For another project the record of copied issues is dropped,
    /// so its issues are copied as new ones instead of overwriting those of the old project.
    pub fn settle_issues_from(&self, dst: &str, same_project: bool) -> Result<()> {
        let mut c = self.conn()?;
        let tx = c.transaction()?;
        if !same_project {
            for table in ISSUE_TABLES {
                tx.execute(&format!("DELETE FROM {table} WHERE dst=?1"), params![dst])?;
            }
        }
        tx.execute("DELETE FROM settings WHERE key=?1", params![issues_from_key(dst)])?;
        Ok(tx.commit()?)
    }

    pub fn issue_since(&self, dst: &str) -> Option<String> {
        self.conn().ok()?.query_row("SELECT since FROM issue_sync WHERE dst=?1", params![dst], |r| r.get(0)).ok()
    }

    pub fn set_issue_since(&self, dst: &str, since: &str) -> Result<()> {
        self.conn()?.execute(
            "INSERT INTO issue_sync(dst, since) VALUES (?1, ?2) ON CONFLICT(dst) DO UPDATE SET since=excluded.since",
            params![dst, since],
        )?;
        Ok(())
    }

    /// source number -> (destination number, source updated_at when last copied)
    pub fn issue_map(&self, dst: &str) -> Result<HashMap<i64, (i64, String)>> {
        let c = self.conn()?;
        let mut st = c.prepare("SELECT src_number, dst_number, src_updated FROM issue_map WHERE dst=?1")?;
        let rows = st.query_map(params![dst], |r| Ok((r.get::<_, i64>(0)?, (r.get::<_, i64>(1)?, r.get::<_, String>(2)?))))?;
        Ok(rows.collect::<std::result::Result<HashMap<_, _>, _>>()?)
    }

    pub fn set_issue_map(&self, dst: &str, src_number: i64, dst_number: i64, updated: &str) -> Result<()> {
        self.conn()?.execute(
            "INSERT INTO issue_map(dst, src_number, dst_number, src_updated) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(dst, src_number) DO UPDATE SET dst_number=excluded.dst_number, src_updated=excluded.src_updated",
            params![dst, src_number, dst_number, updated],
        )?;
        Ok(())
    }

    pub fn comment_ids(&self, dst: &str) -> Result<HashSet<i64>> {
        let c = self.conn()?;
        let mut st = c.prepare("SELECT src_comment FROM comment_map WHERE dst=?1")?;
        let rows = st.query_map(params![dst], |r| r.get::<_, i64>(0))?;
        Ok(rows.collect::<std::result::Result<HashSet<_>, _>>()?)
    }

    pub fn add_comment(&self, dst: &str, id: i64) -> Result<()> {
        self.conn()?.execute("INSERT OR IGNORE INTO comment_map(dst, src_comment) VALUES (?1, ?2)", params![dst, id])?;
        Ok(())
    }

    // ---- statistics ----

    pub fn add_run(&self, r: &Run) -> Result<()> {
        self.conn()?.execute(
            "INSERT INTO runs(started, kind, seconds, mirrors, releases, assets, issues, down, up, errors)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![r.started, r.kind, r.seconds, r.mirrors, r.releases, r.assets, r.issues, r.down, r.up, r.errors],
        )?;
        Ok(())
    }

    pub fn totals(&self) -> Result<Totals> {
        let c = self.conn()?;
        let t = c.query_row(
            "SELECT
                COALESCE(SUM(CASE WHEN kind LIKE 'skipped%' THEN 0 ELSE 1 END), 0),
                COALESCE(SUM(CASE WHEN kind LIKE 'skipped%' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(releases), 0), COALESCE(SUM(assets), 0), COALESCE(SUM(issues), 0),
                COALESCE(SUM(down), 0), COALESCE(SUM(up), 0), COALESCE(SUM(errors), 0),
                MIN(started), MAX(started)
             FROM runs",
            [],
            |r| {
                Ok(Totals {
                    runs: r.get(0)?,
                    skipped: r.get(1)?,
                    releases: r.get(2)?,
                    assets: r.get(3)?,
                    issues: r.get(4)?,
                    down: r.get(5)?,
                    up: r.get(6)?,
                    errors: r.get(7)?,
                    first: r.get(8)?,
                    last: r.get(9)?,
                })
            },
        )?;
        Ok(t)
    }

    /// The most recent check that actually ran (not a skipped one).
    pub fn last_run(&self) -> Option<Run> {
        self.conn()
            .ok()?
            .query_row(
                "SELECT started, kind, seconds, mirrors, releases, assets, issues, down, up, errors
                 FROM runs WHERE kind NOT LIKE 'skipped%' ORDER BY id DESC LIMIT 1",
                [],
                |r| {
                    Ok(Run {
                        started: r.get(0)?,
                        kind: r.get(1)?,
                        seconds: r.get(2)?,
                        mirrors: r.get(3)?,
                        releases: r.get(4)?,
                        assets: r.get(5)?,
                        issues: r.get(6)?,
                        down: r.get(7)?,
                        up: r.get(8)?,
                        errors: r.get(9)?,
                    })
                },
            )
            .ok()
    }

    pub fn add_mirror_usage(&self, dst: &str, releases: i64, down: i64, up: i64, ok: bool) -> Result<()> {
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
        self.conn()?.execute(
            "INSERT INTO mirror_usage(dst, releases, down, up, last_ok) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(dst) DO UPDATE SET releases=releases+excluded.releases, down=down+excluded.down,
                up=up+excluded.up, last_ok=COALESCE(excluded.last_ok, last_ok)",
            params![dst, releases, down, up, if ok { Some(now) } else { None }],
        )?;
        Ok(())
    }

    /// Keys are lower-cased destinations.
    pub fn mirror_usage(&self) -> Result<HashMap<String, Usage>> {
        let c = self.conn()?;
        let mut st = c.prepare("SELECT dst, releases, down, up, last_ok FROM mirror_usage")?;
        let rows = st.query_map([], |r| {
            Ok((r.get::<_, String>(0)?.to_lowercase(), Usage { releases: r.get(1)?, down: r.get(2)?, up: r.get(3)?, last_ok: r.get(4)? }))
        })?;
        Ok(rows.collect::<std::result::Result<HashMap<_, _>, _>>()?)
    }

    pub fn reset_stats(&self) -> Result<()> {
        let c = self.conn()?;
        c.execute("DELETE FROM runs", [])?;
        c.execute("DELETE FROM mirror_usage", [])?;
        Ok(())
    }

    // ---- moving the data folder ----

    /// Folds the write-ahead log into the main file, so copying just that one file is safe.
    pub fn checkpoint(&self) -> Result<()> {
        self.conn()?.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }

    // ---- backup ----

    /// What has been mirrored and the statistics, as rows, for another device to merge into its own.
    pub fn dump_history(&self) -> Result<serde_json::Value> {
        use rusqlite::types::Value as Sql;
        let conn = self.conn()?;
        let mut out = serde_json::Map::new();
        for (table, columns) in HISTORY {
            let n = columns.split(',').count();
            // Issues that may belong to an earlier source are not passed on
            let only = if ISSUE_TABLES.contains(&table) {
                format!("WHERE dst NOT IN (SELECT substr(key, {}) FROM settings WHERE key LIKE '{ISSUES_FROM}%')", ISSUES_FROM.len() + 1)
            } else {
                String::new()
            };
            let mut q = conn.prepare(&format!("SELECT {columns} FROM {table} {only} ORDER BY rowid DESC LIMIT 20000"))?;
            let rows = q.query_map([], |r| {
                (0..n)
                    .map(|i| {
                        Ok(match r.get::<_, Sql>(i)? {
                            Sql::Integer(v) => v.into(),
                            Sql::Text(v) => v.into(),
                            _ => serde_json::Value::Null,
                        })
                    })
                    .collect::<rusqlite::Result<Vec<serde_json::Value>>>()
            })?;
            out.insert(table.to_string(), rows.collect::<rusqlite::Result<Vec<_>>>()?.into());
        }
        Ok(out.into())
    }

    /// Adds another device's rows. Nothing here is removed, and what both have is not counted twice.
    pub fn merge_history(&self, data: &serde_json::Value) -> Result<()> {
        use rusqlite::types::Value as Sql;
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        for (table, columns) in HISTORY {
            let n = columns.split(',').count();
            let marks = (1..=n).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",");
            let sql = match table {
                "runs" => format!("INSERT INTO runs({columns}) SELECT {marks} WHERE NOT EXISTS(SELECT 1 FROM runs WHERE started=?1 AND kind=?2 AND seconds=?3)"),
                "mirror_usage" => format!(
                    "INSERT INTO mirror_usage({columns}) VALUES({marks}) ON CONFLICT(dst) DO UPDATE SET releases=max(releases,excluded.releases), \
                     down=max(down,excluded.down), up=max(up,excluded.up), last_ok=nullif(max(ifnull(last_ok,''),ifnull(excluded.last_ok,'')),'')"
                ),
                _ => format!("INSERT OR IGNORE INTO {table}({columns}) VALUES({marks})"),
            };
            for row in data[table].as_array().into_iter().flatten() {
                let Some(row) = row.as_array().filter(|r| r.len() == n) else { continue };
                let values = row.iter().map(|v| match (v.as_i64(), v.as_str()) {
                    (Some(i), _) => Sql::Integer(i),
                    (_, Some(s)) => Sql::Text(s.to_string()),
                    _ => Sql::Null,
                });
                tx.execute(&sql, rusqlite::params_from_iter(values))?;
            }
        }
        Ok(tx.commit()?)
    }

    pub fn export(&self) -> Result<Export> {
        Ok(Export { version: 1, settings: self.load_settings(), mirrors: self.list_mirrors()? })
    }

    /// One-time pickup of an older mirrors.json / state folder sitting next to the program.
    pub fn import_legacy(&self, dir: &Path) -> Option<String> {
        if self.get("legacy_checked").is_some() {
            return None;
        }
        self.set("legacy_checked", "1").ok()?;
        let text = fs::read_to_string(dir.join("mirrors.json")).ok()?;
        let list: Vec<Mirror> = serde_json::from_str(&text).ok()?;
        let added = self.merge_mirrors(&list).ok()?;
        let mut states = 0;
        if let Ok(rd) = fs::read_dir(dir.join("state")) {
            for f in rd.flatten() {
                let name = f.file_name().to_string_lossy().to_string();
                let Some(stem) = name.strip_suffix(".json") else { continue };
                let Some((owner, repo)) = stem.split_once("__") else { continue };
                let dst = format!("{owner}/{repo}");
                #[derive(Deserialize)]
                struct Old {
                    #[serde(default)]
                    done: BTreeMap<String, Signature>,
                }
                if let Some(old) = fs::read_to_string(f.path()).ok().and_then(|t| serde_json::from_str::<Old>(&t).ok()) {
                    for (tag, sig) in old.done {
                        if self.mark_done(&dst, &tag, &sig).is_ok() {
                            states += 1;
                        }
                    }
                }
            }
        }
        Some(format!("Imported {added} mirrors and {states} sync records from an older version's files."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(name: &str) -> Store {
        let p = std::env::temp_dir().join(format!("git-mirror-test-{name}-{}.db", std::process::id()));
        let _ = fs::remove_file(&p);
        Store::open(p).unwrap()
    }

    fn m(src: &str, dst: &str) -> Mirror {
        Mirror { src: src.into(), dst: dst.into(), enabled: true, keep_files: false, issues: false }
    }

    #[test]
    fn starts_empty_with_default_settings() {
        let s = temp_store("empty");
        assert!(s.list_mirrors().unwrap().is_empty());
        assert_eq!(s.load_settings(), Settings::default());
        assert!(!s.load_settings().log_to_file);
    }

    #[test]
    fn mirrors_roundtrip_and_reject_duplicate_destination() {
        let s = temp_store("mirrors");
        s.add_mirror(&m("a/b", "me/b-mirror")).unwrap();
        assert!(s.add_mirror(&m("c/d", "ME/B-MIRROR")).is_err());
        s.set_enabled("me/b-mirror", false).unwrap();
        assert!(!s.list_mirrors().unwrap()[0].enabled);
        s.remove_mirror("me/b-mirror", true).unwrap();
        assert!(s.list_mirrors().unwrap().is_empty());
    }

    #[test]
    fn owners_are_cleaned_and_releases_bring_the_code() {
        let s = Settings { dst_owners: "@a, b\nA  bad/name".into(), metered_releases: true, ..Default::default() };
        assert_eq!(s.owners(), ["a", "b"]);
        assert_eq!(s.metered_scope(), Scope { code: true, releases: true, issues: false });
        assert!(!Settings::default().metered_scope().any());
    }

    #[test]
    fn changing_the_source_forgets_releases_only_when_the_repo_differs() {
        let s = temp_store("source");
        s.add_mirror(&Mirror { src: "a/b".into(), dst: "me/x".into(), enabled: true, keep_files: false, issues: false }).unwrap();
        s.mark_done("me/x", "v1", &[("f".to_string(), 5u64)].into()).unwrap();
        s.set_source("me/x", "https://github.com/a/b").unwrap(); // the same repo, written differently
        assert_eq!(s.load_done("me/x").unwrap().len(), 1);
        assert!(s.set_source("me/x", "nonsense").is_err());
        s.set_source("me/x", "https://codefloe.com/a/b").unwrap();
        assert!(s.load_done("me/x").unwrap().is_empty());
        assert_eq!(s.list_mirrors().unwrap()[0].src, "https://codefloe.com/a/b");
    }

    #[test]
    fn a_new_destination_keeps_the_place_and_starts_empty() {
        let s = temp_store("newdst");
        for (src, dst) in [("o/a", "me/a"), ("o/b", "me/b"), ("o/c", "me/c")] {
            s.add_mirror(&m(src, dst)).unwrap();
        }
        s.mark_done("me/a", "v1", &Signature::new()).unwrap();
        s.start_replacing("me/a").unwrap();
        assert!(s.is_replacing("ME/A") && s.load_done("me/a").unwrap().is_empty());
        s.mark_done("me/a", "v1", &Signature::new()).unwrap();
        assert!(s.set_destination("me/a", "ME/B").is_err());
        assert!(s.set_destination("me/none", "me/x").is_err());
        s.set_destination("me/a", "me/a-mirror").unwrap();
        let list: Vec<(String, String)> = s.list_mirrors().unwrap().into_iter().map(|m| (m.src, m.dst)).collect();
        assert_eq!(list[0], ("o/a".to_string(), "me/a-mirror".to_string()));
        assert!(s.load_done("me/a-mirror").unwrap().is_empty() && s.load_done("me/a").unwrap().is_empty());
        assert!(!s.is_replacing("me/a"));
        // Emptying a repo never goes on for a mirror that was removed or changed since
        s.start_replacing("me/b").unwrap();
        s.set_source("me/b", "o/other").unwrap();
        assert!(!s.is_replacing("me/b"));
        s.start_replacing("me/c").unwrap();
        s.remove_mirror("me/c", false).unwrap();
        assert!(!s.is_replacing("me/c"));
    }

    #[test]
    fn issues_of_another_project_are_forgotten_but_a_rename_keeps_them() {
        let s = temp_store("issuesource");
        s.add_mirror(&m("a/b", "Me/X")).unwrap();
        let fill = || {
            s.set_issue_map("Me/X", 5, 5, "t").unwrap();
            s.add_comment("Me/X", 9).unwrap();
            s.set_issue_since("Me/X", "2026-01-01T00:00:00Z").unwrap();
        };
        let sent = || s.dump_history().unwrap()["issue_map"].as_array().unwrap().len();
        fill();
        s.set_source("Me/X", "https://github.com/a/b").unwrap(); // the same repo, written differently
        assert_eq!((s.issues_from("Me/X"), sent()), (None, 1));

        s.set_source("Me/X", "a/renamed").unwrap();
        s.set_source("Me/X", "a/again").unwrap(); // the issues still came from the first one
        assert_eq!((s.issues_from("me/x").as_deref(), sent()), (Some("a/b"), 0));
        s.settle_issues_from("Me/X", true).unwrap();
        assert_eq!((s.issues_from("Me/X"), s.issue_map("Me/X").unwrap().len(), sent()), (None, 1, 1));

        s.set_source("Me/X", "other/project").unwrap();
        s.settle_issues_from("Me/X", false).unwrap();
        assert!(s.issue_map("Me/X").unwrap().is_empty() && s.comment_ids("Me/X").unwrap().is_empty());
        assert_eq!((s.issue_since("Me/X"), s.issues_from("Me/X")), (None, None));
    }

    #[test]
    fn importing_a_backup_keeps_the_downloads_folder() {
        let here = Settings { downloads_dir: "D:/kept".into(), ..Default::default() };
        let saved = Settings { theme: "dark".into(), downloads_dir: "elsewhere".into(), ..Default::default() };
        let backup: Settings = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        let got = backup.imported_over(&here);
        assert_eq!((got.downloads_dir.as_str(), got.theme.as_str()), ("D:/kept", "dark"));
    }

    #[test]
    fn settings_and_history_persist() {
        let s = temp_store("persist");
        let st = Settings {
            theme: "dark".into(),
            log_to_file: true,
            check_minutes: 90,
            amoled: true,
            skip_metered: true,
            respect_battery_saver: true,
            skip_startup_check: true,
            close_to_tray: true,
            update_check: false,
            update_prerelease: true,
            update_hours: 12,
            swipe_right: "open_dst".into(),
            swipe_left: "remove".into(),
            downloads_dir: String::new(),
            metered_code: true,
            metered_releases: true,
            metered_issues: true,
            new_private: true,
            notify_failures: false,
            dst_owners: "my-org, other".into(),
            default_owner: "my-org".into(),
        };
        s.save_settings(&st).unwrap();
        assert_eq!(s.load_settings(), st);
        let sig: Signature = [("f.zip".to_string(), 5u64)].into();
        s.mark_done("me/x", "v1", &sig).unwrap();
        assert_eq!(s.load_done("me/x").unwrap().get("v1"), Some(&sig));
    }

    #[test]
    fn swipe_actions_default_and_ignore_unknown_values() {
        let s = temp_store("swipe");
        let d = s.load_settings();
        assert_eq!((d.swipe_right.as_str(), d.swipe_left.as_str()), ("check", "toggle"));
        s.set("swipe_right", "launch_rockets").unwrap();
        s.set("swipe_left", "none").unwrap();
        let got = s.load_settings();
        assert_eq!(got.swipe_right, "check"); // an unknown id falls back to the default
        assert_eq!(got.swipe_left, "none");
    }

    #[test]
    fn per_mirror_options_and_issue_tracking() {
        let s = temp_store("opts");
        s.add_mirror(&m("a/b", "me/x")).unwrap();
        assert!(!s.list_mirrors().unwrap()[0].keep_files);
        s.set_keep_files("me/x", true).unwrap();
        s.set_issues("me/x", true).unwrap();
        let got = &s.list_mirrors().unwrap()[0];
        assert!(got.keep_files && got.issues);
        assert!(s.issue_since("me/x").is_none());
        s.set_issue_since("me/x", "2026-01-01T00:00:00Z").unwrap();
        s.set_issue_map("me/x", 5, 5, "t1").unwrap();
        s.add_comment("me/x", 99).unwrap();
        assert_eq!(s.issue_map("me/x").unwrap().get(&5), Some(&(5, "t1".to_string())));
        assert!(s.comment_ids("me/x").unwrap().contains(&99));
        s.remove_mirror("me/x", true).unwrap();
        assert!(s.issue_map("me/x").unwrap().is_empty());
        assert!(s.issue_since("me/x").is_none());
    }

    #[test]
    fn run_order_can_be_changed_and_survives_new_additions() {
        let s = temp_store("order");
        for (a, b) in [("a/1", "me/one"), ("a/2", "me/two"), ("a/3", "me/three")] {
            s.add_mirror(&m(a, b)).unwrap();
        }
        let names = |s: &Store| s.list_mirrors().unwrap().into_iter().map(|m| m.dst).collect::<Vec<_>>();
        assert_eq!(names(&s), ["me/one", "me/two", "me/three"]);
        s.move_mirror("me/three", -1).unwrap();
        assert_eq!(names(&s), ["me/one", "me/three", "me/two"]);
        s.move_mirror("me/one", -1).unwrap(); // already first: nothing happens
        s.move_mirror("me/two", 1).unwrap(); // already last: nothing happens
        assert_eq!(names(&s), ["me/one", "me/three", "me/two"]);
        s.add_mirror(&m("a/4", "me/four")).unwrap();
        assert_eq!(names(&s).last().unwrap(), "me/four");
    }

    #[test]
    fn several_mirrors_can_be_removed_and_reordered_at_once() {
        let s = temp_store("bulk");
        for n in ["a", "b", "c", "d"] {
            s.add_mirror(&m("o/src", &format!("me/{n}"))).unwrap();
        }
        s.set_order(&["me/d".into(), "ME/B".into(), "me/missing".into()]).unwrap();
        let names = |s: &Store| s.list_mirrors().unwrap().into_iter().map(|m| m.dst).collect::<Vec<_>>();
        assert_eq!(names(&s), ["me/d", "me/b", "me/a", "me/c"]); // unnamed ones follow in their old order
        assert_eq!(s.remove_mirrors(&["me/b".into(), "me/c".into(), "me/nope".into()], true).unwrap(), 2);
        assert_eq!(names(&s), ["me/d", "me/a"]);
        s.add_mirror(&m("o/src", "me/e")).unwrap();
        assert_eq!(names(&s), ["me/d", "me/a", "me/e"]);
    }

    #[test]
    fn statistics_add_up() {
        let s = temp_store("stats");
        assert_eq!(s.totals().unwrap().runs, 0);
        let run = |kind: &str, down: i64| Run { started: "2026-01-01 10:00:00".into(), kind: kind.into(), mirrors: 2, releases: 1, down, up: down / 2, ..Default::default() };
        s.add_run(&run("manual", 1000)).unwrap();
        s.add_run(&run("scheduled", 3000)).unwrap();
        s.add_run(&run("skipped (metered)", 0)).unwrap();
        let t = s.totals().unwrap();
        assert_eq!((t.runs, t.skipped, t.down, t.up, t.releases), (2, 1, 4000, 2000, 3));
        assert_eq!(s.last_run().unwrap().kind, "scheduled");
        s.add_mirror_usage("Me/X", 2, 100, 50, true).unwrap();
        s.add_mirror_usage("me/x", 1, 10, 5, false).unwrap();
        let u = &s.mirror_usage().unwrap()["me/x"];
        assert_eq!((u.releases, u.down, u.up), (3, 110, 55));
        assert!(u.last_ok.is_some());
        s.reset_stats().unwrap();
        assert_eq!(s.totals().unwrap().runs, 0);
    }

    #[test]
    fn export_roundtrip_and_merge() {
        let s = temp_store("export");
        s.add_mirror(&m("a/b", "me/one")).unwrap();
        let json = serde_json::to_string(&s.export().unwrap()).unwrap();
        let back: Export = serde_json::from_str(&json).unwrap();
        let t = temp_store("export2");
        t.add_mirror(&m("x/y", "me/two")).unwrap();
        assert_eq!(t.merge_mirrors(&back.mirrors).unwrap(), 1);
        assert_eq!(t.list_mirrors().unwrap().len(), 2);
        t.replace_mirrors(&back.mirrors).unwrap();
        assert_eq!(t.list_mirrors().unwrap().len(), 1);
    }
}
