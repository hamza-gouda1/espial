// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! OpenRouter API key usage and account credits.
//!
//! Official endpoints:
//! - `GET https://openrouter.ai/api/v1/key` (standard API key)
//! - `GET https://openrouter.ai/api/v1/credits` (management API key; best-effort)

use crate::providers;
use crate::state::{Balance, FetchError, Perk, PerkKind, Snapshot, Window};
use crate::util;
use serde_json::Value;

const KEY_URL: &str = "https://openrouter.ai/api/v1/key";
const CREDITS_URL: &str = "https://openrouter.ai/api/v1/credits";

pub fn fetch(id: &str) -> Result<Snapshot, FetchError> {
    let key = providers::lookup_keyring_secret(id)?;
    fetch_at(KEY_URL, Some(CREDITS_URL), &key)
}

pub(crate) fn fetch_at(
    key_url: &str,
    credits_url: Option<&str>,
    key: &str,
) -> Result<Snapshot, FetchError> {
    let agent = util::http_no_redirects();
    let v = providers::fetch_json_get(&agent, key_url, key, "OpenRouter")?;
    let mut snap = parse_key(&v)?;

    // Account-wide credit balance requires an account-level management key; ignore 403 silently.
    let try_credits = v["data"]["is_management_key"].as_bool() == Some(true)
        || (snap.balance.is_none() && credits_url.is_some());
    if try_credits {
        if let Some(url) = credits_url {
            if let Ok(credits) = providers::fetch_json_get(&agent, url, key, "OpenRouter") {
                apply_credits(&mut snap, &credits);
            }
        }
    }
    Ok(snap)
}

fn parse_key(v: &Value) -> Result<Snapshot, FetchError> {
    let data = v
        .get("data")
        .filter(|d| d.is_object())
        .ok_or_else(|| FetchError::other("unexpected OpenRouter reply: missing data object"))?;
    let mut snap = Snapshot {
        plan: Some(if data["is_free_tier"].as_bool() == Some(true) {
            "free".into()
        } else {
            "payg".into()
        }),
        ..Default::default()
    };
    if data["disabled"].as_bool() == Some(true) {
        snap.blocked = Some("API key disabled".into());
    }

    let limit = util::num(&data["limit"]).filter(|&l| l >= 0.0);
    let remaining = util::num(&data["limit_remaining"]);
    let usage = util::num(&data["usage"]).filter(|&u| u >= 0.0);
    let reset_kind = data["limit_reset"].as_str().map(str::to_ascii_lowercase);
    let expires_at = data["expires_at"].as_str().and_then(util::parse_iso8601);

    if let Some(lim) = limit {
        let rem = remaining
            .or_else(|| usage.map(|u| (lim - u).max(0.0)))
            .unwrap_or(lim)
            .max(0.0);
        let used = (lim - rem).max(0.0);
        if lim > 0.0 {
            let used_pct = (used / lim * 100.0).clamp(0.0, 100.0);
            let win_name = match reset_kind.as_deref() {
                Some("daily") => "day",
                Some("weekly") => "week",
                Some("monthly") => "month",
                _ => "limit",
            };
            snap.windows.push(Window {
                group: None,
                name: win_name.into(),
                used_pct,
                resets_at: None,
                window_mins: match win_name {
                    "day" => Some(1440),
                    "week" => Some(10080),
                    _ => None,
                },
                detail: Some(format!("${rem:.2} / ${lim:.2} left")),
            });
            if rem <= 0.0 && snap.blocked.is_none() {
                snap.blocked = Some("key limit reached".into());
            }
        }
        snap.balance = Some(Balance {
            remaining: rem,
            currency: "USD".into(),
            limit: Some(lim),
            used: Some(used),
        });
    }

    let daily = util::num(&data["usage_daily"]);
    let weekly = util::num(&data["usage_weekly"]);
    let monthly = util::num(&data["usage_monthly"]);
    let mut parts = Vec::new();
    if let Some(d) = daily {
        parts.push(format!("day ${d:.2}"));
    }
    if let Some(w) = weekly {
        parts.push(format!("week ${w:.2}"));
    }
    if let Some(m) = monthly {
        parts.push(format!("month ${m:.2}"));
    }
    if parts.is_empty() {
        if let Some(u) = usage {
            parts.push(format!("total ${u:.2} used"));
        }
    }
    if !parts.is_empty() || expires_at.is_some() {
        snap.perks.push(Perk {
            kind: PerkKind::Credits,
            label: snap
                .balance
                .as_ref()
                .map(Balance::formatted)
                .unwrap_or_else(|| "API spend".into()),
            count: None,
            expires_at,
            usable: Some(data["disabled"].as_bool() != Some(true)),
            note: (!parts.is_empty()).then(|| parts.join(" · ")),
        });
    }
    Ok(snap)
}

fn apply_credits(snap: &mut Snapshot, v: &Value) {
    let data = &v["data"];
    let Some(total) = util::num(&data["total_credits"]) else {
        return;
    };
    let Some(used) = util::num(&data["total_usage"]) else {
        return;
    };
    let rem = total - used;
    snap.balance = Some(Balance {
        remaining: rem,
        currency: "USD".into(),
        limit: (total > 0.0).then_some(total),
        used: Some(used),
    });
    if snap.windows.is_empty() && total > 0.0 {
        snap.windows.push(Window {
            group: None,
            name: "credits".into(),
            used_pct: (used / total * 100.0).clamp(0.0, 100.0),
            resets_at: None,
            window_mins: None,
            detail: Some(format!("${rem:.2} / ${total:.2} left")),
        });
    }
    if rem <= 0.0 && snap.blocked.is_none() {
        snap.blocked = Some("no credits remaining".into());
    }
    let note = format!("${used:.2} used of ${total:.2} purchased");
    if let Some(perk) = snap.perks.iter_mut().find(|p| p.kind == PerkKind::Credits) {
        perk.label = Balance {
            remaining: rem,
            currency: "USD".into(),
            limit: (total > 0.0).then_some(total),
            used: Some(used),
        }
        .formatted();
        perk.note = Some(note);
    } else {
        snap.perks.push(Perk {
            kind: PerkKind::Credits,
            label: snap
                .balance
                .as_ref()
                .map(Balance::formatted)
                .unwrap_or_default(),
            count: None,
            expires_at: None,
            usable: Some(rem > 0.0),
            note: Some(note),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_limited_key_and_monthly_reset() {
        let v: Value = serde_json::from_str(
            r#"{"data":{"label":"work","disabled":false,"limit":100.0,"limit_remaining":74.5,"limit_reset":"monthly","usage":25.5,"usage_daily":1.25,"usage_weekly":10.0,"usage_monthly":25.5,"is_free_tier":false,"is_management_key":false}}"#,
        )
        .unwrap();
        let s = parse_key(&v).unwrap();
        assert_eq!(s.plan.as_deref(), Some("payg"));
        assert_eq!(s.blocked, None);
        assert_eq!(s.window("month").unwrap().left(), 74.5);
        assert_eq!(s.headroom(), Some(74.5));
        assert_eq!(s.balance.as_ref().unwrap().remaining, 74.5);
        assert_eq!(s.balance.as_ref().unwrap().formatted(), "$74.50 left");
        assert!(s.perks[0].note.as_deref().unwrap().contains("day $1.25"));
    }

    #[test]
    fn parses_unlimited_free_key_and_applies_credits() {
        let v: Value = serde_json::from_str(
            r#"{"data":{"disabled":false,"limit":null,"limit_remaining":null,"usage":4.2,"is_free_tier":true,"is_management_key":true}}"#,
        )
        .unwrap();
        let mut s = parse_key(&v).unwrap();
        assert_eq!(s.plan.as_deref(), Some("free"));
        assert!(s.balance.is_none());
        let credits: Value =
            serde_json::from_str(r#"{"data":{"total_credits":50.0,"total_usage":12.5}}"#).unwrap();
        apply_credits(&mut s, &credits);
        assert_eq!(s.balance.as_ref().unwrap().remaining, 37.5);
        assert_eq!(s.window("credits").unwrap().used_pct, 25.0);
        assert_eq!(s.headroom(), Some(75.0));
    }

    #[test]
    fn handles_disabled_and_non_finite_limit() {
        let v: Value = serde_json::from_str(
            r#"{"data":{"disabled":true,"limit":"NaN","limit_remaining":"inf","usage":1.0}}"#,
        )
        .unwrap();
        let s = parse_key(&v).unwrap();
        assert_eq!(s.blocked.as_deref(), Some("API key disabled"));
        assert!(s.balance.is_none());
        assert!(s.windows.is_empty());
    }
}
