//! Copies issues and pull requests (GitHub sources only) into issues of the destination repo.
//!
//! Pull requests can't be recreated as real pull requests without their branches, so they
//! become issues titled "[PR #n] ...". Authors can't be impersonated, so each item and comment
//! starts with a short "originally by" line.
//!
//! GitHub allows at most 80 new issues/comments a minute and 500 an hour per account, and blocks
//! accounts that keep pushing past that. So writes are spaced out, there is an hourly budget shared
//! by all mirrors, and issues are read a page at a time as they are copied. When the budget runs out
//! (or GitHub asks for a long pause) copying stops cleanly and carries on at the next check.
use crate::stats;
use crate::sync::{api_err, cancelled, emit, should_yield, with_retry, Counted, Ctx, Event, API};
use anyhow::{bail, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

/// At most 20 writes a minute: a quarter of GitHub's per-minute limit.
const WRITE_GAP: Duration = Duration::from_secs(3);
/// Writes allowed in any 60 minutes, for all mirrors together. GitHub's limit is 500, and release
/// uploads from the same account count against it too.
const HOURLY_WRITES: usize = 300;
/// Pauses GitHub asks for that are longer than this end the run instead of holding up every other mirror.
const MAX_INLINE_WAIT: u64 = 120;
/// A short breather between pages of reads.
const READ_GAP: Duration = Duration::from_millis(300);
const MAX_BODY: usize = 60_000;

/// Times of recent writes (for the hourly budget) and of the last one (for spacing).
static WRITES: Mutex<VecDeque<Instant>> = Mutex::new(VecDeque::new());

/// Copying stopped on purpose for now (budget used up, or GitHub asked for a long pause); not a failure.
#[derive(Debug)]
struct Paused(String);

impl std::fmt::Display for Paused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Paused {}

fn is_paused(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Paused>().is_some()
}

/// Copying stepped aside because the next scheduled check is due or a request is waiting. Like a pause, not a
/// failure: what was copied is saved, and the rest is queued again behind the other work.
#[derive(Debug)]
struct Yielded;

impl std::fmt::Display for Yielded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("other work is waiting")
    }
}

impl std::error::Error for Yielded {}

fn is_yielded(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Yielded>().is_some()
}

/// How a run of issue copying ended (when it did not fail).
pub(crate) enum Ended {
    Finished,
    /// Stopped on purpose until the next check: the hourly budget is used up or GitHub asked for a break.
    Paused,
    /// Stopped to let other work go first; it should be queued again.
    Yielded,
}

/// Stops the copying when the user pressed stop, and steps aside when something else is due.
fn check_stop() -> Result<()> {
    if cancelled() {
        bail!("stopped by user");
    }
    if should_yield() {
        return Err(Yielded.into());
    }
    Ok(())
}

#[derive(Deserialize)]
struct User {
    login: String,
}
#[derive(Deserialize)]
struct Label {
    name: String,
}
#[derive(Deserialize)]
struct PullInfo {
    merged_at: Option<String>,
}
#[derive(Deserialize)]
struct Item {
    number: i64,
    title: String,
    #[serde(default)]
    body: Option<String>,
    state: String,
    #[serde(default)]
    user: Option<User>,
    #[serde(default)]
    labels: Vec<Label>,
    html_url: String,
    created_at: String,
    updated_at: String,
    #[serde(default)]
    comments: i64,
    #[serde(default)]
    pull_request: Option<PullInfo>,
}
#[derive(Deserialize)]
struct Comment {
    id: i64,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    user: Option<User>,
    created_at: String,
    html_url: String,
}
#[derive(Deserialize)]
struct Created {
    number: i64,
}

// ---------- text helpers ----------

/// Stops "@name" in copied text from pinging real people from the mirror repo.
fn defuse_mentions(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev: Option<char> = None;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '@' && prev.map(|p| !p.is_alphanumeric()).unwrap_or(true) && chars.peek().map(|n| n.is_alphanumeric()).unwrap_or(false) {
            out.push('\u{200B}');
        }
        prev = Some(c);
    }
    out
}

fn clip(mut s: String, max: usize) -> String {
    if s.len() > max {
        let mut cut = max;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
        s.push_str("\n\n_(cut because it was too long for GitHub)_");
    }
    s
}

fn date(iso: &str) -> &str {
    iso.get(..10).unwrap_or(iso)
}

fn status_of(item: &Item) -> &'static str {
    match (&item.pull_request, item.state.as_str()) {
        (Some(p), "closed") if p.merged_at.is_some() => "merged",
        (_, "closed") => "closed",
        _ => "open",
    }
}

fn title_for(item: &Item) -> String {
    let t = if item.pull_request.is_some() { format!("[PR #{}] {}", item.number, item.title) } else { item.title.clone() };
    t.chars().take(250).collect()
}

fn body_for(item: &Item) -> String {
    let kind = if item.pull_request.is_some() { "Pull request" } else { "Issue" };
    let who = item.user.as_ref().map(|u| u.login.as_str()).unwrap_or("unknown");
    let head = format!(
        "> **{kind} #{}** copied from {}\n> Opened by `{who}` on {} | status at the source: **{}**\n\n",
        item.number,
        item.html_url,
        date(&item.created_at),
        status_of(item)
    );
    clip(head + &defuse_mentions(item.body.as_deref().unwrap_or("")), MAX_BODY)
}

fn comment_body(c: &Comment) -> String {
    let who = c.user.as_ref().map(|u| u.login.as_str()).unwrap_or("unknown");
    let head = format!("> `{who}` commented on {} ({})\n\n", date(&c.created_at), c.html_url);
    clip(head + &defuse_mentions(c.body.as_deref().unwrap_or("")), MAX_BODY)
}

// ---------- GitHub calls ----------

fn nap(secs: u64) -> Result<()> {
    for _ in 0..secs {
        check_stop()?;
        thread::sleep(Duration::from_secs(1));
    }
    Ok(())
}

/// Waits for a free write slot: at least WRITE_GAP after the previous write, and within the hourly budget.
fn take_write_slot() -> Result<()> {
    loop {
        check_stop()?;
        let wait = {
            let mut q = WRITES.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            while q.front().is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(3600)) {
                q.pop_front();
            }
            if q.len() >= HOURLY_WRITES {
                let free_in = q.front().map(|t| 3600u64.saturating_sub(now.duration_since(*t).as_secs())).unwrap_or(0) / 60 + 1;
                return Err(Paused(format!(
                    "Reached this hour's limit of {HOURLY_WRITES} new issues/comments (GitHub blocks accounts that write faster). More can be written in about {free_in} min."
                ))
                .into());
            }
            let since_last = q.back().map(|t| now.duration_since(*t)).unwrap_or(WRITE_GAP);
            if since_last >= WRITE_GAP {
                q.push_back(now);
                return Ok(());
            }
            WRITE_GAP - since_last
        };
        thread::sleep(wait.min(Duration::from_millis(500)));
    }
}

/// One write, spaced out and counted against the hourly budget. Short "slow down" answers are waited out;
/// long ones end this run (Paused) so the other mirrors aren't held up.
fn write(ctx: &Ctx, method: &str, url: &str, body: &Value) -> Result<Value> {
    for _ in 0..4 {
        take_write_slot()?;
        match ctx.req(method, url).timeout(Duration::from_secs(60)).send_json(body.clone()) {
            Ok(r) => {
                stats::add_up(body.to_string().len() as u64 + 400);
                return Ok(r.json_counted().unwrap_or(Value::Null));
            }
            Err(ureq::Error::Status(code, resp)) if code == 403 || code == 429 => {
                let retry_after = resp.header("retry-after").and_then(|v| v.parse::<u64>().ok());
                let reset_in = resp
                    .header("x-ratelimit-reset")
                    .and_then(|v| v.parse::<i64>().ok())
                    .map(|reset| (reset - chrono::Utc::now().timestamp()).max(0) as u64);
                let exhausted = resp.header("x-ratelimit-remaining") == Some("0");
                let text = resp.into_string().unwrap_or_default().to_lowercase();
                let limited = retry_after.is_some() || exhausted || text.contains("rate limit") || text.contains("abuse") || text.contains("secondary");
                if !limited {
                    bail!("GitHub said {code}: {}", text.trim());
                }
                // Secondary limits without Retry-After: GitHub asks for at least a minute
                let wait = retry_after.or(if exhausted { reset_in } else { None }).unwrap_or(60).max(5);
                if wait > MAX_INLINE_WAIT {
                    return Err(Paused(format!("GitHub asked for a pause of about {} min.", wait / 60 + 1)).into());
                }
                logln!("  GitHub asked us to slow down. Waiting {wait}s...");
                nap(wait)?;
            }
            Err(e) => return Err(api_err(e)),
        }
    }
    Err(Paused("GitHub kept asking us to slow down.".into()).into())
}

/// One page (up to 100) of issues and pull requests, oldest first.
fn list_page(ctx: &Ctx, since: Option<&str>, page: usize) -> Result<Vec<Item>> {
    let url = format!("{API}/repos/{}/issues", ctx.src);
    let mut batch: Vec<Item> = with_retry(|| {
        let mut r = ctx
            .req("GET", &url)
            .query("state", "all")
            .query("sort", "created")
            .query("direction", "asc")
            .query("per_page", "100")
            .query("page", &page.to_string());
        if let Some(s) = since {
            r = r.query("since", s);
        }
        Ok(r.timeout(Duration::from_secs(60)).call().map_err(api_err)?.json_counted()?)
    })?;
    batch.sort_by_key(|i| i.number);
    Ok(batch)
}

fn list_comments(ctx: &Ctx, number: i64, since: Option<&str>) -> Result<Vec<Comment>> {
    let url = format!("{API}/repos/{}/issues/{number}/comments", ctx.src);
    let mut all = Vec::new();
    for page in 1.. {
        if page > 1 {
            thread::sleep(READ_GAP);
        }
        let batch: Vec<Comment> = with_retry(|| {
            let mut r = ctx.req("GET", &url).query("per_page", "100").query("page", &page.to_string());
            if let Some(s) = since {
                r = r.query("since", s);
            }
            Ok(r.timeout(Duration::from_secs(60)).call().map_err(api_err)?.json_counted()?)
        })?;
        let n = batch.len();
        all.extend(batch);
        if n < 100 {
            break;
        }
    }
    Ok(all)
}

fn dst_has_issues(ctx: &Ctx) -> Result<bool> {
    let url = format!("{API}/repos/{}/issues", ctx.dst);
    let r: Vec<Value> = with_retry(|| {
        Ok(ctx.req("GET", &url).query("state", "all").query("per_page", "1").timeout(Duration::from_secs(60)).call().map_err(api_err)?.json_counted()?)
    })?;
    Ok(!r.is_empty())
}

fn create(ctx: &Ctx, title: &str, body: &str, labels: &[String]) -> Result<i64> {
    let url = format!("{API}/repos/{}/issues", ctx.dst);
    let v = match write(ctx, "POST", &url, &json!({ "title": title, "body": body, "labels": labels })) {
        Ok(v) => v,
        // Labels can be refused (for example on repos that restrict them): retry without
        Err(e) if !labels.is_empty() && !is_paused(&e) && !is_yielded(&e) && e.to_string() != "stopped by user" => {
            write(ctx, "POST", &url, &json!({ "title": title, "body": body }))?
        }
        Err(e) => return Err(e),
    };
    stats::ISSUES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Ok(serde_json::from_value::<Created>(v)?.number)
}

fn patch(ctx: &Ctx, number: i64, body: &Value) -> Result<()> {
    write(ctx, "PATCH", &format!("{API}/repos/{}/issues/{number}", ctx.dst), body).map(|_| ())
}

fn copy_comments(ctx: &Ctx, item: &Item, dst_number: i64, since: Option<&str>, seen: &mut std::collections::HashSet<i64>) -> Result<()> {
    if since.is_none() && item.comments == 0 {
        return Ok(());
    }
    for c in list_comments(ctx, item.number, since)? {
        if seen.contains(&c.id) {
            continue;
        }
        write(ctx, "POST", &format!("{API}/repos/{}/issues/{dst_number}/comments", ctx.dst), &json!({ "body": comment_body(&c) }))?;
        ctx.store.add_comment(&ctx.dst, c.id)?;
        seen.insert(c.id);
    }
    Ok(())
}

// ---------- the sync ----------

pub(crate) fn sync_issues(ctx: &Ctx) -> Result<Ended> {
    if ctx.src_host.is_some() {
        // Forgejo servers and Radicle seed nodes: their issues and patches are not copied
        logln!("\nIssues and pull requests: only GitHub sources are supported, skipping.");
        return Ok(Ended::Finished);
    }
    logln!("\nChecking issues and pull requests...");
    let mut done = 0usize;
    let result = copy_items(ctx, &mut done);
    emit(Event::ProgressClear);
    match result {
        Ok(()) => {
            logln!("  issues and pull requests are up to date ({done} copied or updated this time)");
            Ok(Ended::Finished)
        }
        // Not a failure: what was copied is saved, and the next check carries on from there
        Err(e) if is_paused(&e) => {
            logln!("  {e}\n  Paused after {done} issues/pull requests; the rest continues on the next check.");
            Ok(Ended::Paused)
        }
        // Not a failure either: something else is due, so this goes to the back of the queue
        Err(e) if is_yielded(&e) => {
            logln!("  Stepped aside after {done} issues/pull requests so the other work can go first; the rest continues afterwards.");
            Ok(Ended::Yielded)
        }
        Err(e) => Err(e),
    }
}

/// GitHub's number for a repo, which stays the same when the repo is renamed or moved. None when it is gone.
fn repo_id(ctx: &Ctx, repo: &str) -> Result<Option<u64>> {
    #[derive(Deserialize)]
    struct Repo {
        id: u64,
    }
    // The old name of a renamed repo answers with a redirect, which needs the token too when the repo is private
    let agent = ureq::AgentBuilder::new().user_agent("git-mirror").redirect_auth_headers(ureq::RedirectAuthHeaders::SameHost).build();
    with_retry(|| {
        let r = agent
            .get(&format!("{API}/repos/{repo}"))
            .set("Authorization", &format!("Bearer {}", ctx.token))
            .set("Accept", "application/vnd.github+json")
            .timeout(Duration::from_secs(60))
            .call();
        match r {
            Ok(r) => Ok(Some(r.json_counted::<Repo>()?.id)),
            Err(ureq::Error::Status(404, _)) => Ok(None),
            Err(e) => Err(api_err(e)),
        }
    })
}

/// After the source was changed: finds out whether it is still the same project, and if not, forgets the issues
/// that were copied from the old one.
fn check_issue_source(ctx: &Ctx) -> Result<()> {
    let Some(old) = ctx.store.issues_from(&ctx.dst) else { return Ok(()) };
    let same = old.eq_ignore_ascii_case(&ctx.src) || {
        let was = repo_id(ctx, &old)?;
        was.is_some() && was == repo_id(ctx, &ctx.src)?
    };
    if !same {
        logln!("  the source is another project than {old}, so its issues are copied as new ones");
    }
    ctx.store.settle_issues_from(&ctx.dst, same)
}

fn copy_items(ctx: &Ctx, done: &mut usize) -> Result<()> {
    check_issue_source(ctx)?;
    let started = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    // Only set once everything up to `started` was copied, so a paused run is picked up again in full
    let since = ctx.store.issue_since(&ctx.dst);
    let mut map = ctx.store.issue_map(&ctx.dst)?;
    let mut seen = ctx.store.comment_ids(&ctx.dst)?;

    // Numbers line up with the source only while the destination started out empty
    let mut identity = if map.is_empty() { !dst_has_issues(ctx)? } else { map.iter().all(|(s, (d, _))| s == d) };
    let mut last_src = map.keys().max().copied().unwrap_or(0);

    for page in 1.. {
        check_stop()?;
        if page > 1 {
            thread::sleep(READ_GAP);
        }
        emit(Event::Progress { label: format!("Issues and pull requests: reading page {page}"), frac: None });
        let items = list_page(ctx, since.as_deref(), page)?;
        let full_page = items.len() == 100;

        for item in &items {
            check_stop()?;
            if map.get(&item.number).is_some_and(|(_, updated)| *updated == item.updated_at) {
                continue; // already copied and unchanged: costs nothing
            }
            emit(Event::Status { dst: ctx.dst.clone(), text: format!("Issues and pull requests: #{}", item.number) });
            emit(Event::Progress { label: format!("Issues and pull requests: #{} ({} this time)", item.number, *done + 1), frac: None });
            copy_item(ctx, item, &mut map, &mut seen, &mut identity, &mut last_src)?;
            *done += 1;
        }
        if !full_page {
            break;
        }
    }

    ctx.store.set_issue_since(&ctx.dst, &started)?;
    Ok(())
}

fn copy_item(
    ctx: &Ctx,
    item: &Item,
    map: &mut std::collections::HashMap<i64, (i64, String)>,
    seen: &mut std::collections::HashSet<i64>,
    identity: &mut bool,
    last_src: &mut i64,
) -> Result<()> {
    let labels: Vec<String> = item.labels.iter().map(|l| l.name.clone()).collect();

    if let Some((dst_n, old_updated)) = map.get(&item.number).cloned() {
        logln!("  updating #{} -> #{dst_n}", item.number);
        patch(ctx, dst_n, &json!({
            "title": title_for(item),
            "body": body_for(item),
            "state": if item.state == "closed" { "closed" } else { "open" },
            "labels": labels,
        }))?;
        // "" (copying was interrupted) or "placeholder" is not a date: look at every comment, skipping copied ones
        let since = old_updated.starts_with(|c: char| c.is_ascii_digit()).then_some(old_updated.as_str());
        copy_comments(ctx, item, dst_n, since, seen)?;
        ctx.store.set_issue_map(&ctx.dst, item.number, dst_n, &item.updated_at)?;
        map.insert(item.number, (dst_n, item.updated_at.clone()));
        return Ok(());
    }

    // New item. Fill holes (deleted items) so the numbers stay the same as at the source.
    if *identity && item.number > *last_src + 1 {
        for n in (*last_src + 1)..item.number {
            check_stop()?;
            let made = create(ctx, &format!("(placeholder for missing item #{n})"), "Keeps the numbering the same as the source.", &[])?;
            ctx.store.set_issue_map(&ctx.dst, n, made, "placeholder")?;
            map.insert(n, (made, "placeholder".into()));
            *last_src = (*last_src).max(n);
            patch(ctx, made, &json!({ "state": "closed" }))?;
            if made != n {
                *identity = false;
                break;
            }
        }
    }
    logln!("  copying #{}: {}", item.number, item.title.chars().take(70).collect::<String>());
    let made = create(ctx, &title_for(item), &body_for(item), &labels)?;
    if made != item.number && *identity {
        logln!("  note: numbers in the destination no longer match the source (#{} became #{made}).", item.number);
        *identity = false;
    }
    // Recorded straight away (as not finished) so a pause can't create the same issue twice
    ctx.store.set_issue_map(&ctx.dst, item.number, made, "")?;
    map.insert(item.number, (made, String::new()));
    *last_src = (*last_src).max(item.number);
    copy_comments(ctx, item, made, None, seen)?;
    if item.state == "closed" {
        patch(ctx, made, &json!({ "state": "closed" }))?;
    }
    ctx.store.set_issue_map(&ctx.dst, item.number, made, &item.updated_at)?;
    map.insert(item.number, (made, item.updated_at.clone()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentions_are_defused_but_emails_and_text_stay() {
        assert_eq!(defuse_mentions("hi @bob!"), "hi @\u{200B}bob!");
        assert_eq!(defuse_mentions("mail a@b.com"), "mail a@b.com");
        assert_eq!(defuse_mentions("@a @b"), "@\u{200B}a @\u{200B}b");
        assert_eq!(defuse_mentions("plain"), "plain");
    }

    #[test]
    fn long_text_is_cut_on_a_char_boundary() {
        let s = "é".repeat(40_000);
        let out = clip(s, MAX_BODY);
        assert!(out.len() < 61_000);
        assert!(out.ends_with("GitHub)_"));
    }

    #[test]
    fn pr_and_issue_titles() {
        let item: Item = serde_json::from_str(
            r#"{"number":7,"title":"Fix it","state":"closed","html_url":"u","created_at":"2026-01-02T00:00:00Z","updated_at":"x","pull_request":{"merged_at":"2026-01-03T00:00:00Z"}}"#,
        )
        .unwrap();
        assert_eq!(title_for(&item), "[PR #7] Fix it");
        assert_eq!(status_of(&item), "merged");
        assert!(body_for(&item).contains("**merged**"));
    }
}
