// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! Codex quota through the official CLI's app-server (`account/rateLimits/read`).
//!
//! Each account has its own `CODEX_HOME`, so the official binary signs in, stores and renews
//! that login itself. espial never touches the tokens.

use crate::config::Config;
use crate::state::{FetchError, Perk, PerkKind, Snapshot, Window};
use crate::util;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const MAX_LINE_BYTES: usize = 1024 * 1024;

/// Where the ChatGPT desktop app ships its codex CLI on Linux.
const BUNDLED: &str = "/usr/lib/chatgpt/resources/codex";

pub fn bin(cfg: &Config) -> PathBuf {
    if let Some(b) = &cfg.codex_bin {
        return util::expand(b);
    }
    util::which("codex").unwrap_or_else(|| PathBuf::from(BUNDLED))
}

pub fn login_command(bin: &Path, home: &Path, device: bool) -> Command {
    let mut cmd = Command::new(bin);
    cmd.arg("login").env("CODEX_HOME", home);
    if device {
        cmd.arg("--device-auth");
    }
    cmd
}

pub fn fetch(bin: &Path, home: &Path) -> Result<Snapshot, FetchError> {
    let mut child = Command::new(bin)
        .arg("app-server")
        .env("CODEX_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| FetchError::other(format!("can't start {}: {e}", bin.display())))?;
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let stdout = child.stdout.take().expect("stdout is piped");

    let (tx, rx) = mpsc::channel::<Value>();
    let reader_handle = std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let n = match (&mut reader)
                .take(MAX_LINE_BYTES as u64)
                .read_until(b'\n', &mut buf)
            {
                Ok(n) => n,
                Err(_) => break,
            };
            if n == 0 {
                break;
            }
            if buf.len() >= MAX_LINE_BYTES && !buf.ends_with(b"\n") {
                // Drain oversized line remainder before continuing.
                let mut discard = [0u8; 4096];
                while let Ok(read_n) = reader.read(&mut discard) {
                    if read_n == 0 || discard[..read_n].contains(&b'\n') {
                        break;
                    }
                }
                continue;
            }
            if let Ok(s) = std::str::from_utf8(&buf) {
                if let Ok(v) = serde_json::from_str::<Value>(s) {
                    if tx.send(v).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let requests = [
        json!({"id": 1, "method": "initialize",
               "params": {"clientInfo": {"name": "espial", "version": env!("CARGO_PKG_VERSION")}}}),
        json!({"method": "initialized"}),
        json!({"id": 2, "method": "account/read", "params": {"refreshToken": false}}),
        // With details, so free resets come with their expiry dates.
        json!({"id": 3, "method": "account/rateLimits/read",
               "params": {"excludeResetCreditDetails": false}}),
    ];
    let wrote = requests.iter().all(|r| writeln!(stdin, "{r}").is_ok()) && stdin.flush().is_ok();

    let deadline = Instant::now() + Duration::from_secs(40);
    let mut account: Option<Value> = None;
    let mut limits: Option<Result<Value, String>> = None;
    while wrote && (account.is_none() || limits.is_none()) {
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok(msg) = rx.recv_timeout(left) else {
            break;
        };
        match msg.get("id").and_then(Value::as_i64) {
            Some(2) => account = Some(msg.get("result").cloned().unwrap_or(Value::Null)),
            Some(3) => {
                limits = Some(match msg.get("result") {
                    Some(r) => Ok(r.clone()),
                    None => Err(msg
                        .pointer("/error/message")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown error")
                        .to_string()),
                })
            }
            _ => {}
        }
    }
    drop(stdin);
    drop(rx);
    shutdown(&mut child);
    // Join promptly if stdout closed cleanly with the child.
    let join_until = Instant::now() + Duration::from_millis(200);
    while !reader_handle.is_finished() && Instant::now() < join_until {
        std::thread::sleep(Duration::from_millis(10));
    }
    if reader_handle.is_finished() {
        let _ = reader_handle.join();
    }

    match limits {
        None => Err(FetchError::other(if wrote {
            "codex app-server didn't answer in time"
        } else {
            "codex app-server exited early"
        })),
        Some(Err(m)) => {
            let l = m.to_lowercase();
            if [
                "authentication",
                "sign in",
                "log in",
                "login",
                "not logged in",
                "unauthorized",
                "401",
                "expired",
                "refresh token",
            ]
            .iter()
            .any(|k| l.contains(k))
            {
                Err(FetchError::auth("not signed in"))
            } else {
                Err(FetchError::other(m))
            }
        }
        Some(Ok(r)) => Ok(parse(&r, account.as_ref())),
    }
}

/// Close politely (stdin is already closed), then make sure the process is gone.
fn shutdown(child: &mut Child) {
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn parse(r: &Value, account: Option<&Value>) -> Snapshot {
    let mut snap = Snapshot::default();
    let mut buckets: Vec<&Value> = r
        .get("rateLimitsByLimitId")
        .and_then(Value::as_object)
        .map(|m| m.values().collect())
        .unwrap_or_default();
    if buckets.is_empty() {
        buckets.extend(r.get("rateLimits"));
    }
    // The main "codex" bucket first, extra (per-model) buckets after it.
    buckets.sort_by_key(|b| b.get("limitId").and_then(Value::as_str) != Some("codex"));

    for (i, b) in buckets.into_iter().enumerate() {
        let id = b.get("limitId").and_then(Value::as_str).unwrap_or("codex");
        let group = (id != "codex").then(|| {
            b.get("limitName")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_string()
        });
        if i == 0 {
            snap.perks.extend(credits_perk(b.get("credits")));
        }
        for key in ["primary", "secondary"] {
            let Some(w) = b.get(key).filter(|w| w.is_object()) else {
                continue;
            };
            let mins = w.get("windowDurationMins").and_then(Value::as_i64);
            snap.windows.push(Window {
                group: group.clone(),
                name: window_name(mins),
                used_pct: util::num(&w["usedPercent"])
                    .unwrap_or(0.0)
                    .clamp(0.0, 100.0),
                resets_at: w.get("resetsAt").and_then(Value::as_i64),
                window_mins: mins,
                detail: None,
            });
        }
        if snap.plan.is_none() {
            snap.plan = b
                .get("planType")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
        if let Some(t) = b.get("rateLimitReachedType").and_then(Value::as_str) {
            snap.blocked.get_or_insert_with(|| t.replace('_', " "));
        }
    }
    snap.perks
        .extend(reset_perk(r.get("rateLimitResetCredits")));
    if r.get("ordinaryUsageAllowed").and_then(Value::as_bool) == Some(false) {
        snap.blocked
            .get_or_insert_with(|| "usage not allowed right now".into());
    }
    snap.account_key = r
        .get("accountId")
        .or_else(|| account.and_then(|a| a.pointer("/workspaceRouting/chatgptAccountId")))
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(acc) = account.and_then(|a| a.get("account")) {
        snap.email = acc.get("email").and_then(Value::as_str).map(str::to_string);
        if snap.plan.is_none() {
            snap.plan = acc
                .get("planType")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
    }
    snap
}

/// Free limit resets ("rate-limit reset credits") the account holds.
fn reset_perk(rc: Option<&Value>) -> Option<Perk> {
    let rc = rc?;
    let count = rc
        .get("availableCount")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if count <= 0 {
        return None;
    }
    let credits: Vec<&Value> = rc
        .get("credits")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|c| {
            c.get("status")
                .and_then(Value::as_str)
                .is_none_or(|s| s == "available")
        })
        .collect();
    let first = credits.first();
    Some(Perk {
        kind: PerkKind::Reset,
        label: first
            .and_then(|c| c.get("title").and_then(Value::as_str))
            .filter(|t| !t.is_empty())
            .unwrap_or("Free limit reset")
            .to_string(),
        count: Some(count),
        expires_at: credits
            .iter()
            .filter_map(|c| c.get("expiresAt").and_then(Value::as_i64))
            .min(),
        usable: Some(true),
        note: first
            .and_then(|c| c.get("description").and_then(Value::as_str))
            .map(str::to_string),
    })
}

/// Paid credits on the account, if any.
fn credits_perk(c: Option<&Value>) -> Option<Perk> {
    let c = c?;
    if c.get("unlimited").and_then(Value::as_bool) == Some(true) {
        return Some(Perk {
            kind: PerkKind::Credits,
            label: "Unlimited credits".into(),
            count: None,
            expires_at: None,
            usable: Some(true),
            note: None,
        });
    }
    let balance = c.get("balance").and_then(util::num).filter(|b| *b > 0.0)?;
    (c.get("hasCredits").and_then(Value::as_bool) == Some(true)).then(|| Perk {
        kind: PerkKind::Credits,
        label: "Credits".into(),
        count: None,
        expires_at: None,
        usable: Some(true),
        note: Some(format!("balance {balance}")),
    })
}

fn window_name(mins: Option<i64>) -> String {
    match mins {
        Some(300) => "5h".into(),
        Some(10080) => "week".into(),
        Some(1440) => "day".into(),
        Some(m) if m > 0 && m % 1440 == 0 => format!("{}d", m / 1440),
        Some(m) if m > 0 && m % 60 == 0 => format!("{}h", m / 60),
        Some(m) => format!("{m}m"),
        None => "window".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_reply() {
        let r: Value = serde_json::from_str(r#"{"ordinaryUsageAllowed":true,"rateLimits":{"limitId":"codex","primary":{"usedPercent":59,"windowDurationMins":300,"resetsAt":1795920765},"secondary":{"usedPercent":41,"windowDurationMins":10080,"resetsAt":1796470407},"planType":"plus","rateLimitReachedType":null},"rateLimitsByLimitId":{"codex":{"limitId":"codex","primary":{"usedPercent":59,"windowDurationMins":300,"resetsAt":1795920765},"secondary":{"usedPercent":41,"windowDurationMins":10080,"resetsAt":1796470407},"planType":"plus","rateLimitReachedType":null}},"accountId":"acc-1"}"#).unwrap();
        let a: Value = serde_json::from_str(
            r#"{"account":{"type":"chatgpt","email":"x@y.z","planType":"plus"}}"#,
        )
        .unwrap();
        let s = parse(&r, Some(&a));
        assert_eq!(s.plan.as_deref(), Some("plus"));
        assert_eq!(s.account_key.as_deref(), Some("acc-1"));
        assert_eq!(s.window("5h").unwrap().left(), 41.0);
        assert_eq!(s.window("week").unwrap().resets_at, Some(1796470407));
        assert_eq!(s.windows.len(), 2);
        assert!(s.blocked.is_none());
        assert!(s.perks.is_empty());
    }

    #[test]
    fn parses_reset_credits() {
        let r: Value = serde_json::from_str(r#"{"rateLimits":{"limitId":"codex","primary":{"usedPercent":100,"windowDurationMins":300,"resetsAt":1795920765},"credits":{"hasCredits":true,"unlimited":false,"balance":"12.5"},"planType":"plus","rateLimitReachedType":"rate_limit_reached"},"rateLimitResetCredits":{"availableCount":2,"credits":[{"id":"a","resetType":"codexRateLimits","status":"available","grantedAt":1,"expiresAt":1796000000,"title":"Free reset"},{"id":"b","resetType":"codexRateLimits","status":"available","grantedAt":1,"expiresAt":1795990000,"title":null}]}}"#).unwrap();
        let s = parse(&r, None);
        assert_eq!(s.blocked.as_deref(), Some("rate limit reached"));
        let reset = s.perks.iter().find(|p| p.kind == PerkKind::Reset).unwrap();
        assert_eq!((reset.count, reset.expires_at), (Some(2), Some(1795990000)));
        assert_eq!(reset.label, "Free reset");
        let credits = s
            .perks
            .iter()
            .find(|p| p.kind == PerkKind::Credits)
            .unwrap();
        assert_eq!(credits.note.as_deref(), Some("balance 12.5"));
    }
}
