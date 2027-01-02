//! Git work done in-process with libgit2: no separate `git` program is needed.
use crate::bigfiles::{self, TooBig};
use crate::stats;
use crate::sync::{cancelled, emit, Event};
use anyhow::{bail, Context, Result};
use git2::{AutotagOption, Cred, FetchOptions, FetchPrune, PushOptions, RemoteCallbacks, Repository};
use std::cell::{Cell, RefCell};
use std::fs;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::Mutex;

/// The destination's branch holds commits that the source doesn't have, so the code can't be sent without losing them.
#[derive(Debug)]
pub struct DifferentHistory(String);

const DIFFERENT: &str = "the destination repo already has different history";

impl std::fmt::Display for DifferentHistory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{DIFFERENT} on \"{}\", so nothing was overwritten. Press Resolve next to the mirror to choose what to do.", self.0)
    }
}

impl std::error::Error for DifferentHistory {}

/// Whether a mirror's status line is about `DifferentHistory`. The line is all that a connected device sends.
pub fn is_conflict(status: &str) -> bool {
    status.contains(DIFFERENT)
}

/// Nothing to set up. libgit2's "dubious ownership" check stays on; see `open_cache`.
pub fn init() {}

/// Serializes the short window in which the ownership check is switched off (it is a process-wide setting).
static OWNER_CHECK: Mutex<()> = Mutex::new(());

/// Opens the local copy of a source repo. The cache folder is created by this program, but it can be owned by
/// another user after the data folder was copied or made portable. Only in that case, and only while opening
/// this folder, libgit2's ownership check is switched off.
fn open_cache(path: &Path) -> Result<Repository> {
    match Repository::open_bare(path) {
        Err(e) if e.code() == git2::ErrorCode::Owner => Ok(without_owner_check(|| Repository::open_bare(path))?),
        other => Ok(other?),
    }
}

/// Creates the local copy. libgit2 opens what it just made and checks who owns it, which fails on Android's
/// shared storage, so the same exception as in `open_cache` applies.
fn create_cache(path: &Path) -> Result<Repository> {
    fs::create_dir_all(path)?;
    match Repository::init_bare(path) {
        Err(e) if e.code() == git2::ErrorCode::Owner => Ok(without_owner_check(|| Repository::init_bare(path))?),
        other => Ok(other?),
    }
}

fn without_owner_check<T>(f: impl FnOnce() -> T) -> T {
    let _guard = OWNER_CHECK.lock().unwrap_or_else(|p| p.into_inner());
    unsafe { git2::opts::set_verify_owner_validation(false).ok() };
    let out = f();
    unsafe { git2::opts::set_verify_owner_validation(true).ok() };
    out
}

/// True when nothing was downloaded into the local copy yet (also after a first download that was cut off).
pub fn is_first_download(cache: &Path) -> bool {
    branch_names(cache).map(|b| b.is_empty()).unwrap_or(true)
}

/// "owner/name" from a repository address, for progress messages.
fn repo_label(url: &str) -> String {
    let p = url.trim_end_matches('/').trim_end_matches(".git");
    let mut parts = p.rsplit(['/', '\\']);
    let name = parts.next().unwrap_or(p);
    match parts.next() {
        Some(owner) => format!("{owner}/{name}"),
        None => name.to_string(),
    }
}

fn progress(label: String, done: usize, total: usize) {
    emit(Event::Progress { label, frac: Some(done as f32 / total.max(1) as f32) });
}

fn size(n: usize) -> String {
    stats::fmt_bytes(n as u64)
}

/// Username and token for GitHub. If the server asks twice, the token was refused.
fn auth(cb: &mut RemoteCallbacks<'_>, token: Option<String>) {
    let Some(token) = token else { return };
    let tries = Cell::new(0u32);
    cb.credentials(move |_url, _user, _allowed| {
        tries.set(tries.get() + 1);
        if tries.get() > 1 {
            return Err(git2::Error::from_str("the server did not accept the token"));
        }
        Cred::userpass_plaintext("x-access-token", &token)
    });
}

/// Names of the branches in the local copy of a source repo.
pub fn branch_names(cache: &Path) -> Result<Vec<String>> {
    let repo = open_cache(cache).context("opening the local copy of the source")?;
    let mut names = Vec::new();
    for b in repo.branches(Some(git2::BranchType::Local))? {
        if let Some(name) = b?.0.name()? {
            names.push(name.to_string());
        }
    }
    Ok(names)
}

/// Brings the local cache up to date with the source: all branches and tags, and drops what was deleted upstream.
/// `token` is only for GitHub sources (it lets private repos the token can read be mirrored).
/// Returns the branch the server's own HEAD points at, when it said.
pub fn fetch_source(cache: &Path, src_url: &str, token: Option<String>) -> Result<Option<String>> {
    let first = is_first_download(cache);
    let repo = if cache.join("HEAD").exists() {
        open_cache(cache).context("opening the local copy of the source")?
    } else {
        create_cache(cache).context("creating the local copy of the source")?
    };
    let name = repo_label(src_url);
    let doing = if first { format!("Downloading source of {name}") } else { format!("Getting updates for {name}") };
    emit(Event::Progress { label: format!("Connecting to {name}..."), frac: None });
    let mut remote = repo.remote_anonymous(src_url)?;

    let last = Cell::new(0usize);
    let last_pct = Cell::new(-1i64);
    let shown = Cell::new(0usize);
    let mut cb = RemoteCallbacks::new();
    cb.transfer_progress(|p| {
        let got = p.received_bytes();
        stats::add_down(got.saturating_sub(last.get()) as u64);
        last.set(got);
        let total = p.total_objects().max(1);
        let pct = (p.received_objects() * 100 / total) as i64;
        // After the last object arrives, unpacking can take a while on a phone: say so instead of sitting at 100%
        let (done, all) = (p.indexed_deltas(), p.total_deltas());
        if p.received_objects() == p.total_objects() && all > 0 {
            let pct = (done * 100 / all) as i64;
            if 100 + pct != last_pct.get() {
                last_pct.set(100 + pct);
                progress(format!("Unpacking {name}: {pct}%"), done, all);
            }
        } else if pct != last_pct.get() || got >= shown.get() + 512 * 1024 {
            last_pct.set(pct);
            shown.set(got);
            progress(format!("{doing}: {pct}% ({} so far)", size(got)), p.received_objects(), total);
        }
        !cancelled()
    });
    auth(&mut cb, token);

    let mut fo = FetchOptions::new();
    fo.remote_callbacks(cb);
    fo.prune(FetchPrune::On);
    fo.download_tags(AutotagOption::None); // tags come in through the refspec below
    remote
        .fetch(&["+refs/heads/*:refs/heads/*", "+refs/tags/*:refs/tags/*"], Some(&mut fo), None)
        .map_err(|e| if cancelled() { anyhow::anyhow!("stopped by user") } else { e.into() })
        .with_context(|| format!("fetching from {src_url}"))?;
    drop(fo);

    if last.get() > 0 {
        logln!("  fetched {} of new data", size(last.get()));
    } else {
        logln!("  source repo: nothing new");
    }
    emit(Event::ProgressClear);
    // Only some servers say which branch is the default; nothing depends on this unless the source has no API of its own
    let head = remote
        .default_branch()
        .ok()
        .and_then(|b| b.as_str().map(|s| s.strip_prefix("refs/heads/").unwrap_or(s).to_string()));
    Ok(head)
}

/// Thrown to break off an upload, see `push`.
struct StopUpload;

/// What the server had to say about a refused push, without the routine lines ("Resolving deltas...").
fn server_errors(answer: &str) -> Vec<&str> {
    answer.split(['\n', '\r']).filter_map(|l| l.trim().strip_prefix("error: ")).collect()
}

/// Sends the default branch and all tags to the destination. Anything the server refuses is reported.
pub fn push_destination(cache: &Path, dst_url: &str, token: &str, branch: &str) -> Result<()> {
    push(cache, dst_url, token, branch, true, false)
}

/// Like `push_destination`, but the code replaces whatever is on that branch. Only for when the user chose that.
pub fn overwrite_destination(cache: &Path, dst_url: &str, token: &str, branch: &str) -> Result<()> {
    push(cache, dst_url, token, branch, true, true)
}

/// Deletes the destination's other branches, and the tags that the source doesn't have. Returns what the server kept.
pub fn remove_leftovers(cache: &Path, dst_url: &str, token: &str, branch: &str) -> Result<Vec<String>> {
    let repo = open_cache(cache).context("opening the local copy of the source")?;
    let mut remote = repo.remote_anonymous(dst_url)?;
    let mut cb = RemoteCallbacks::new();
    auth(&mut cb, Some(token.to_string()));
    let names: Vec<String> = {
        let conn = remote
            .connect_auth(git2::Direction::Fetch, Some(cb), None)
            .with_context(|| format!("pushing to {dst_url}"))?;
        let list = conn.list()?.iter().map(|h| h.name().to_string()).collect();
        list
    };
    let keep = format!("refs/heads/{branch}");
    let extra: Vec<String> = names
        .into_iter()
        .filter(|n| !n.ends_with("^{}") && *n != keep)
        .filter(|n| n.starts_with("refs/heads/") || (n.starts_with("refs/tags/") && repo.find_reference(n).is_err()))
        .map(|n| format!(":{n}"))
        .collect();
    let mut kept = Vec::new();
    if extra.is_empty() {
        return Ok(kept);
    }
    {
        let mut cb = RemoteCallbacks::new();
        cb.push_update_reference(|name, status| {
            if let Some(msg) = status {
                kept.push(format!("{name}: {msg}"));
            }
            Ok(())
        });
        auth(&mut cb, Some(token.to_string()));
        let mut po = PushOptions::new();
        po.remote_callbacks(cb);
        let specs: Vec<&str> = extra.iter().map(String::as_str).collect();
        remote.push(&specs, Some(&mut po)).with_context(|| format!("pushing to {dst_url}"))?;
    }
    logln!("  removed {} old branch(es) and tag(s)", extra.len() - kept.len());
    Ok(kept)
}

/// For a releases-only check: sends the tags the releases hang on and leaves the branch alone. A destination that
/// has no branch yet gets it too, because a repository without one can't show releases properly.
pub fn push_tags(cache: &Path, dst_url: &str, token: &str, branch: &str) -> Result<()> {
    let mut remote = git2::Remote::create_detached(dst_url)?;
    let mut cb = RemoteCallbacks::new();
    auth(&mut cb, Some(token.to_string()));
    let has_branch = {
        let conn = remote
            .connect_auth(git2::Direction::Fetch, Some(cb), None)
            .with_context(|| format!("pushing to {dst_url}"))?;
        let found = conn.list()?.iter().any(|h| h.name().starts_with("refs/heads/"));
        found
    };
    push(cache, dst_url, token, branch, !has_branch, false)
}

fn push(cache: &Path, dst_url: &str, token: &str, branch: &str, with_branch: bool, overwrite: bool) -> Result<()> {
    let branch = branch.strip_prefix("refs/heads/").unwrap_or(branch);
    let repo = open_cache(cache).context("opening the local copy of the source")?;
    if with_branch && repo.find_reference(&format!("refs/heads/{branch}")).is_err() {
        let have = branch_names(cache).unwrap_or_default().join(", ");
        bail!("the source has no branch called \"{branch}\" (branches found: {})", if have.is_empty() { "none" } else { &have });
    }
    // The branch is not forced unless the user chose to replace what is there, so different history at the destination is refused instead of overwritten.
    // Tags are forced: the source is the truth, and a tag moved upstream must move here too, not fail the sync.
    let mut specs = Vec::new();
    if with_branch {
        let force = if overwrite { "+" } else { "" };
        specs.push(format!("{force}refs/heads/{branch}:refs/heads/{branch}"));
    }
    for tag in repo.tag_names(None)?.iter().flatten() {
        specs.push(format!("+refs/tags/{tag}:refs/tags/{tag}"));
    }
    if specs.is_empty() {
        logln!("  the source has no tags to send");
        return Ok(());
    }
    let mut remote = repo.remote_anonymous(dst_url)?;

    let mut rejected: Vec<String> = Vec::new();
    let sent = Cell::new(0usize);
    let name = repo_label(dst_url);
    let big: RefCell<Option<TooBig>> = RefCell::new(None);
    let answer: RefCell<Vec<u8>> = RefCell::new(Vec::new());
    emit(Event::Progress { label: format!("Sending code to {name}..."), frac: None });
    let packed = Cell::new(-1i64);
    {
        let mut cb = RemoteCallbacks::new();
        cb.pack_progress(|_, current, total| {
            let pct = (current * 100 / total.max(1)) as i64;
            if total > 0 && pct != packed.get() {
                packed.set(pct);
                progress(format!("Preparing the upload to {name}: {pct}%"), current, total);
            }
        });
        cb.push_transfer_progress(|current, total, bytes| {
            stats::add_up(bytes.saturating_sub(sent.get()) as u64);
            sent.set(bytes);
            // git2 gives this callback no way to say "stop", but it does end the upload when the callback panics, and
            // hands the panic on to the caller. `resume_unwind` does that without reporting a crash; it is caught below.
            if cancelled() {
                resume_unwind(Box::new(StopUpload));
            }
            // Called about twice a second. Always shown: the percentage counts objects, so it stands still during a big file
            if total > 0 && current >= total {
                emit(Event::Progress { label: format!("Sent {} to {name}. Waiting for GitHub to process it...", size(bytes)), frac: None });
            } else if bytes > 0 {
                let pct = current * 100 / total.max(1);
                progress(format!("Uploading code to {name}: {pct}% ({} sent)", size(bytes)), current, total);
            }
        });
        // The destination said what it has, and nothing was sent yet
        cb.push_negotiation(|updates| {
            emit(Event::Progress { label: format!("Checking the file sizes before uploading to {name}..."), frac: None });
            let updates: Vec<_> = updates.iter().map(|u| (u.src(), u.dst())).collect();
            match bigfiles::in_push(&repo, &updates)? {
                Some(found) => {
                    *big.borrow_mut() = Some(found);
                    Err(git2::Error::from_str("a file is too large"))
                }
                None => Ok(()),
            }
        });
        cb.sideband_progress(|text| {
            let mut all = answer.borrow_mut();
            if all.len() < 64 * 1024 {
                all.extend_from_slice(text);
            }
            true
        });
        cb.push_update_reference(|name, status| {
            if let Some(msg) = status {
                rejected.push(format!("{name}: {msg}"));
            }
            Ok(())
        });
        auth(&mut cb, Some(token.to_string()));
        let mut po = PushOptions::new();
        po.remote_callbacks(cb);
        let specs: Vec<&str> = specs.iter().map(String::as_str).collect();
        let pushed = catch_unwind(AssertUnwindSafe(|| remote.push(&specs, Some(&mut po)))).unwrap_or_else(|thrown| {
            if !thrown.is::<StopUpload>() {
                resume_unwind(thrown);
            }
            Err(git2::Error::from_str("stopped by user"))
        });
        if let Err(e) = pushed {
            if cancelled() {
                bail!("stopped by user");
            }
            if let Some(found) = big.take() {
                return Err(found.into());
            }
            if e.code() == git2::ErrorCode::NotFastForward {
                return Err(DifferentHistory(branch.to_string()).into());
            }
            return Err(anyhow::Error::new(e).context(format!("pushing to {dst_url}")));
        }
    }
    if !rejected.is_empty() {
        let answer = answer.take();
        let answer = String::from_utf8_lossy(&answer);
        if let Some(found) = bigfiles::in_answer(&answer) {
            return Err(found.into());
        }
        for line in server_errors(&answer) {
            logln!("  GitHub says: {line}");
        }
        let first: Vec<_> = rejected.iter().take(3).cloned().collect();
        bail!("GitHub refused {} update(s): {}", rejected.len(), first.join(" | "));
    }
    if sent.get() > 0 {
        logln!("  sent {} of new data", size(sent.get()));
    } else {
        logln!("  destination repo: already up to date");
    }
    emit(Event::ProgressClear);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use git2::Signature;

    fn temp(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("gm-git-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn commit(repo: &Repository, file: &str, text: &str, msg: &str) -> git2::Oid {
        let root = repo.workdir().unwrap().to_path_buf();
        fs::write(root.join(file), text).unwrap();
        let mut idx = repo.index().unwrap();
        idx.add_path(Path::new(file)).unwrap();
        idx.write().unwrap();
        let tree = repo.find_tree(idx.write_tree().unwrap()).unwrap();
        let sig = Signature::now("t", "t@example.com").unwrap();
        let parents: Vec<git2::Commit> = repo.head().ok().and_then(|h| h.peel_to_commit().ok()).into_iter().collect();
        let refs: Vec<&git2::Commit> = parents.iter().collect();
        repo.commit(Some("HEAD"), &sig, &sig, msg, &tree, &refs).unwrap()
    }

    #[test]
    fn mirrors_branch_and_tags_then_picks_up_updates_and_deletions() {
        let base = temp("flow");
        let src = base.join("src");
        let dst = base.join("dst.git");
        let cache = base.join("cache.git");
        let repo = Repository::init(&src).unwrap();
        let first = commit(&repo, "a.txt", "one", "first");
        let branch = repo.head().unwrap().shorthand().unwrap().to_string();
        repo.tag_lightweight("v1", &repo.find_object(first, None).unwrap(), false).unwrap();
        Repository::init_bare(&dst).unwrap();

        let src_url = src.to_str().unwrap();
        let dst_url = dst.to_str().unwrap();
        fetch_source(&cache, src_url, None).unwrap();
        push_destination(&cache, dst_url, "unused", &branch).unwrap();
        let out = Repository::open_bare(&dst).unwrap();
        assert!(out.find_reference("refs/tags/v1").is_ok());
        assert_eq!(out.find_reference(&format!("refs/heads/{branch}")).unwrap().target(), Some(first));

        // a new commit and tag upstream, and the old tag deleted
        let second = commit(&repo, "a.txt", "two", "second");
        repo.tag_lightweight("v2", &repo.find_object(second, None).unwrap(), false).unwrap();
        repo.tag_delete("v1").unwrap();
        fetch_source(&cache, src_url, None).unwrap();
        let c = Repository::open_bare(&cache).unwrap();
        assert!(c.find_reference("refs/tags/v1").is_err(), "deleted upstream tags are pruned from the cache");
        push_destination(&cache, dst_url, "unused", &branch).unwrap();
        let out = Repository::open_bare(&dst).unwrap();
        assert!(out.find_reference("refs/tags/v2").is_ok());
        assert_eq!(out.find_reference(&format!("refs/heads/{branch}")).unwrap().target(), Some(second));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_destination_with_different_history_is_refused_not_overwritten() {
        let base = temp("diverged");
        let src = base.join("src");
        let dst = base.join("dst");
        let cache = base.join("cache.git");
        let repo = Repository::init(&src).unwrap();
        commit(&repo, "a.txt", "source", "s");
        let branch = repo.head().unwrap().shorthand().unwrap().to_string();
        // the destination is a bare repo that already holds unrelated work on the same branch
        let other = Repository::init(&dst).unwrap();
        let theirs = commit(&other, "b.txt", "different", "unrelated");
        let bare = base.join("bare.git");
        Repository::init_bare(&bare).unwrap();
        let mut r = other.remote_anonymous(bare.to_str().unwrap()).unwrap();
        r.push(&[format!("refs/heads/{branch}:refs/heads/{branch}")], None).unwrap();

        fetch_source(&cache, src.to_str().unwrap(), None).unwrap();
        let err = push_destination(&cache, bare.to_str().unwrap(), "unused", &branch).unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains("different history") && text.contains("nothing was overwritten"), "{text}");
        let still = Repository::open_bare(&bare).unwrap();
        assert_eq!(still.find_reference(&format!("refs/heads/{branch}")).unwrap().target(), Some(theirs));
        assert!(err.is::<DifferentHistory>() && is_conflict(&format!("Queued · Failed: {}", crate::errors::friendly(&err))));

        // The user chose to replace it: the source's code is there, and nothing of the old content
        let ours = repo.head().unwrap().target().unwrap();
        repo.tag_lightweight("v1", &repo.find_object(ours, None).unwrap(), false).unwrap();
        fetch_source(&cache, src.to_str().unwrap(), None).unwrap();
        still.reference("refs/heads/old", theirs, false, "").unwrap();
        still.reference("refs/tags/v0", theirs, false, "").unwrap();
        let url = bare.to_str().unwrap();
        overwrite_destination(&cache, url, "unused", &branch).unwrap();
        assert!(remove_leftovers(&cache, url, "unused", &branch).unwrap().is_empty());
        let now = Repository::open_bare(&bare).unwrap();
        let mut names: Vec<String> = now.references().unwrap().map(|r| r.unwrap().name().unwrap().to_string()).collect();
        names.sort();
        assert_eq!(names, [format!("refs/heads/{branch}"), "refs/tags/v1".to_string()]);
        assert_eq!(now.find_reference(&names[0]).unwrap().target(), Some(ours));
        push_destination(&cache, url, "unused", &branch).unwrap(); // an ordinary check works again
        let _ = fs::remove_dir_all(&base);
    }

    /// Needs internet: `cargo test -- --ignored`
    #[test]
    #[ignore]
    fn fetches_a_real_public_repo_over_https() {
        let base = temp("net");
        let cache = base.join("cache.git");
        fetch_source(&cache, "https://github.com/octocat/Hello-World.git", None).unwrap();
        let repo = Repository::open_bare(&cache).unwrap();
        assert!(repo.find_reference("refs/heads/master").is_ok());
        assert!(crate::stats::snapshot().down > 0, "downloaded bytes are counted");
        fetch_source(&cache, "https://github.com/octocat/Hello-World.git", None).unwrap(); // second run: nothing new
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn lists_branches_and_reports_the_source_head() {
        let base = temp("headname");
        let src = base.join("src");
        let cache = base.join("cache.git");
        let repo = Repository::init(&src).unwrap();
        let first = commit(&repo, "a.txt", "one", "first");
        let branch = repo.head().unwrap().shorthand().unwrap().to_string();
        repo.branch("other", &repo.find_commit(first).unwrap(), false).unwrap();
        let head = fetch_source(&cache, src.to_str().unwrap(), None).unwrap();
        println!("remote head after fetch: {head:?}");
        let mut names = branch_names(&cache).unwrap();
        names.sort();
        let mut want = vec![branch.clone(), "other".to_string()];
        want.sort();
        assert_eq!(names, want);
        if let Some(h) = head {
            assert_eq!(h, branch); // when the server says, it says the branch HEAD points at
        }
        let _ = fs::remove_dir_all(&base);
    }

    /// Only root can hand a folder to another user, so elsewhere this checks nothing.
    #[cfg(unix)]
    #[test]
    fn a_first_download_works_in_a_folder_owned_by_someone_else() {
        let base = temp("owner");
        let src = base.join("src");
        let cache = base.join("cache.git");
        let repo = Repository::init(&src).unwrap();
        commit(&repo, "a.txt", "x", "c");
        fs::create_dir_all(&cache).unwrap();
        if std::os::unix::fs::chown(&cache, Some(65534), Some(65534)).is_ok() {
            fetch_source(&cache, src.to_str().unwrap(), None).unwrap();
            assert!(!is_first_download(&cache));
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_tags_only_push_leaves_an_existing_branch_alone() {
        let base = temp("tagsonly");
        let src = base.join("src");
        let dst = base.join("dst.git");
        let cache = base.join("cache.git");
        let repo = Repository::init(&src).unwrap();
        let first = commit(&repo, "a.txt", "one", "first");
        let branch = repo.head().unwrap().shorthand().unwrap().to_string();
        Repository::init_bare(&dst).unwrap();
        let dst_url = dst.to_str().unwrap();
        fetch_source(&cache, src.to_str().unwrap(), None).unwrap();
        push_destination(&cache, dst_url, "unused", &branch).unwrap();

        let second = commit(&repo, "a.txt", "two", "second");
        repo.tag_lightweight("v2", &repo.find_object(second, None).unwrap(), false).unwrap();
        fetch_source(&cache, src.to_str().unwrap(), None).unwrap();
        push_tags(&cache, dst_url, "unused", &branch).unwrap();
        let out = Repository::open_bare(&dst).unwrap();
        assert!(out.find_reference("refs/tags/v2").is_ok());
        assert_eq!(out.find_reference(&format!("refs/heads/{branch}")).unwrap().target(), Some(first));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_file_github_refuses_stops_the_push_before_anything_is_sent() {
        let base = temp("toobig");
        let (src, dst, cache) = (base.join("src"), base.join("dst.git"), base.join("cache.git"));
        let repo = Repository::init(&src).unwrap();
        commit(&repo, "big.bin", &"x".repeat(bigfiles::LIMIT as usize + 1), "big");
        commit(&repo, "big.bin", "small again", "smaller");
        let branch = repo.head().unwrap().shorthand().unwrap().to_string();
        let out = Repository::init_bare(&dst).unwrap();
        fetch_source(&cache, src.to_str().unwrap(), None).unwrap();
        let err = push_destination(&cache, dst.to_str().unwrap(), "unused", &branch).unwrap_err();
        assert_eq!(err.downcast_ref::<TooBig>().map(|b| b.path.as_str()), Some("big.bin"), "{err:#}");
        assert!(out.is_empty().unwrap());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn only_the_servers_errors_are_shown() {
        let said = "Resolving deltas: 10%\rResolving deltas: 100%, done.\nerror: GH013: Repository rule violations\n\nwarning: x\n";
        assert_eq!(server_errors(said), ["GH013: Repository rule violations"]);
    }

    #[test]
    fn missing_branch_is_a_clear_error() {
        let base = temp("nobranch");
        let src = base.join("src");
        let cache = base.join("cache.git");
        let repo = Repository::init(&src).unwrap();
        commit(&repo, "a.txt", "x", "c");
        fetch_source(&cache, src.to_str().unwrap(), None).unwrap();
        let err = push_destination(&cache, base.join("nowhere").to_str().unwrap(), "t", "does-not-exist").unwrap_err();
        assert!(format!("{err}").contains("no branch"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_tag_moved_upstream_is_moved_at_the_destination_too() {
        let base = temp("movedtag");
        let src = base.join("src");
        let dst = base.join("dst.git");
        let cache = base.join("cache.git");
        let repo = Repository::init(&src).unwrap();
        let first = commit(&repo, "a.txt", "one", "first");
        let second = commit(&repo, "a.txt", "two", "second");
        let branch = repo.head().unwrap().shorthand().unwrap().to_string();
        repo.tag_lightweight("v1", &repo.find_object(second, None).unwrap(), false).unwrap();
        Repository::init_bare(&dst).unwrap();
        fetch_source(&cache, src.to_str().unwrap(), None).unwrap();
        push_destination(&cache, dst.to_str().unwrap(), "unused", &branch).unwrap();

        // the tag is moved back to an older commit upstream: not a fast-forward, so a plain push would be refused
        repo.tag_lightweight("v1", &repo.find_object(first, None).unwrap(), true).unwrap();
        fetch_source(&cache, src.to_str().unwrap(), None).unwrap();
        push_destination(&cache, dst.to_str().unwrap(), "unused", &branch).unwrap();
        let out = Repository::open_bare(&dst).unwrap();
        assert_eq!(out.find_reference("refs/tags/v1").unwrap().target(), Some(first));
        let _ = fs::remove_dir_all(&base);
    }
}
