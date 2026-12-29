//! The local copies of the source repositories (the `cache` folder): how much space they take, and deleting them.
//! Deleting is always safe: a mirror downloads its code again on its next check.
use crate::config::{parse_src, Mirror};
use crate::stats::fmt_bytes;
use crate::store::Store;
use crate::sync;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::Duration;

/// A check holds this while it fetches and pushes, and clearing needs it: the copies can't be deleted under it.
static IN_USE: Mutex<()> = Mutex::new(());

/// Which local copies are meant.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Which {
    All,
    /// Those that no mirror on the list uses, and what interrupted checks left behind.
    Removed,
    /// Those that only mirrors that are turned off use.
    Off,
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Sizes {
    pub all: u64,
    pub removed: u64,
    pub off: u64,
}

pub struct Cleared {
    pub freed: u64,
    /// Set when something could not be deleted, in words for the user.
    pub problem: Option<String>,
}

impl Cleared {
    pub fn message(&self) -> String {
        let freed = format!("{} freed.", fmt_bytes(self.freed));
        match &self.problem {
            Some(p) => format!("{freed} {p}"),
            None => freed,
        }
    }
}

/// Waits until nobody is clearing the copies, and keeps them from being cleared until the guard is dropped.
pub(crate) fn use_copies() -> MutexGuard<'static, ()> {
    IN_USE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The folder name of the local copy of a source.
pub(crate) fn folder_name(host: Option<&str>, path: &str) -> String {
    let slug = path.replace('/', "__");
    match host {
        Some(h) => format!("{h}__{slug}.git"),
        None => format!("{slug}.git"),
    }
}

/// What a folder in the cache belongs to. A source that several mirrors copy from counts as used while one of them
/// is on. Upper and lower case are the same here, as they are on Windows and on a phone's shared storage.
fn owner(folder: &str, mirrors: &[Mirror]) -> Option<Which> {
    let mut found = Some(Which::Removed);
    for m in mirrors {
        let Ok(s) = parse_src(&m.src) else { continue };
        if folder_name(s.host.as_deref(), &s.path).eq_ignore_ascii_case(folder) {
            if m.enabled {
                return None;
            }
            found = Some(Which::Off);
        }
    }
    found
}

/// Everything that can be deleted, with what it belongs to (None: a mirror that is on). `extra` is a folder Git-Mirror
/// used before: on Android the app's own storage, once the user has picked another folder. Nothing uses what is there.
fn copies(dir: &Path, extra: Option<&Path>, mirrors: &[Mirror]) -> Vec<(PathBuf, Option<Which>)> {
    let entries = |d: &Path| -> Vec<PathBuf> {
        // .nomedia keeps the copies out of the phone's gallery, so it stays
        fs::read_dir(d).map(|rd| rd.flatten().filter(|e| e.file_name() != ".nomedia").map(|e| e.path()).collect()).unwrap_or_default()
    };
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut out: Vec<_> = entries(&dir.join("cache")).into_iter().map(|p| (p.clone(), owner(&name(&p), mirrors))).collect();
    if !sync::is_busy() {
        // Release files of a check that was cut off; a running check is using this folder
        out.extend(entries(&dir.join("tmp")).into_iter().map(|p| (p, Some(Which::Removed))));
    }
    let same = |a: &Path, b: &Path| a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b);
    if let Some(old) = extra.filter(|e| !same(e, dir)) {
        for sub in ["cache", "tmp"] {
            out.extend(entries(&old.join(sub)).into_iter().map(|p| (p, Some(Which::Removed))));
        }
    }
    out
}

fn size_of(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else { return 0 };
    if meta.is_dir() {
        return fs::read_dir(path).map(|rd| rd.flatten().map(|e| size_of(&e.path())).sum()).unwrap_or(0);
    }
    if meta.is_file() { meta.len() } else { 0 }
}

/// Reads every file's size, which can take seconds on a phone.
pub fn sizes(dir: &Path, store: &Store) -> Result<Sizes> {
    let mut s = Sizes::default();
    for (path, belongs) in copies(dir, crate::config::private_dir().as_deref(), &store.list_mirrors()?) {
        let n = size_of(&path);
        s.all += n;
        match belongs {
            Some(Which::Removed) => s.removed += n,
            Some(Which::Off) => s.off += n,
            _ => {}
        }
    }
    Ok(s)
}

/// Deletes local copies. Works during a check too, except while that check is using them.
pub fn clear(dir: &Path, store: &Store, which: Which) -> Result<Cleared> {
    let _guard = match IN_USE.try_lock() {
        Ok(g) => g,
        Err(TryLockError::Poisoned(p)) => p.into_inner(),
        Err(TryLockError::WouldBlock) => bail!("A check is copying code right now. Stop it or wait a moment, then try again."),
    };
    let mirrors = store.list_mirrors()?; // when the list can't be read, nothing may count as removed
    let mut out = Cleared { freed: 0, problem: None };
    let mut failed: Option<(PathBuf, String)> = None;
    for (path, belongs) in copies(dir, crate::config::private_dir().as_deref(), &mirrors) {
        if which != Which::All && belongs != Some(which) {
            continue;
        }
        let before = size_of(&path);
        let error = delete(&path);
        out.freed += before - size_of(&path).min(before);
        if let Some(e) = error {
            failed.get_or_insert((path, e));
        }
    }
    let what = match which {
        Which::All => "Cleared the cache",
        Which::Removed => "Cleared the local copies of removed mirrors",
        Which::Off => "Cleared the local copies of mirrors that are off",
    };
    logln!("{what} ({}).", fmt_bytes(out.freed));
    if let Some((path, e)) = failed {
        logln!("  Could not delete everything. {}: {e}", path.display());
        out.problem = Some(format!("Some files could not be deleted ({e}). Try again, or restart Git-Mirror first."));
    }
    Ok(out)
}

/// Deletes a file or folder. Returns why, if something is left.
fn delete(path: &Path) -> Option<String> {
    let mut error = None;
    // Shared storage on a phone can refuse for a moment, for example while the gallery looks at the files
    for wait in [0, 200, 1000] {
        std::thread::sleep(Duration::from_millis(wait));
        error = None;
        delete_tree(path, &mut error);
        if error.is_none() {
            break;
        }
    }
    error
}

/// One file that can't be deleted doesn't keep the others: everything else still goes.
fn delete_tree(path: &Path, error: &mut Option<String>) {
    let Ok(meta) = fs::symlink_metadata(path) else { return }; // gone already
    let result = if meta.is_dir() {
        match fs::read_dir(path) {
            Ok(rd) => rd.flatten().for_each(|e| delete_tree(&e.path(), error)),
            Err(e) => {
                error.get_or_insert(e.to_string());
            }
        }
        fs::remove_dir(path)
    } else {
        fs::remove_file(path).or_else(|e| {
            // Git makes its files read-only, and Windows doesn't delete such files
            if !cfg!(windows) || !meta.permissions().readonly() {
                return Err(e);
            }
            let mut p = meta.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            p.set_readonly(false);
            fs::set_permissions(path, p)?;
            fs::remove_file(path)
        })
    };
    if let Err(e) = result {
        if e.kind() != std::io::ErrorKind::NotFound {
            error.get_or_insert(e.to_string()); // the first one is the cause; "not empty" only follows from it
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mirror(src: &str, dst: &str, enabled: bool) -> Mirror {
        Mirror { src: src.into(), dst: dst.into(), enabled, keep_files: false, issues: false }
    }

    fn put(path: PathBuf, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, vec![0; bytes]).unwrap();
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut all: Vec<_> = fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
        all.sort();
        all
    }

    #[test]
    fn a_source_is_in_use_while_one_of_its_mirrors_is_on() {
        let list = [mirror("a/on", "me/1", true), mirror("a/off", "me/2", false), mirror("A/Both", "me/3", false), mirror("a/both", "me/4", true), mirror("https://codeberg.org/a/off", "me/5", true)];
        assert_eq!(owner("a__on.git", &list), None);
        assert_eq!(owner("a__off.git", &list), Some(Which::Off));
        assert_eq!(owner("a__both.git", &list), None);
        assert_eq!(owner("codeberg.org__a__off.git", &list), None);
        assert_eq!(owner("a__gone.git", &list), Some(Which::Removed));
    }

    #[test]
    fn each_part_is_deleted_on_its_own() {
        let root = std::env::temp_dir().join(format!("gm-cache-{}", std::process::id()));
        fs::remove_dir_all(&root).ok();
        let (dir, old) = (root.join("data"), root.join("old"));
        let list = [mirror("a/on", "me/1", true), mirror("a/off", "me/2", false)];
        for (name, n) in [("a__on.git", 1), ("a__off.git", 20), ("a__gone.git", 300)] {
            put(dir.join("cache").join(name).join("objects/pack/p.pack"), n);
        }
        put(dir.join("cache/.nomedia"), 0);
        put(dir.join("downloads/keep.zip"), 5);
        put(old.join("cache/x.git/HEAD"), 4000);
        put(old.join("state/git-mirror.db"), 7);
        // As git leaves its files
        let pack = dir.join("cache/a__gone.git/objects/pack/p.pack");
        let mut p = fs::metadata(&pack).unwrap().permissions();
        p.set_readonly(true);
        fs::set_permissions(&pack, p).unwrap();

        let clear_these = |which: Option<Which>| {
            for (path, belongs) in copies(&dir, Some(&old), &list) {
                if belongs == which {
                    assert_eq!(delete(&path), None);
                }
            }
        };
        assert_eq!(copies(&dir, Some(&old), &list).iter().map(|(p, _)| size_of(p)).sum::<u64>(), 4321);
        assert_eq!(copies(&dir, Some(&dir), &list).len(), 3); // the same folder is not counted twice
        clear_these(Some(Which::Removed));
        assert_eq!(names(&dir.join("cache")), [".nomedia", "a__off.git", "a__on.git"]);
        assert!(names(&old.join("cache")).is_empty() && old.join("state/git-mirror.db").exists());
        clear_these(Some(Which::Off));
        clear_these(None);
        assert_eq!(names(&dir.join("cache")), [".nomedia"]);
        assert!(dir.join("downloads/keep.zip").exists());
        fs::remove_dir_all(&root).ok();
    }

    #[cfg(windows)]
    #[test]
    fn one_locked_file_does_not_keep_the_rest() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = std::env::temp_dir().join(format!("gm-locked-{}", std::process::id()));
        for n in ["a", "b", "c"] {
            put(root.join("x.git").join(n), 10);
        }
        let held = fs::OpenOptions::new().read(true).share_mode(1).open(root.join("x.git/b")).unwrap();
        assert!(delete(&root.join("x.git")).is_some());
        assert_eq!(names(&root.join("x.git")), ["b"]);
        drop(held);
        assert_eq!(delete(&root.join("x.git")), None);
        assert!(!root.join("x.git").exists());
        fs::remove_dir_all(&root).ok();
    }
}
