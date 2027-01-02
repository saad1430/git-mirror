//! Turns technical failures (HTTP codes, libgit2 classes, OS errors) into sentences a person can act on.
//! The original text is always kept in the log, right under the plain-language line.
use anyhow::Error;

/// Plain-language version of `e`, or `None` when the error text is already readable as it is.
pub fn explain(e: &Error) -> Option<String> {
    explain_text(&format!("{e:#}"))
}

/// The text to show in the status line and the log: the explanation when there is one, otherwise the original.
pub fn friendly(e: &Error) -> String {
    explain(e).unwrap_or_else(|| format!("{e:#}"))
}

fn has_code(text: &str, code: u16) -> bool {
    text.contains(&format!("status code: {code}"))
        || text.contains(&format!("said {code}"))
        || text.contains(&format!("status {code}"))
        || text.contains(&format!("http {code}"))
}

fn explain_text(raw: &str) -> Option<String> {
    let t = raw.to_lowercase();
    // These messages are already written for people
    if crate::bigfiles::is_too_big(raw) || t.contains("different history") || t.contains("github refused") {
        return None;
    }
    let fetching = t.contains("fetching from") || t.contains("opening the local copy of the source");
    let pushing = t.contains("pushing to");

    // ---- the server answered with an error ----
    if has_code(&t, 401) || t.contains("bad credentials") || t.contains("did not accept the token") {
        return Some(if fetching {
            "The source repo asked for a login that was not accepted (error 401). If it is private, sign in with a token that can read it; if it is public, try again later.".into()
        } else {
            "GitHub did not accept your token (error 401). It may have expired or been revoked. Create a new token in Settings and sign in again.".into()
        });
    }
    if has_code(&t, 403) {
        if t.contains("rate limit") || t.contains("abuse") || t.contains("secondary") {
            return Some("GitHub is limiting requests right now (error 403). Nothing is wrong with your setup. It will retry on the next check.".into());
        }
        if t.contains("oauth app access restrictions") {
            return Some("The organization only lets approved apps use its repositories (error 403). An owner of the organization can approve Git-Mirror under the organization's Settings > Third-party access, or you can sign in with a personal access token instead.".into());
        }
        return Some(if fetching {
            "The source repo refused access (error 403). It may have been made private, removed or blocked by the host, or the host is limiting requests. Open the repo link in a browser to see; if it is private, sign in with a token that can read it.".into()
        } else if pushing || t.contains("resource not accessible") {
            "GitHub refused to let your token write to the destination repo (error 403). Check that the token has the \"repo\" permission (and \"workflow\" if the source has workflow files), and that you can push to the destination. If the destination belongs to an organization, an owner of it may need to approve Git-Mirror under the organization's Settings > Third-party access, or you can sign in with a personal access token instead.".into()
        } else {
            "GitHub refused the request (error 403). Check that your token is valid and has the \"repo\" permission.".into()
        });
    }
    if has_code(&t, 404) || (t.contains("not found") && (fetching || pushing)) {
        return Some(if fetching {
            "The source repo was not found (error 404). Check the name or link for typos, and whether the repo was renamed or deleted.".into()
        } else {
            "The destination repo was not found (error 404). Create it on GitHub first (empty), and check that your token can see it.".into()
        });
    }
    if has_code(&t, 429) || t.contains("rate limit") {
        return Some("The server is limiting requests (error 429). It will retry on the next check; a longer check interval avoids this.".into());
    }
    for code in [500u16, 502, 503, 504] {
        if has_code(&t, code) {
            return Some(format!("The server is having problems right now (error {code}). Nothing to fix on your side. It will retry on the next check."));
        }
    }
    if has_code(&t, 422) {
        return Some("GitHub could not accept what was sent (error 422). The repo or release may already exist with different details, or a file is not allowed.".into());
    }

    // ---- network ----
    if t.contains("class=ssl") || t.contains("certificate") || t.contains("ssl") && t.contains("verify") {
        return Some("The secure connection could not be verified. Check that the date and time on this device are right, and that no proxy or antivirus is intercepting HTTPS.".into());
    }
    if t.contains("timed out") || t.contains("timeout") {
        return Some("The server took too long to answer. Check your connection; it will retry on the next check.".into());
    }
    if t.contains("failed to resolve") || t.contains("could not resolve") || t.contains("dns") || t.contains("class=net") || t.contains("connection refused") || t.contains("connection reset") || t.contains("network is unreachable") {
        return Some("Could not reach the server. Check your internet connection (and VPN or firewall); it will retry on the next check.".into());
    }
    if t.contains("class=http") {
        return Some("The server returned an unexpected web error. It will retry on the next check; the technical details are in the log.".into());
    }

    // ---- this computer ----
    if t.contains("no space left") || t.contains("disk full") || t.contains("os error 28") || t.contains("os error 112") {
        return Some("The disk is full, so files could not be saved. Free up some space or move the data folder to a bigger drive.".into());
    }
    if t.contains("permission denied") || t.contains("access is denied") || t.contains("os error 13") || t.contains("os error 5") || t.contains("read-only file system") {
        return Some("Git-Mirror is not allowed to write to its data folder. Pick a folder you own in Settings, or check the folder's permissions.".into());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explains_the_403_from_the_log() {
        let raw = "fetching from https://github.com/larpcity/larp.git: request failed with status code: 403; class=Http (34)";
        let text = explain_text(raw).unwrap();
        assert!(text.contains("source repo refused access"), "{text}");
        assert!(!text.contains("class=Http"));
    }

    #[test]
    fn push_403_blames_the_token() {
        let text = explain_text("pushing to https://github.com/a/b.git: request failed with status code: 403").unwrap();
        assert!(text.contains("token"), "{text}");
    }

    #[test]
    fn readable_messages_are_kept() {
        assert!(explain_text("the destination repo already has different history on \"main\"").is_none());
    }

    #[test]
    fn unknown_errors_pass_through() {
        assert!(explain_text("something nobody has seen before").is_none());
    }
}
