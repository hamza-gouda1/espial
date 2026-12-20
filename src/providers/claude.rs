// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! Claude subscription quota (`/api/oauth/usage`, the data behind Claude Code's `/usage`).
//!
//! Each account is signed in with the official `claude auth login` into its own
//! `CLAUDE_CONFIG_DIR`. That login belongs to espial alone, so espial renews it with the
//! same refresh request Claude Code uses, under a file lock so two polls never race.

use crate::config::Config;
use crate::state::{ErrKind, FetchError, Perk, PerkKind, Snapshot, Window};
use crate::util;
use serde_json::{json, Value};
use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
/// Public OAuth client ID used by the official Claude Code CLI.
const CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const DEFAULT_SCOPES: &str =
    "user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload";

pub fn bin(cfg: &Config) -> PathBuf {
    if let Some(b) = &cfg.claude_bin {
        return util::expand(b);
    }
    util::which("claude").unwrap_or_else(|| PathBuf::from("/usr/bin/claude"))
}

pub fn login_command(bin: &Path, home: &Path) -> Command {
    let mut cmd = Command::new(bin);
    cmd.args(["auth", "login", "--claudeai"])
        .env("CLAUDE_CONFIG_DIR", home);
    // Make sure the sign-in isn't short-circuited by a token from the surrounding session.
    for v in [
        "CLAUDE_CODE_OAUTH_TOKEN",
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
    ] {
        cmd.env_remove(v);
    }
    cmd
}

pub fn has_login(home: &Path) -> bool {
    read_creds(home).ok().and_then(|c| token(&c)).is_some()
}

pub fn fetch(home: &Path, may_refresh: bool) -> Result<Snapshot, FetchError> {
    let creds = read_creds(home)?;
    let mut tok = token(&creds).ok_or_else(|| FetchError::auth("not signed in"))?;
    let agent = util::http();
    let expiring = creds
        .pointer("/claudeAiOauth/expiresAt")
        .and_then(Value::as_i64)
        .is_some_and(|ms| ms / 1000 < util::now() + 120);
    if expiring {
        if !may_refresh {
            return Err(FetchError::auth("login expired"));
        }
        tok = refresh(&agent, home, &tok)?;
    }
    let usage = match get_usage(&agent, &tok) {
        Err(e) if e.kind == ErrKind::Auth && may_refresh => {
            let fresh = refresh(&agent, home, &tok)?;
            get_usage(&agent, &fresh)?
        }
        other => other?,
    };
    let creds = read_creds(home).unwrap_or(creds);
    Ok(parse(&usage, home, &creds))
}

fn read_creds(home: &Path) -> Result<Value, FetchError> {
    let p = home.join(".credentials.json");
    let b = std::fs::read(&p).map_err(|_| FetchError::auth("not signed in"))?;
    serde_json::from_slice(&b).map_err(|e| FetchError::other(format!("{}: {e}", util::tilde(&p))))
}

fn token(c: &Value) -> Option<String> {
    c.pointer("/claudeAiOauth/accessToken")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

fn body_snippet(mut resp: ureq::http::Response<ureq::Body>) -> String {
    resp.body_mut()
        .read_to_string()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(160)
        .collect()
}

fn get_usage(agent: &ureq::Agent, tok: &str) -> Result<Value, FetchError> {
    let mut resp = agent
        .get(USAGE_URL)
        .header("Authorization", &format!("Bearer {tok}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("Accept", "application/json")
        .header("User-Agent", util::USER_AGENT)
        .call()
        .map_err(|e| FetchError::other(format!("network: {e}")))?;
    match resp.status().as_u16() {
        200 => util::read_json_bounded(&mut resp, 4 * 1024 * 1024)
            .map_err(|e| FetchError::other(format!("unexpected usage reply: {e}"))),
        401 => Err(FetchError::auth("login expired")),
        403 => Err(FetchError::auth(format!(
            "access denied: {}",
            body_snippet(resp)
        ))),
        429 => Err(FetchError::rate(
            "Anthropic is rate-limiting quota checks, retrying in 15m",
        )),
        code => Err(FetchError::other(format!(
            "HTTP {code}: {}",
            body_snippet(resp)
        ))),
    }
}

/// Renew this account's login. Returns the access token to use.
fn refresh(agent: &ureq::Agent, home: &Path, used: &str) -> Result<String, FetchError> {
    let lock = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .open(home.join(".espial-refresh.lock"))?;
    lock.lock()?;

    let mut creds = read_creds(home)?;
    if let Some(t) = token(&creds) {
        if t != used {
            return Ok(t); // another poll renewed it while we waited for the lock
        }
    }
    let rt = creds
        .pointer("/claudeAiOauth/refreshToken")
        .and_then(Value::as_str)
        .ok_or_else(|| FetchError::auth("login expired"))?
        .to_string();
    let scope = creds
        .pointer("/claudeAiOauth/scopes")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_SCOPES.to_string());

    let body = serde_json::to_vec(&json!({
        "grant_type": "refresh_token",
        "refresh_token": rt,
        "client_id": CLIENT_ID,
        "scope": scope,
    }))
    .map_err(|e| FetchError::other(e.to_string()))?;
    let mut resp = agent
        .post(TOKEN_URL)
        .header("User-Agent", util::USER_AGENT)
        .content_type("application/json")
        .send(&body)
        .map_err(|e| FetchError::other(format!("token renewal: {e}")))?;
    let v: Value = match resp.status().as_u16() {
        200 => util::read_json_bounded(&mut resp, 4 * 1024 * 1024)
            .map_err(|e| FetchError::other(format!("unexpected token reply: {e}")))?,
        400 | 401 | 403 => {
            return Err(FetchError::auth(format!(
                "login expired ({})",
                body_snippet(resp)
            )))
        }
        429 => {
            return Err(FetchError::rate(
                "token renewal rate-limited, retrying in 15m",
            ))
        }
        code => return Err(FetchError::other(format!("token renewal HTTP {code}"))),
    };

    let at = v
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| FetchError::other("token reply had no access_token"))?
        .to_string();
    let o = creds
        .get_mut("claudeAiOauth")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| FetchError::other("credentials file has no claudeAiOauth"))?;
    o.insert("accessToken".into(), json!(at));
    if let Some(nrt) = v.get("refresh_token").and_then(Value::as_str) {
        o.insert("refreshToken".into(), json!(nrt));
    }
    let secs = v
        .get("expires_in")
        .and_then(Value::as_i64)
        .filter(|&s| s > 0)
        .unwrap_or(3600);
    o.insert(
        "expiresAt".into(),
        json!(util::now().saturating_add(secs).saturating_mul(1000)),
    );
    if let Some(s) = v.get("scope").and_then(Value::as_str) {
        o.insert(
            "scopes".into(),
            json!(s.split_whitespace().collect::<Vec<_>>()),
        );
    }
    let data = serde_json::to_vec_pretty(&creds).map_err(|e| FetchError::other(e.to_string()))?;
    util::write_private(&home.join(".credentials.json"), &data)?;
    Ok(at)
}

fn limit_name(kind: &str) -> String {
    match kind {
        "session" | "five_hour" => "5h".into(),
        "weekly_all" | "weekly" | "seven_day" => "week".into(),
        k => k.replacen("weekly_", "week ", 1).replace('_', " "),
    }
}

/// Pay-as-you-go "extra usage" credits, when turned on.
fn extra_usage(x: &Value) -> Option<Perk> {
    if x["is_enabled"].as_bool() != Some(true) {
        return None;
    }
    let places = x["decimal_places"].as_i64().unwrap_or(2).clamp(0, 6) as i32;
    let scale = 10f64.powi(places);
    let cur = x["currency"].as_str().unwrap_or("USD");
    let used = util::num(&x["used_credits"]).map(|u| u / scale);
    let limit = util::num(&x["monthly_limit"]).map(|l| l / scale);
    let note = match (used, limit) {
        (Some(u), Some(l)) => Some(format!("{u:.2} of {l:.2} {cur} used this month")),
        (Some(u), None) => Some(format!("{u:.2} {cur} used this month")),
        _ => None,
    };
    Some(Perk {
        kind: PerkKind::Credits,
        label: "Extra usage on".into(),
        count: None,
        expires_at: None,
        usable: Some(true),
        note,
    })
}

fn parse(v: &Value, home: &Path, creds: &Value) -> Snapshot {
    let mut snap = Snapshot::default();
    let resets = |w: &Value| {
        w.get("resets_at")
            .and_then(Value::as_str)
            .and_then(util::parse_iso8601)
    };

    match v
        .get("limits")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        Some(limits) => {
            for l in limits {
                let Some(pct) = util::num(&l["percent"]) else {
                    continue;
                };
                let kind = l.get("kind").and_then(Value::as_str).unwrap_or("limit");
                snap.windows.push(Window {
                    name: limit_name(kind),
                    used_pct: pct.clamp(0.0, 100.0),
                    resets_at: resets(l),
                    ..Default::default()
                });
            }
        }
        None => {
            for (key, name) in [
                ("five_hour", "5h"),
                ("seven_day", "week"),
                ("seven_day_opus", "week opus"),
                ("seven_day_sonnet", "week sonnet"),
            ] {
                let Some(w) = v.get(key).filter(|w| w.is_object()) else {
                    continue;
                };
                let Some(pct) = util::num(&w["utilization"]) else {
                    continue;
                };
                snap.windows.push(Window {
                    name: name.into(),
                    used_pct: pct.clamp(0.0, 100.0),
                    resets_at: resets(w),
                    ..Default::default()
                });
            }
        }
    }
    if snap
        .windows
        .iter()
        .any(|w| w.is_main() && w.used_pct >= 100.0)
    {
        snap.blocked = Some("limit reached".into());
    }
    snap.perks.extend(extra_usage(&v["extra_usage"]));

    // Who this is, from the profile `claude auth login` saved next to the login.
    if let Some(c) = std::fs::read(home.join(".claude.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
    {
        let oa = &c["oauthAccount"];
        snap.email = oa["emailAddress"].as_str().map(str::to_string);
        snap.account_key = oa["accountUuid"].as_str().map(str::to_string);
        snap.plan = oa["organizationType"]
            .as_str()
            .map(|t| t.trim_start_matches("claude_").to_string());
    }
    if snap.plan.is_none() {
        snap.plan = creds
            .pointer("/claudeAiOauth/subscriptionType")
            .and_then(Value::as_str)
            .map(str::to_string);
    }
    snap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_limits_array() {
        let v: Value = serde_json::from_str(r#"{"five_hour":{"utilization":32,"resets_at":"2026-11-06T16:39:59.971547+00:00"},"limits":[{"kind":"session","percent":32,"resets_at":"2026-11-06T16:39:59.971547+00:00"},{"kind":"weekly_all","percent":52,"resets_at":"2026-11-11T03:59:59.971572+00:00"},{"kind":"weekly_opus","percent":10,"resets_at":null}]}"#).unwrap();
        let s = parse(
            &v,
            Path::new("/nonexistent"),
            &json!({"claudeAiOauth": {"subscriptionType": "pro"}}),
        );
        assert_eq!(s.window("5h").unwrap().left(), 68.0);
        assert_eq!(s.window("5h").unwrap().resets_at, Some(1_793_983_199));
        assert_eq!(s.window("week").unwrap().used_pct, 52.0);
        assert_eq!(s.windows[2].name, "week opus");
        assert_eq!(s.plan.as_deref(), Some("pro"));
    }

    #[test]
    fn parses_legacy_fields() {
        let v: Value = serde_json::from_str(r#"{"five_hour":{"utilization":10.5,"resets_at":"2026-11-06T16:39:59Z"},"seven_day":{"utilization":40,"resets_at":null},"seven_day_opus":null}"#).unwrap();
        let s = parse(&v, Path::new("/nonexistent"), &Value::Null);
        assert_eq!(s.windows.len(), 2);
        assert_eq!(s.window("week").unwrap().resets_at, None);
    }
}
