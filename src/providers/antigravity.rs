// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! Antigravity (Google) quota, read from the Antigravity app's local server while it runs
//! (discovery file in `~/.gemini/antigravity/daemon`). No sign-in of espial's own: Google
//! refuses quota requests from anything but its own apps ("This client is no longer supported"),
//! so espial only asks the app. The app shows one account at a time; `poll` remembers every
//! account it has shown (see `Config::remember_antigravity`).
//!
//! Each account has separate pools (Gemini, Claude/GPT), each with a 5-hour and a weekly window,
//! plus banked free resets.

use crate::state::{FetchError, Perk, PerkKind, Snapshot, Window};
use crate::util;
use serde_json::Value;
use std::os::unix::fs::MetadataExt;

// ---------------------------------------------------------------- the app's own login

fn current_uid() -> Option<u32> {
    std::fs::metadata("/proc/self").ok().map(|m| m.uid())
}

fn live_servers() -> Vec<(u16, String)> {
    let dir = util::home().join(".gemini/antigravity/daemon");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let uid = current_uid();
    let mut found: Vec<(std::time::SystemTime, u16, String)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !(name.starts_with("hub_") && name.ends_with(".json")) {
            continue;
        }
        let Some(v) = std::fs::read(entry.path())
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            continue;
        };
        let (Some(pid), Some(port_u64), Some(csrf)) = (
            v["pid"].as_i64(),
            v["httpPort"].as_u64(),
            v["csrfToken"].as_str(),
        ) else {
            continue;
        };
        if pid <= 0 {
            continue;
        }
        let Ok(port) = u16::try_from(port_u64) else {
            continue;
        };
        if port == 0 || csrf.is_empty() {
            continue;
        }
        let proc_dir = format!("/proc/{pid}");
        if let Some(expected_uid) = uid {
            let Ok(meta) = std::fs::metadata(&proc_dir) else {
                continue;
            };
            if meta.uid() != expected_uid {
                continue;
            }
        }
        // The pid must still be Antigravity's language server (pids get reused).
        let cmdline = std::fs::read(format!("{proc_dir}/cmdline")).unwrap_or_default();
        if !String::from_utf8_lossy(&cmdline).contains("language_server") {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        found.push((mtime, port, csrf.to_string()));
    }
    found.sort_by_key(|a| std::cmp::Reverse(a.0));
    found
        .into_iter()
        .map(|(_, port, csrf)| (port, csrf))
        .collect()
}

pub fn daemon_running() -> bool {
    !live_servers().is_empty()
}

fn local_call(
    agent: &ureq::Agent,
    port: u16,
    csrf: &str,
    method: &str,
) -> Result<Value, FetchError> {
    let url =
        format!("http://127.0.0.1:{port}/exa.language_server_pb.LanguageServerService/{method}");
    let mut resp = agent
        .post(&url)
        .header("Connect-Protocol-Version", "1")
        .header("x-codeium-csrf-token", csrf)
        .content_type("application/json")
        .send(b"{}" as &[u8])
        .map_err(|_| FetchError::offline("Antigravity app is closed"))?;
    match resp.status().as_u16() {
        200 => util::read_json_bounded(&mut resp, 4 * 1024 * 1024)
            .map_err(|e| FetchError::other(format!("unexpected Antigravity reply: {e}"))),
        code => Err(FetchError::other(format!(
            "Antigravity app replied HTTP {code}"
        ))),
    }
}

/// Quota of whatever account the Antigravity app is signed in to right now.
pub fn fetch_app(keep: &[String]) -> Result<Snapshot, FetchError> {
    let candidates = live_servers();
    if candidates.is_empty() {
        return Err(FetchError::offline("Antigravity app is closed"));
    }
    let agent = util::http_no_redirects();
    let mut last_err = FetchError::offline("Antigravity app is closed");
    let mut active: Option<(u16, String, Value)> = None;
    for (port, csrf) in candidates {
        match local_call(&agent, port, &csrf, "RetrieveUserQuotaSummary") {
            Ok(q) => {
                active = Some((port, csrf, q));
                break;
            }
            Err(e) => {
                last_err = e;
            }
        }
    }
    let (port, csrf, quota) = active.ok_or(last_err)?;
    let (windows, perks) = parse_summary(quota.get("response").unwrap_or(&quota), keep);
    let mut snap = Snapshot {
        windows,
        perks,
        ..Default::default()
    };
    if let Ok(status) = local_call(&agent, port, &csrf, "GetUserStatus") {
        let us = &status["userStatus"];
        snap.email = us["email"].as_str().map(str::to_string);
        snap.account_key = snap.email.as_deref().map(str::to_lowercase);
        snap.plan = us
            .pointer("/userTier/name")
            .and_then(Value::as_str)
            .map(short_tier);
    }
    if snap.windows.is_empty() {
        return Err(FetchError::other("the Antigravity app reported no quota"));
    }
    Ok(snap)
}

fn short_tier(name: &str) -> String {
    let l = name.to_lowercase();
    let l = l
        .trim_start_matches("google ai ")
        .trim_start_matches("google one ")
        .trim_end_matches(" tier");
    l.trim()
        .trim_start_matches("g1-")
        .trim_end_matches("-tier")
        .to_string()
}

// ---------------------------------------------------------------- parsing

fn pool_name(bucket_id: &str, group_name: Option<&str>) -> Option<String> {
    if bucket_id.starts_with("gemini") {
        return Some("Gemini".into());
    }
    if bucket_id.starts_with("3p") {
        return Some("Claude/GPT".into());
    }
    group_name.map(|g| {
        g.trim_end_matches(" Models")
            .trim_end_matches(" models")
            .replace("Claude and GPT", "Claude/GPT")
    })
}

fn pool_rank(g: Option<&str>) -> u8 {
    match g {
        None => 0,
        Some("Gemini") => 1,
        Some("Claude/GPT") => 2,
        _ => 3,
    }
}

fn wanted(pool: Option<&str>, keep: &[String]) -> bool {
    keep.is_empty() || pool.is_some_and(|p| keep.iter().any(|k| k.eq_ignore_ascii_case(p)))
}

/// Windows and banked resets out of a `RetrieveUserQuotaSummaryResponse`, limited to the
/// pools in `keep` (all when empty). When only one pool is left it becomes the account's
/// main pool, so it shows as one line like any other account.
pub fn parse_summary(v: &Value, keep: &[String]) -> (Vec<Window>, Vec<Perk>) {
    let mut windows: Vec<Window> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut add = |b: &Value, group_name: Option<&str>, windows: &mut Vec<Window>| {
        let id = b["bucketId"].as_str().unwrap_or("").to_string();
        if !id.is_empty() {
            if seen.contains(&id) {
                return;
            }
            seen.push(id.clone());
        }
        let disabled = b["disabled"].as_bool().unwrap_or(false);
        let has_reset = b["resetTime"].as_str().is_some_and(|s| !s.is_empty());
        let left = match (util::num(&b["remainingFraction"]), disabled, has_reset) {
            (_, true, _) => 0.0,
            (Some(f), false, _) => f * 100.0,
            (None, false, true) => 0.0, // proto3 omits remainingFraction when 0.0
            (None, false, false) => return, // nothing measurable
        };
        let window = b["window"].as_str().unwrap_or("");
        let (name, mins) = match window {
            "5h" => ("5h".to_string(), Some(300)),
            "weekly" | "week" => ("week".to_string(), Some(10080)),
            w if !w.is_empty() => (w.to_string(), None),
            _ => (
                b["displayName"].as_str().unwrap_or("limit").to_lowercase(),
                None,
            ),
        };
        windows.push(Window {
            group: pool_name(&id, group_name),
            name,
            used_pct: (100.0 - left).clamp(0.0, 100.0),
            // A paused window (the weekly limit is used up) doesn't come back at its own reset time.
            resets_at: if disabled {
                None
            } else {
                b["resetTime"].as_str().and_then(util::parse_iso8601)
            },
            window_mins: mins,
            detail: disabled.then(|| "paused until the weekly limit resets".to_string()),
        });
    };
    for g in v["groups"].as_array().into_iter().flatten() {
        for b in g["buckets"].as_array().into_iter().flatten() {
            add(b, g["displayName"].as_str(), &mut windows);
        }
    }
    for b in v["buckets"].as_array().into_iter().flatten() {
        add(b, None, &mut windows);
    }
    windows.retain(|w| wanted(w.group.as_deref(), keep));
    windows.sort_by_key(|w| {
        (
            pool_rank(w.group.as_deref()),
            w.name != "5h",
            w.name != "week",
        )
    });
    let mut pools_left: Vec<Option<String>> = windows.iter().map(|w| w.group.clone()).collect();
    pools_left.dedup();
    let single_pool = pools_left.len() == 1;
    if single_pool {
        for w in &mut windows {
            w.group = None;
        }
    }

    let mut perks = Vec::new();
    for r in v["bankedResets"].as_array().into_iter().flatten() {
        let count = r["remainingCount"].as_i64().unwrap_or(1);
        if count <= 0 {
            continue;
        }
        let pools: Vec<String> = r["bucketIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(|id| pool_name(id, None))
            .fold(Vec::new(), |mut acc, p| {
                if !acc.contains(&p) {
                    acc.push(p);
                }
                acc
            });
        if !pools.is_empty() && !pools.iter().any(|p| wanted(Some(p), keep)) {
            continue; // a reset for a pool that isn't shown
        }
        let mut note = Vec::new();
        if !pools.is_empty() && !single_pool {
            note.push(format!("for {}", pools.join(" + ")));
        }
        if r["ineligibleReason"].as_str() == Some("USAGE_BELOW_THRESHOLD") {
            note.push("usable once you've used more of the quota".into());
        }
        perks.push(Perk {
            kind: PerkKind::Reset,
            label: r["displayLabel"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("Banked reset")
                .to_string(),
            count: Some(count),
            expires_at: r["expireTime"].as_str().and_then(util::parse_iso8601),
            usable: r["claimable"].as_bool(),
            note: (!note.is_empty()).then(|| note.join(", ")),
        });
    }
    (windows, perks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_live_reply() {
        // Shape captured from the Antigravity app (2.36.0), plus a banked reset.
        let v: Value = serde_json::from_str(r#"{"groups":[{"displayName":"Gemini Models","buckets":[{"bucketId":"gemini-weekly","window":"weekly","remainingFraction":0.6931724,"resetTime":"2026-12-05T20:34:55Z"},{"bucketId":"gemini-5h","window":"5h","remainingFraction":0.77993846,"resetTime":"2026-11-29T08:41:48Z"}]},{"displayName":"Claude and GPT models","buckets":[{"bucketId":"3p-weekly","window":"weekly","remainingFraction":1},{"bucketId":"3p-5h","window":"5h","disabled":true}]}],"bankedResets":[{"resetId":"r1","displayLabel":"Free 5-hour reset","expireTime":"2026-12-01T00:00:00Z","claimable":false,"ineligibleReason":"USAGE_BELOW_THRESHOLD","remainingCount":2,"bucketIds":["gemini-5h"]}]}"#).unwrap();
        let (w, p) = parse_summary(&v, &[]);
        assert_eq!(w.len(), 4);
        assert_eq!(
            (w[0].group.as_deref(), w[0].name.as_str()),
            (Some("Gemini"), "5h")
        );
        assert!((w[0].left() - 78.0).abs() < 0.1);
        assert_eq!(w[1].name, "week");
        assert_eq!(w[1].resets_at, util::parse_iso8601("2026-12-05T20:34:55Z"));
        assert_eq!(
            (w[2].group.as_deref(), w[2].name.as_str(), w[2].left()),
            (Some("Claude/GPT"), "5h", 0.0)
        );
        assert_eq!(w[2].resets_at, None); // paused: no reset time of its own
        assert!(w[2].detail.is_some());
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].count, Some(2));
        assert_eq!(p[0].usable, Some(false));
        assert!(p[0].note.as_deref().unwrap().contains("Gemini"));

        let snap = Snapshot {
            windows: w,
            ..Default::default()
        };
        assert!((snap.headroom().unwrap() - 69.3).abs() < 0.1); // Gemini pool (tighter is week)

        // Gemini only (the default): one main pool, Claude/GPT gone, the reset kept without "for Gemini".
        let (w, p) = parse_summary(&v, &["Gemini".to_string()]);
        assert_eq!(w.len(), 2);
        assert!(w.iter().all(|x| x.group.is_none()));
        assert_eq!(p.len(), 1);
        assert!(!p[0].note.as_deref().unwrap_or("").contains("for "));
        let snap = Snapshot {
            windows: w,
            ..Default::default()
        };
        assert!((snap.headroom().unwrap() - 69.3).abs() < 0.1);

        // Claude/GPT only: the Gemini reset is dropped.
        let (w, p) = parse_summary(&v, &["claude/gpt".to_string()]);
        assert_eq!(w.len(), 2);
        assert!(p.is_empty());
    }

    #[test]
    fn parses_proto3_omitted_zero_remaining() {
        // Protobuf3 JSON omits 0.0 remainingFraction and false disabled fields when a bucket depletes.
        let v: Value = serde_json::from_str(r#"{"groups":[{"displayName":"Gemini Models","buckets":[{"bucketId":"gemini-5h","window":"5h","resetTime":"2026-12-02T05:00:00Z"},{"bucketId":"gemini-weekly","window":"weekly","remainingFraction":0.5,"resetTime":"2026-12-05T20:34:55Z"}]}]}"#).unwrap();
        let (w, _) = parse_summary(&v, &["Gemini".to_string()]);
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].name, "5h");
        assert_eq!(w[0].left(), 0.0);
        assert_eq!(w[0].used_pct, 100.0);
        assert_eq!(w[0].resets_at, util::parse_iso8601("2026-12-02T05:00:00Z"));
        assert_eq!(w[1].name, "week");
        assert_eq!(w[1].left(), 50.0);

        let all_zero: Value = serde_json::from_str(r#"{"groups":[{"displayName":"Gemini Models","buckets":[{"bucketId":"gemini-5h","window":"5h","resetTime":"2026-12-02T05:00:00Z"},{"bucketId":"gemini-weekly","window":"weekly","resetTime":"2026-12-05T20:34:55Z"}]}]}"#).unwrap();
        let (w2, _) = parse_summary(&all_zero, &["Gemini".to_string()]);
        assert_eq!(w2.len(), 2);
        assert_eq!(w2[0].left(), 0.0);
        assert_eq!(w2[1].left(), 0.0);
        assert!(w2[0].resets_at.is_some());
        assert!(w2[1].resets_at.is_some());
    }

    #[test]
    fn tiers() {
        assert_eq!(short_tier("Google AI Pro"), "pro");
        assert_eq!(short_tier("g1-pro-tier"), "pro");
    }
}
