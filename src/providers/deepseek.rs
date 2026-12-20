// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! DeepSeek API prepaid balance (`GET https://api.deepseek.com/user/balance`).

use crate::providers;
use crate::state::{Balance, FetchError, Perk, PerkKind, Snapshot};
use crate::util;
use serde_json::Value;

const BALANCE_URL: &str = "https://api.deepseek.com/user/balance";

pub fn fetch(id: &str) -> Result<Snapshot, FetchError> {
    let key = providers::lookup_keyring_secret(id)?;
    fetch_at(BALANCE_URL, &key)
}

pub(crate) fn fetch_at(url: &str, key: &str) -> Result<Snapshot, FetchError> {
    let agent = util::http_no_redirects();
    let v = providers::fetch_json_get(&agent, url, key, "DeepSeek")?;
    parse(&v)
}

fn parse(v: &Value) -> Result<Snapshot, FetchError> {
    let infos = v
        .get("balance_infos")
        .and_then(Value::as_array)
        .ok_or_else(|| FetchError::other("unexpected DeepSeek reply: missing balance_infos"))?;

    let mut snap = Snapshot {
        plan: Some("api".into()),
        ..Default::default()
    };

    let mut parsed_entries: Vec<(Balance, Option<f64>, Option<f64>)> = Vec::new();
    for info in infos {
        let Some(total) = util::num(&info["total_balance"]) else {
            continue;
        };
        let currency = info["currency"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("USD")
            .trim()
            .to_ascii_uppercase();
        let granted = util::num(&info["granted_balance"]);
        let topped_up = util::num(&info["topped_up_balance"]);
        parsed_entries.push((
            Balance {
                remaining: total,
                currency,
                limit: None,
                used: None,
            },
            granted,
            topped_up,
        ));
    }

    // Prefer USD when multiple currencies exist, otherwise keep the first reported currency.
    let primary_idx = parsed_entries
        .iter()
        .position(|(b, _, _)| b.currency == "USD")
        .unwrap_or(0);
    if let Some((bal, _, _)) = parsed_entries.get(primary_idx) {
        snap.balance = Some(bal.clone());
    }

    let available = v.get("is_available").and_then(Value::as_bool);
    let any_positive = parsed_entries.iter().any(|(b, _, _)| b.remaining > 0.0);
    if available == Some(false) || (!parsed_entries.is_empty() && !any_positive) {
        snap.blocked = Some("insufficient balance".into());
    }

    for (bal, granted, topped_up) in &parsed_entries {
        let mut bits = Vec::new();
        if let Some(g) = granted.filter(|&x| x != 0.0) {
            bits.push(format!("granted {g:.2} {}", bal.currency));
        }
        if let Some(t) = topped_up.filter(|&x| x != 0.0) {
            bits.push(format!("topped up {t:.2} {}", bal.currency));
        }
        snap.perks.push(Perk {
            kind: PerkKind::Credits,
            label: bal.formatted(),
            count: None,
            expires_at: None,
            usable: Some(available != Some(false) && bal.remaining > 0.0),
            note: (!bits.is_empty()).then(|| bits.join(" · ")),
        });
    }

    Ok(snap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multi_currency_string_balances() {
        let v: Value = serde_json::from_str(
            r#"{"is_available":true,"balance_infos":[{"currency":"CNY","total_balance":"110.00","granted_balance":"10.00","topped_up_balance":"100.00"},{"currency":"USD","total_balance":"12.50","granted_balance":"0.00","topped_up_balance":"12.50"}]}"#,
        )
        .unwrap();
        let s = parse(&v).unwrap();
        assert_eq!(s.plan.as_deref(), Some("api"));
        assert_eq!(s.blocked, None);
        assert_eq!(s.balance.as_ref().unwrap().currency, "USD");
        assert_eq!(s.balance.as_ref().unwrap().remaining, 12.5);
        assert_eq!(s.balance.as_ref().unwrap().formatted(), "$12.50 left");
        assert_eq!(s.perks.len(), 2);
        assert!(s.perks[0]
            .note
            .as_deref()
            .unwrap()
            .contains("granted 10.00"));
    }

    #[test]
    fn marks_unavailable_or_zero_balance_blocked() {
        let v: Value = serde_json::from_str(
            r#"{"is_available":false,"balance_infos":[{"currency":"USD","total_balance":"0.00","granted_balance":"0.00","topped_up_balance":"0.00"}]}"#,
        )
        .unwrap();
        let s = parse(&v).unwrap();
        assert_eq!(s.blocked.as_deref(), Some("insufficient balance"));
        assert_eq!(s.perks[0].usable, Some(false));
    }

    #[test]
    fn rejects_non_finite_and_missing_array() {
        let missing: Value = serde_json::from_str(r#"{"is_available":true}"#).unwrap();
        assert!(parse(&missing).is_err());

        let nan: Value = serde_json::from_str(
            r#"{"is_available":true,"balance_infos":[{"currency":"USD","total_balance":"NaN"}]}"#,
        )
        .unwrap();
        let s = parse(&nan).unwrap();
        assert!(s.balance.is_none());
        assert!(s.perks.is_empty());
    }
}
