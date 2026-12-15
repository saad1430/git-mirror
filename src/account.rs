//! Connecting a GitHub account: "Sign in with GitHub" (OAuth device flow) and checking a token.
//!
//! The device flow needs no secret and no web server: the app shows a short code, the user enters it on
//! github.com, and the app picks up the token. A personal access token pasted by hand works as well.
use crate::sync::{self, Counted};
use anyhow::{bail, Result};
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Client ID of the "Git-Mirror" OAuth App on GitHub (public, not a secret). The app needs
/// "Enable Device Flow" ticked in its settings. A build can override it with GIT_MIRROR_GITHUB_CLIENT_ID.
const CLIENT_ID: &str = match option_env!("GIT_MIRROR_GITHUB_CLIENT_ID") {
    Some(id) => id,
    None => "",
};

/// What the mirrors need: push code and releases, and update workflow files that come with the code.
const SCOPES: &str = "repo workflow";

/// Page for creating a personal access token by hand (the fallback).
pub const TOKEN_PAGE: &str =
    "https://github.com/settings/tokens/new?scopes=repo,workflow&description=git-mirror&default_expires_at=30";

/// Whether "Sign in with GitHub" can be offered in this build.
pub fn sign_in_available() -> bool {
    !CLIENT_ID.trim().is_empty()
}

/// What the user needs to finish signing in on github.com.
#[derive(Deserialize, Clone, Debug)]
pub struct DeviceCode {
    device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    expires_in: u64,
    #[serde(default = "five")]
    interval: u64,
}

fn five() -> u64 {
    5
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().user_agent("git-mirror").timeout(Duration::from_secs(30)).build()
}

/// Asks GitHub for a sign-in code.
pub fn start_sign_in() -> Result<DeviceCode> {
    if !sign_in_available() {
        bail!("Sign in with GitHub is not set up in this build. Use a personal access token instead.");
    }
    let resp = agent()
        .post("https://github.com/login/device/code")
        .set("Accept", "application/json")
        .send_form(&[("client_id", CLIENT_ID), ("scope", SCOPES)])
        .map_err(sync::api_err)?;
    let v: serde_json::Value = resp.json_counted()?;
    if let Some(err) = v["error"].as_str() {
        bail!("{}", explain(err, v["error_description"].as_str()));
    }
    Ok(serde_json::from_value(v)?)
}

/// Waits until the user approved the code on github.com and returns the new token.
/// Stops early, with an error, when `cancel` is set.
pub fn finish_sign_in(code: &DeviceCode, cancel: &AtomicBool) -> Result<String> {
    let deadline = Instant::now() + Duration::from_secs(code.expires_in.max(60));
    let mut every = Duration::from_secs(code.interval.max(1));
    let client = agent();
    loop {
        let until = Instant::now() + every;
        while Instant::now() < until {
            if cancel.load(Ordering::SeqCst) {
                bail!("Sign-in cancelled.");
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        if Instant::now() >= deadline {
            bail!("The code expired before it was entered. Start again.");
        }
        let resp = client
            .post("https://github.com/login/oauth/access_token")
            .set("Accept", "application/json")
            .send_form(&[
                ("client_id", CLIENT_ID),
                ("device_code", &code.device_code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ]);
        let v: serde_json::Value = match resp {
            Ok(r) => r.json_counted()?,
            Err(ureq::Error::Transport(_)) => continue, // a dropped connection while waiting is not fatal
            Err(e) => return Err(sync::api_err(e)),
        };
        if let Some(token) = v["access_token"].as_str().filter(|t| !t.is_empty()) {
            return Ok(token.to_string());
        }
        match v["error"].as_str() {
            Some("authorization_pending") => {}
            Some("slow_down") => {
                every = Duration::from_secs(v["interval"].as_u64().unwrap_or(every.as_secs() + 5));
            }
            Some(err) => bail!("{}", explain(err, v["error_description"].as_str())),
            None => bail!("GitHub sent an unexpected answer."),
        }
    }
}

fn explain(err: &str, description: Option<&str>) -> String {
    match err {
        "expired_token" => "The code expired before it was entered. Start again.".into(),
        "access_denied" => "Sign-in was declined on GitHub.".into(),
        "device_flow_disabled" => {
            "Device sign-in is turned off for this app on GitHub. Use a personal access token instead.".into()
        }
        "incorrect_client_credentials" => {
            "GitHub does not recognise this build's sign-in ID. Use a personal access token instead.".into()
        }
        _ => description.map(str::to_string).unwrap_or_else(|| format!("GitHub said: {err}")),
    }
}

/// Checks a token with GitHub. Ok((login, message)) when it can do what mirrors need.
pub fn verify_token(token: &str) -> std::result::Result<(String, String), String> {
    let info = sync::check_token(token).map_err(|e| format!("GitHub did not accept this token: {e:#}"))?;
    match info.scopes {
        None => Ok((
            info.login.clone(),
            format!(
                "Signed in as {}. (Fine-grained token: make sure it can read and write Contents and Workflows on your mirror repos.)",
                info.login
            ),
        )),
        Some(s) => {
            let missing: Vec<&str> = ["repo", "workflow"].into_iter().filter(|w| !s.iter().any(|x| x == w)).collect();
            if missing.is_empty() {
                Ok((info.login.clone(), format!("Signed in as {}.", info.login)))
            } else {
                Err(format!(
                    "Signed in as {}, but the token is missing these permissions: {}. Sign in again or create a new token.",
                    info.login,
                    missing.join(", ")
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_code_answer_parses_with_default_interval() {
        let c: DeviceCode = serde_json::from_str(
            r#"{"device_code":"d","user_code":"ABCD-1234","verification_uri":"https://github.com/login/device","expires_in":899}"#,
        )
        .unwrap();
        assert_eq!((c.user_code.as_str(), c.interval), ("ABCD-1234", 5));
    }

    #[test]
    fn cancelling_stops_waiting() {
        let c = DeviceCode {
            device_code: "d".into(),
            user_code: "u".into(),
            verification_uri: "v".into(),
            expires_in: 900,
            interval: 5,
        };
        let cancel = AtomicBool::new(true);
        assert!(finish_sign_in(&c, &cancel).unwrap_err().to_string().contains("cancelled"));
    }
}
