//! The SQLite database: mirrors, settings and what has already been copied.
use crate::config::Mirror;
use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub type Signature = BTreeMap<String, u64>;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    pub theme: String, // "system" | "dark" | "light"
    pub log_to_file: bool,
    pub check_minutes: u32,
    /// Pure black background when the dark theme is on.
    pub amoled: bool,
    /// Where kept files go. Empty means the "downloads" folder inside the data folder.
    #[serde(skip_serializing)]
    pub downloads_dir: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { theme: "system".into(), log_to_file: false, check_minutes: 30, amoled: false, downloads_dir: String::new() }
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
        c.execute_batch("PRAGMA journal_mode=WAL;")?;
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

    pub fn remove_mirror(&self, dst: &str, forget_history: bool) -> Result<()> {
        let c = self.conn()?;
        c.execute("DELETE FROM mirrors WHERE dst=?1", params![dst])?;
        if forget_history {
            for table in ["synced", "issue_map", "comment_map", "issue_sync"] {
                c.execute(&format!("DELETE FROM {table} WHERE dst=?1"), params![dst])?;
            }
        }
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

    fn get(&self, key: &str) -> Option<String> {
        self.conn().ok()?.query_row("SELECT value FROM settings WHERE key=?1", params![key], |r| r.get(0)).ok()
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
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
            amoled: self.get("amoled").map(|v| v == "1").unwrap_or(d.amoled),
            downloads_dir: self.get("downloads_dir").unwrap_or(d.downloads_dir),
        }
    }

    pub fn save_settings(&self, s: &Settings) -> Result<()> {
        self.set("theme", &s.theme)?;
        self.set("log_to_file", if s.log_to_file { "1" } else { "0" })?;
        self.set("check_minutes", &s.check_minutes.clamp(1, 1440).to_string())?;
        self.set("amoled", if s.amoled { "1" } else { "0" })?;
        self.set("downloads_dir", s.downloads_dir.trim())?;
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

    // ---- moving the data folder ----

    /// Folds the write-ahead log into the main file, so copying just that one file is safe.
    pub fn checkpoint(&self) -> Result<()> {
        self.conn()?.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }

    // ---- backup ----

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
    fn settings_and_history_persist() {
        let s = temp_store("persist");
        let st = Settings { theme: "dark".into(), log_to_file: true, check_minutes: 90, amoled: true, downloads_dir: String::new() };
        s.save_settings(&st).unwrap();
        assert_eq!(s.load_settings(), st);
        let sig: Signature = [("f.zip".to_string(), 5u64)].into();
        s.mark_done("me/x", "v1", &sig).unwrap();
        assert_eq!(s.load_done("me/x").unwrap().get("v1"), Some(&sig));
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
