//! Files that GitHub refuses. One file over its limit anywhere in the history makes it turn down the whole upload, and
//! only after everything was sent. So such a file is looked for before the source is downloaded (where its server can
//! list file sizes), and in any case before anything is uploaded.
use crate::stats::fmt_bytes;
use crate::sync::cancelled;
use anyhow::{bail, Result};
use git2::{ObjectType, Oid, Repository};
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;

/// GitHub's limit for one file in a repository.
#[cfg(not(test))]
const LIMIT: u64 = 100 * 1024 * 1024;
/// Small, so that the tests don't have to push 100 MB around.
#[cfg(test)]
pub(crate) const LIMIT: u64 = 1024 * 1024;

const MARK: &str = "is too large for GitHub";

/// How far things got before the file was found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Found {
    BeforeDownload,
    BeforeUpload,
    /// GitHub itself said so, after the upload.
    ByGitHub,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TooBig {
    pub path: String,
    /// In words, such as "254.1 MB".
    pub size: String,
    pub found: Found,
}

impl std::fmt::Display for TooBig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let so_far = match self.found {
            Found::BeforeDownload => "The repo was not downloaded.",
            Found::BeforeUpload => "Nothing was uploaded.",
            Found::ByGitHub => "GitHub refused the upload.",
        };
        write!(
            f,
            "\"{}\" ({}) {MARK}, which allows at most 100 MB per file, so this repo can't be mirrored. {so_far} \
             Removing this mirror is recommended: it will keep failing unless the source deletes that file from its whole history.",
            self.path, self.size
        )
    }
}

impl std::error::Error for TooBig {}

/// Whether a mirror's status line is about `TooBig`. The line is all that a connected device sends.
pub fn is_too_big(status: &str) -> bool {
    status.contains(MARK)
}

// ---------- before the download ----------

/// The most pages of the file list to read (a page is 1000 files, about 250 KB before compression).
const MAX_PAGES: usize = 50;

/// Sources that were turned down, with the commit that was looked at: as long as that is still the newest one, the
/// next checks don't have to read the file list again.
static KNOWN: Mutex<BTreeMap<String, (String, TooBig)>> = Mutex::new(BTreeMap::new());

#[derive(Deserialize)]
struct Branch {
    commit: Commit,
}

#[derive(Deserialize)]
struct Commit {
    id: String,
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    tree: Vec<File>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
struct File {
    path: String,
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    size: u64,
}

/// Looks through the newest files of a Forgejo or Gitea repo. `api` is the repo's API address and `get` reads one
/// address. Older commits can't be seen this way; `in_push` covers those.
pub fn in_source(api: &str, branch: &str, get: impl Fn(&str) -> Result<serde_json::Value>) -> Result<Option<TooBig>> {
    let tip: Branch = serde_json::from_value(get(&format!("{api}/branches/{branch}"))?)?;
    let commit = tip.commit.id;
    let known = || KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, big)) = known().get(api).filter(|(at, _)| *at == commit) {
        return Ok(Some(big.clone()));
    }
    let found = in_file_list(api, &commit, get)?;
    if let Some(big) = &found {
        known().insert(api.to_string(), (commit, big.clone()));
    }
    Ok(found)
}

fn in_file_list(api: &str, commit: &str, get: impl Fn(&str) -> Result<serde_json::Value>) -> Result<Option<TooBig>> {
    for page in 1..=MAX_PAGES {
        if cancelled() {
            bail!("stopped by user");
        }
        let list: Page = serde_json::from_value(get(&format!("{api}/git/trees/{commit}?recursive=true&per_page=1000&page={page}"))?)?;
        if let Some(f) = list.tree.iter().find(|f| f.kind == "blob" && f.size > LIMIT) {
            return Ok(Some(TooBig { path: f.path.clone(), size: fmt_bytes(f.size), found: Found::BeforeDownload }));
        }
        if !list.truncated || list.tree.is_empty() {
            break;
        }
    }
    Ok(None)
}

// ---------- before the upload ----------

/// Looks through everything a push is about to send. `updates` holds, for each branch and tag, what the destination has
/// now (zero when nothing) and what it will get; commits that are already there are left out.
pub fn in_push(repo: &Repository, updates: &[(Oid, Oid)]) -> Result<Option<TooBig>, git2::Error> {
    in_push_over(repo, updates, LIMIT)
}

fn in_push_over(repo: &Repository, updates: &[(Oid, Oid)], limit: u64) -> Result<Option<TooBig>, git2::Error> {
    let commit_of = |id: Oid| repo.find_object(id, None).and_then(|o| o.peel_to_commit()).map(|c| c.id()).ok();
    let mut walk = repo.revwalk()?;
    let mut any = false;
    for (old, new) in updates {
        if old != new && !new.is_zero() {
            if let Some(c) = commit_of(*new) {
                walk.push(c)?;
                any = true;
            }
        }
        if !old.is_zero() {
            if let Some(c) = commit_of(*old) {
                walk.hide(c)?;
            }
        }
    }
    if !any {
        return Ok(None);
    }
    let odb = repo.odb()?;
    let mut seen: HashSet<Oid> = HashSet::new();
    for id in walk {
        if cancelled() {
            return Err(git2::Error::from_str("stopped by user"));
        }
        let mut folders = vec![(repo.find_commit(id?)?.tree_id(), String::new())];
        while let Some((folder, prefix)) = folders.pop() {
            if !seen.insert(folder) {
                continue;
            }
            for entry in repo.find_tree(folder)?.iter() {
                let path = || format!("{prefix}{}", String::from_utf8_lossy(entry.name_bytes()));
                match entry.kind() {
                    Some(ObjectType::Tree) => folders.push((entry.id(), format!("{}/", path()))),
                    Some(ObjectType::Blob) if seen.insert(entry.id()) => {
                        let size = odb.read_header(entry.id())?.0 as u64;
                        if size > limit {
                            return Ok(Some(TooBig { path: path(), size: fmt_bytes(size), found: Found::BeforeUpload }));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(None)
}

// ---------- after the upload ----------

/// Reads the file out of GitHub's own message: "error: File a/b.dll is 254.08 MB; this exceeds GitHub's file size limit".
/// The warnings about files over 50 MB look alike and don't count.
pub fn in_answer(text: &str) -> Option<TooBig> {
    text.lines().find_map(|line| {
        let (file, _) = line.split_once("; this exceeds GitHub's file size limit")?;
        let (_, file) = file.split_once("File ")?;
        let (path, size) = file.rsplit_once(" is ")?;
        Some(TooBig { path: path.into(), size: size.into(), found: Found::ByGitHub })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::Cell;

    #[test]
    fn the_file_list_is_read_page_by_page_and_remembered_until_the_source_changes() {
        let (reads, commit) = (Cell::new(0), Cell::new("c1"));
        let get = |url: &str| {
            if url.ends_with("/branches/main") {
                return Ok(json!({ "commit": { "id": commit.get() } }));
            }
            reads.set(reads.get() + 1);
            assert!(url.contains(&format!("/git/trees/{}?", commit.get())), "{url}");
            Ok(if url.ends_with("&page=1") {
                // Exactly the limit is still allowed
                json!({ "truncated": true, "tree": [{ "path": "ok.bin", "type": "blob", "size": LIMIT }, { "path": "dir", "type": "tree" }] })
            } else if commit.get() == "c1" {
                json!({ "truncated": true, "tree": [{ "path": "lib/big.dll", "type": "blob", "size": LIMIT + 1 }] })
            } else {
                json!({ "truncated": false, "tree": [] })
            })
        };
        let api = "https://example.com/api/v1/repos/pages/test";
        let big = in_source(api, "main", get).unwrap().unwrap();
        assert_eq!((big.path.as_str(), big.found, reads.get()), ("lib/big.dll", Found::BeforeDownload, 2));
        assert_eq!(in_source(api, "main", get).unwrap(), Some(big));
        assert_eq!(reads.get(), 2, "the same commit is not read again");
        commit.set("c2");
        assert_eq!(in_source(api, "main", get).unwrap(), None);
    }

    #[test]
    fn a_file_deleted_later_is_still_found_in_what_is_sent() {
        let dir = std::env::temp_dir().join(format!("gm-big-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let repo = Repository::init_bare(&dir).unwrap();
        let commit = |files: &[(&str, usize)], parent: Option<Oid>| {
            let mut sub = repo.treebuilder(None).unwrap();
            for (name, size) in files {
                sub.insert(name, repo.blob(&vec![b'x'; *size]).unwrap(), 0o100644).unwrap();
            }
            let mut root = repo.treebuilder(None).unwrap();
            root.insert("bin", sub.write().unwrap(), 0o040000).unwrap();
            let tree = repo.find_tree(root.write().unwrap()).unwrap();
            let sig = git2::Signature::now("t", "t@example.com").unwrap();
            let parents: Vec<_> = parent.iter().map(|p| repo.find_commit(*p).unwrap()).collect();
            repo.commit(None, &sig, &sig, "c", &tree, &parents.iter().collect::<Vec<_>>()).unwrap()
        };
        let one = commit(&[("small", 10), ("big.dll", 200)], None);
        let two = commit(&[("small", 10)], Some(one));
        let three = commit(&[("small", 20)], Some(two));
        let none = Oid::zero();
        let big = in_push_over(&repo, &[(none, three)], 100).unwrap().unwrap();
        assert_eq!((big.path.as_str(), big.found), ("bin/big.dll", Found::BeforeUpload));
        assert_eq!(in_push_over(&repo, &[(none, three)], 200).unwrap(), None);
        assert_eq!(in_push_over(&repo, &[(two, three)], 100).unwrap(), None, "what is already there is not sent");
        assert_eq!(in_push_over(&repo, &[(three, three)], 5).unwrap(), None);
        // A destination that has something unknown here is no problem
        let unknown = Oid::from_str("0123456789012345678901234567890123456789").unwrap();
        assert!(in_push_over(&repo, &[(unknown, one)], 100).unwrap().is_some());
        drop(repo);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn githubs_answer_names_the_file() {
        let text = "warning: File a.zip is 88.34 MB; this is larger than GitHub's recommended maximum file size of 50.00 MB\n\
                    error: File bin/what is this.dll is 254.08 MB; this exceeds GitHub's file size limit of 100.00 MB\n";
        let big = in_answer(text).unwrap();
        assert_eq!((big.path.as_str(), big.size.as_str()), ("bin/what is this.dll", "254.08 MB"));
        assert!(in_answer(text.lines().next().unwrap()).is_none());
        let status = format!("Queued · Failed: {}", crate::errors::friendly(&big.into()));
        assert!(is_too_big(&status) && status.contains("Removing this mirror is recommended"), "{status}");
    }
}
