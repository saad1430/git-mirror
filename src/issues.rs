//! Copies issues and pull requests (GitHub sources only) into issues of the destination repo.
//!
//! Pull requests can't be recreated as real pull requests without their branches, so they
//! become issues titled "[PR #n] ...". Authors can't be impersonated, so each item and comment
//! starts with a short "originally by" line. Everything is written slowly, because GitHub
//! throttles bursts of new content.
use crate::stats;
use crate::sync::{api_err, cancelled, emit, with_retry, Counted, Ctx, Event, API};
use anyhow::{bail, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::thread;
use std::time::Duration;

const THROTTLE: Duration = Duration::from_millis(1100);
const MAX_BODY: usize = 60_000;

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
        if cancelled() {
            bail!("stopped by user");
        }
        thread::sleep(Duration::from_secs(1));
    }
    Ok(())
}

/// A write call that waits and retries when GitHub says "slow down", and pauses after every success.
fn write(ctx: &Ctx, method: &str, url: &str, body: &Value) -> Result<Value> {
    for _ in 0..8 {
        if cancelled() {
            bail!("stopped by user");
        }
        match ctx.req(method, url).timeout(Duration::from_secs(60)).send_json(body.clone()) {
            Ok(r) => {
                stats::add_up(body.to_string().len() as u64 + 400);
                let v = r.json_counted().unwrap_or(Value::Null);
                thread::sleep(THROTTLE);
                return Ok(v);
            }
            Err(ureq::Error::Status(code, resp)) if code == 403 || code == 429 => {
                let retry_after = resp.header("retry-after").and_then(|v| v.parse::<u64>().ok());
                let exhausted = resp.header("x-ratelimit-remaining") == Some("0");
                let text = resp.into_string().unwrap_or_default().to_lowercase();
                if retry_after.is_some() || exhausted || text.contains("rate limit") || text.contains("abuse") || text.contains("secondary") {
                    let wait = retry_after.unwrap_or(60).clamp(5, 3600);
                    logln!("  GitHub asked us to slow down. Waiting {wait}s...");
                    nap(wait)?;
                } else {
                    bail!("GitHub said {code}: {}", text.trim());
                }
            }
            Err(e) => return Err(api_err(e)),
        }
    }
    bail!("GitHub kept asking us to wait. Try again later.")
}

fn list_items(ctx: &Ctx, since: Option<&str>) -> Result<Vec<Item>> {
    let url = format!("{API}/repos/{}/issues", ctx.src);
    let mut all = Vec::new();
    for page in 1.. {
        if cancelled() {
            bail!("stopped by user");
        }
        emit(Event::Progress { label: format!("Reading issues from the source (page {page})"), frac: None });
        let batch: Vec<Item> = with_retry(|| {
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
        let n = batch.len();
        all.extend(batch);
        if n < 100 {
            break;
        }
    }
    all.sort_by_key(|i| i.number);
    Ok(all)
}

fn list_comments(ctx: &Ctx, number: i64, since: Option<&str>) -> Result<Vec<Comment>> {
    let url = format!("{API}/repos/{}/issues/{number}/comments", ctx.src);
    let mut all = Vec::new();
    for page in 1.. {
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
        Err(_) if !labels.is_empty() => write(ctx, "POST", &url, &json!({ "title": title, "body": body }))?,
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

pub(crate) fn sync_issues(ctx: &Ctx) -> Result<()> {
    if ctx.src_host.is_some() {
        logln!("\nIssues and pull requests: only GitHub sources are supported, skipping.");
        return Ok(());
    }
    logln!("\nChecking issues and pull requests...");
    let started = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let since = ctx.store.issue_since(&ctx.dst);
    let mut map = ctx.store.issue_map(&ctx.dst)?;
    let mut seen = ctx.store.comment_ids(&ctx.dst)?;
    let items = list_items(ctx, since.as_deref())?;
    logln!("  {} issues/pull requests to look at", items.len());

    // Numbers line up with the source only while the destination started out empty
    let mut identity = if map.is_empty() { !dst_has_issues(ctx)? } else { map.iter().all(|(s, (d, _))| s == d) };
    let mut last_src = map.keys().max().copied().unwrap_or(0);
    let total = items.len().max(1);

    for (i, item) in items.iter().enumerate() {
        if cancelled() {
            bail!("stopped by user");
        }
        emit(Event::Status { dst: ctx.dst.clone(), text: format!("Issues and pull requests {}/{}", i + 1, items.len()) });
        emit(Event::Progress { label: format!("Issues and pull requests: #{} ({}/{})", item.number, i + 1, items.len()), frac: Some((i + 1) as f32 / total as f32) });
        let labels: Vec<String> = item.labels.iter().map(|l| l.name.clone()).collect();

        if let Some((dst_n, old_updated)) = map.get(&item.number).cloned() {
            if old_updated == item.updated_at {
                continue;
            }
            logln!("  updating #{} -> #{dst_n}", item.number);
            patch(ctx, dst_n, &json!({
                "title": title_for(item),
                "body": body_for(item),
                "state": if item.state == "closed" { "closed" } else { "open" },
                "labels": labels,
            }))?;
            copy_comments(ctx, item, dst_n, Some(&old_updated), &mut seen)?;
            ctx.store.set_issue_map(&ctx.dst, item.number, dst_n, &item.updated_at)?;
            map.insert(item.number, (dst_n, item.updated_at.clone()));
            continue;
        }

        // New item. Fill holes (deleted items) so the numbers stay the same as at the source.
        if identity && item.number > last_src + 1 {
            for n in (last_src + 1)..item.number {
                if cancelled() {
                    bail!("stopped by user");
                }
                let made = create(ctx, &format!("(placeholder for missing item #{n})"), "Keeps the numbering the same as the source.", &[])?;
                patch(ctx, made, &json!({ "state": "closed" }))?;
                ctx.store.set_issue_map(&ctx.dst, n, made, "placeholder")?;
                map.insert(n, (made, "placeholder".into()));
                if made != n {
                    identity = false;
                    break;
                }
            }
        }
        logln!("  copying #{}: {}", item.number, item.title.chars().take(70).collect::<String>());
        let made = create(ctx, &title_for(item), &body_for(item), &labels)?;
        if made != item.number && identity {
            logln!("  note: numbers in the destination no longer match the source (#{} became #{made}).", item.number);
            identity = false;
        }
        copy_comments(ctx, item, made, None, &mut seen)?;
        if item.state == "closed" {
            patch(ctx, made, &json!({ "state": "closed" }))?;
        }
        ctx.store.set_issue_map(&ctx.dst, item.number, made, &item.updated_at)?;
        map.insert(item.number, (made, item.updated_at.clone()));
        last_src = last_src.max(item.number);
    }

    ctx.store.set_issue_since(&ctx.dst, &started)?;
    emit(Event::ProgressClear);
    logln!("  issues and pull requests are up to date");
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
