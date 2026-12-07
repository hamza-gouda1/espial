// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! Z.ai GLM Coding Plan quota. The API key lives in GNOME Keyring (via `secret-tool`).

use crate::keyring;
use crate::state::{FetchError, Perk, PerkKind, Snapshot, Window};
use crate::util;
use serde_json::Value;

const QUOTA_URL: &str = "https://api.z.ai/api/monitor/usage/quota/limit";
const RESETS_URL: &str = "https://api.z.ai/api/biz/customer-package-reset/list?targetType=PERSONAL";

/// Ask for the key on the terminal (hidden input) and save it in the keyring.
pub fn store_key(id: &str, label: &str) -> Result<(), String> {
    println!(
        "Paste the Z.ai Coding Plan API key for '{label}' and press Enter (input stays hidden)."
    );
    keyring::store_prompt(id, &format!("espial: {label}"))
}

fn key(id: &str) -> Result<String, FetchError> {
    keyring::lookup(id)
        .map_err(FetchError::other)?
        .ok_or_else(|| FetchError::auth("no API key saved (or the keyring is locked)"))
}

/// Reset packs (free 5-hour / weekly resets). Best effort: any failure just means none shown.
fn reset_packs(agent: &ureq::Agent, key: &str) -> Vec<Perk> {
    let Ok(mut resp) = agent
        .get(RESETS_URL)
        .header("Authorization", &format!("Bearer {key}"))
        .header("User-Agent", util::USER_AGENT)
        .call()
    else {
        return Vec::new();
    };
    if resp.status().as_u16() != 200 {
        return Vec::new();
    }
    util::read_json_bounded(&mut resp, 4 * 1024 * 1024)
        .map(|v| parse_resets(&v))
        .unwrap_or_default()
}

/// Z.ai sends either epoch milliseconds or "2026-11-23 23:40:10" in China time (UTC+8).
fn expire_time(v: &Value) -> Option<i64> {
    if let Some(t) = util::num(v) {
        return Some(if t > 1e12 {
            (t / 1000.0) as i64
        } else {
            t as i64
        });
    }
    let s = v.as_str()?.trim();
    if let Some((_, time_part)) = s.split_once('T') {
        let has_tz =
            time_part.ends_with(['Z', 'z']) || time_part.contains('+') || time_part.contains('-');
        if has_tz {
            return util::parse_iso8601(s);
        }
        return util::parse_iso8601(&format!("{s}+08:00"));
    }
    util::parse_iso8601(&format!("{}+08:00", s.replacen(' ', "T", 1)))
}

fn parse_resets(v: &Value) -> Vec<Perk> {
    let mut perks = Vec::new();
    for (field, label) in [
        ("fiveHourResets", "Free 5-hour reset"),
        ("weekResets", "Free weekly reset"),
    ] {
        let now = util::now();
        let available: Vec<(&Value, Option<i64>)> = v["data"][field]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|x| x["available"].as_bool().unwrap_or(true))
            .map(|x| (x, expire_time(&x["expireTime"])))
            .filter(|(_, exp)| exp.is_none_or(|t| t > now))
            .collect();
        if available.is_empty() {
            continue;
        }
        let expires = available.iter().filter_map(|(_, exp)| *exp).min();
        perks.push(Perk {
            kind: PerkKind::Reset,
            label: label.into(),
            count: Some(available.len() as i64),
            expires_at: expires,
            usable: Some(true),
            note: None,
        });
    }
    perks
}

pub fn fetch(id: &str) -> Result<Snapshot, FetchError> {
    let k = key(id)?;
    let agent = util::http();
    let mut resp = agent
        .get(QUOTA_URL)
        .header("Authorization", &format!("Bearer {k}"))
        .header("Accept", "application/json")
        .header("User-Agent", util::USER_AGENT)
        .call()
        .map_err(|e| FetchError::other(format!("network: {e}")))?;
    let v: Value = match resp.status().as_u16() {
        200 => util::read_json_bounded(&mut resp, 4 * 1024 * 1024)
            .map_err(|e| FetchError::other(format!("unexpected Z.ai reply: {e}")))?,
        401 | 403 => return Err(FetchError::auth("API key rejected")),
        429 => {
            return Err(FetchError::rate(
                "Z.ai is rate-limiting quota checks, retrying in 15m",
            ))
        }
        code => return Err(FetchError::other(format!("Z.ai HTTP {code}"))),
    };
    let mut snap = parse(&v)?;
    snap.perks = reset_packs(&agent, &k);
    Ok(snap)
}

fn friendly_api_error(code: Option<f64>, msg: &str) -> FetchError {
    if code == Some(401.0) {
        return FetchError::auth(format!("Z.ai: {msg}"));
    }
    let lower = msg.to_lowercase();
    if msg.contains("不存在coding plan") || lower.contains("coding plan") {
        return FetchError::other("No active Z.ai Coding Plan subscription");
    }
    if msg.contains("过期") || lower.contains("expired") {
        return FetchError::auth("Z.ai API key expired");
    }
    FetchError::other(format!("Z.ai: {msg}"))
}

fn parse(v: &Value) -> Result<Snapshot, FetchError> {
    if v.get("success").and_then(Value::as_bool) == Some(false) {
        let msg = v["msg"].as_str().unwrap_or("request failed");
        return Err(friendly_api_error(util::num(&v["code"]), msg));
    }
    let data = &v["data"];
    let mut snap = Snapshot {
        plan: data["level"].as_str().map(str::to_lowercase),
        ..Default::default()
    };
    for l in data["limits"].as_array().into_iter().flatten() {
        let Some(pct) = util::num(&l["percentage"]) else {
            continue;
        };
        let reset = util::num(&l["nextResetTime"]).map(|t| {
            if t > 1e12 {
                (t / 1000.0) as i64 // milliseconds
            } else {
                t as i64
            }
        });
        let (name, detail) = match util::num(&l["unit"]).map(|u| u as i64) {
            Some(3) => ("5h".to_string(), None),
            Some(6) => ("week".to_string(), None),
            Some(5) => (
                "tools/mo".to_string(),
                match (util::num(&l["currentValue"]), util::num(&l["usage"])) {
                    (Some(c), Some(t)) => Some(format!("{c:.0}/{t:.0} calls")),
                    _ => None,
                },
            ),
            Some(u) => (format!("limit {u}"), None),
            None => (l["type"].as_str().unwrap_or("limit").to_lowercase(), None),
        };
        snap.windows.push(Window {
            group: None,
            name,
            used_pct: pct.clamp(0.0, 100.0),
            resets_at: reset,
            window_mins: None,
            detail,
        });
    }
    Ok(snap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quota() {
        let v: Value = serde_json::from_str(r#"{"code":200,"msg":"ok","success":true,"data":{"level":"pro","limits":[{"unit":3,"type":"TOKENS_LIMIT","percentage":47,"nextResetTime":1795920765000},{"unit":5,"type":"TIME_LIMIT","percentage":38,"currentValue":38,"usage":100,"remaining":62,"nextResetTime":1796470407000},{"unit":6,"type":"TOKENS_LIMIT","percentage":"12","nextResetTime":1796470407000}]}}"#).unwrap();
        let s = parse(&v).unwrap();
        assert_eq!(s.plan.as_deref(), Some("pro"));
        assert_eq!(s.window("5h").unwrap().left(), 53.0);
        assert_eq!(s.window("5h").unwrap().resets_at, Some(1795920765));
        assert_eq!(s.window("week").unwrap().used_pct, 12.0);
        assert_eq!(
            s.window("tools/mo").unwrap().detail.as_deref(),
            Some("38/100 calls")
        );
    }

    #[test]
    fn parses_reset_packs() {
        let v: Value = serde_json::from_str(r#"{"data":{"customerId":1,"fiveHourResets":[{"recordId":1,"expireTime":"2099-01-02 08:00:00","available":true},{"recordId":2,"expireTime":4070908800000,"available":true},{"recordId":3,"expireTime":"2099-01-01 00:00:00","available":false},{"recordId":4,"expireTime":"2001-01-01 00:00:00","available":true}],"weekResets":[]}}"#).unwrap();
        let p = parse_resets(&v);
        assert_eq!(p.len(), 1);
        // Two usable packs (one expired, one unavailable); soonest is the ms one: 2099-01-01 00:00 UTC.
        assert_eq!((p[0].count, p[0].expires_at), (Some(2), Some(4070908800)));
        // 2099-01-02 08:00 China time == 2099-01-02 00:00 UTC
        assert_eq!(
            expire_time(&serde_json::json!("2099-01-02 08:00:00")),
            Some(4070995200)
        );
        assert_eq!(
            expire_time(&serde_json::json!("2026-11-23 23:40:10")),
            util::parse_iso8601("2026-11-23T15:40:10Z")
        );
    }

    #[test]
    fn reports_api_errors() {
        let v: Value =
            serde_json::from_str(r#"{"code":401,"msg":"token expired","success":false}"#).unwrap();
        assert!(matches!(parse(&v), Err(e) if e.kind == crate::state::ErrKind::Auth));

        let no_plan: Value = serde_json::from_str(
            r#"{"code":1000,"msg":"当前用户不存在coding plan","success":false}"#,
        )
        .unwrap();
        let err = parse(&no_plan).unwrap_err();
        assert_eq!(err.kind, crate::state::ErrKind::Other);
        assert_eq!(err.msg, "No active Z.ai Coding Plan subscription");
    }
}
