// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! Moonshot / Kimi Open Platform prepaid balance.
//!
//! Official endpoints:
//! - Global (USD): `GET https://api.moonshot.ai/v1/users/me/balance`
//! - China mainland (CNY): `GET https://api.moonshot.cn/v1/users/me/balance`
//!
//! Note: Kimi Code subscription usage (`/coding/v1/usages`) is a separate auxiliary
//! route without a stable public OpenAPI contract and is intentionally not called here.

use crate::providers;
use crate::state::{Balance, FetchError, Perk, PerkKind, Snapshot};
use crate::util;
use serde_json::Value;

const GLOBAL_URL: &str = "https://api.moonshot.ai/v1/users/me/balance";
const CN_URL: &str = "https://api.moonshot.cn/v1/users/me/balance";

pub fn endpoint_for_region(region: Option<&str>) -> (&'static str, &'static str) {
    match region.map(|r| r.trim().to_ascii_lowercase()).as_deref() {
        Some("cn" | "china" | "mainland") => (CN_URL, "CNY"),
        _ => (GLOBAL_URL, "USD"),
    }
}

pub fn fetch(id: &str, region: Option<&str>) -> Result<Snapshot, FetchError> {
    let key = providers::lookup_keyring_secret(id)?;
    let (url, currency) = endpoint_for_region(region);
    fetch_at(url, currency, &key)
}

pub(crate) fn fetch_at(url: &str, currency: &str, key: &str) -> Result<Snapshot, FetchError> {
    let agent = util::http_no_redirects();
    let v = providers::fetch_json_get(&agent, url, key, "Kimi")?;
    parse(&v, currency)
}

fn parse(v: &Value, currency: &str) -> Result<Snapshot, FetchError> {
    let ok_status = v.get("status").and_then(Value::as_bool).unwrap_or(true);
    let code = v.get("code").and_then(Value::as_i64).unwrap_or(0);
    if !ok_status || code != 0 {
        let msg = v
            .get("error")
            .and_then(|e| e.get("message").or(Some(e)))
            .and_then(Value::as_str)
            .or_else(|| v.get("message").and_then(Value::as_str))
            .unwrap_or("request failed");
        return Err(FetchError::other(format!("Kimi: {msg}")));
    }

    let data = v
        .get("data")
        .filter(|d| d.is_object())
        .ok_or_else(|| FetchError::other("unexpected Kimi reply: missing data object"))?;
    let available = util::num(&data["available_balance"])
        .ok_or_else(|| FetchError::other("unexpected Kimi reply: missing available_balance"))?;
    let voucher = util::num(&data["voucher_balance"]);
    let cash = util::num(&data["cash_balance"]);

    let bal = Balance {
        remaining: available,
        currency: currency.to_ascii_uppercase(),
        limit: None,
        used: None,
    };

    let mut note_bits = Vec::new();
    if let Some(c) = cash {
        note_bits.push(format!("cash {c:.2} {}", bal.currency));
    }
    if let Some(vo) = voucher.filter(|&x| x != 0.0) {
        note_bits.push(format!("voucher {vo:.2} {}", bal.currency));
    }

    let mut snap = Snapshot {
        plan: Some("api".into()),
        balance: Some(bal.clone()),
        blocked: (available <= 0.0).then(|| "insufficient balance".into()),
        ..Default::default()
    };
    snap.perks.push(Perk {
        kind: PerkKind::Credits,
        label: bal.formatted(),
        count: None,
        expires_at: None,
        usable: Some(available > 0.0),
        note: (!note_bits.is_empty()).then(|| note_bits.join(" · ")),
    });
    Ok(snap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_global_and_cn_balance() {
        let v: Value = serde_json::from_str(
            r#"{"code":0,"status":true,"scode":"0x0","data":{"available_balance":49.58894,"voucher_balance":46.58893,"cash_balance":3.00001}}"#,
        )
        .unwrap();
        let (url_g, cur_g) = endpoint_for_region(None);
        assert_eq!((url_g, cur_g), (GLOBAL_URL, "USD"));
        let sg = parse(&v, cur_g).unwrap();
        assert_eq!(sg.balance.as_ref().unwrap().formatted(), "$49.59 left");
        assert_eq!(sg.blocked, None);
        assert!(sg.perks[0]
            .note
            .as_deref()
            .unwrap()
            .contains("voucher 46.59"));

        let (url_cn, cur_cn) = endpoint_for_region(Some("cn"));
        assert_eq!((url_cn, cur_cn), (CN_URL, "CNY"));
        let sc = parse(&v, cur_cn).unwrap();
        assert_eq!(sc.balance.as_ref().unwrap().formatted(), "¥49.59 left");
    }

    #[test]
    fn blocks_exhausted_and_rejects_error_envelope() {
        let empty: Value = serde_json::from_str(
            r#"{"code":0,"status":true,"data":{"available_balance":0,"voucher_balance":0,"cash_balance":0}}"#,
        )
        .unwrap();
        let s = parse(&empty, "USD").unwrap();
        assert_eq!(s.blocked.as_deref(), Some("insufficient balance"));
        assert_eq!(s.perks[0].usable, Some(false));

        let err: Value =
            serde_json::from_str(r#"{"code":400,"status":false,"message":"bad request"}"#).unwrap();
        assert!(parse(&err, "USD").is_err());

        let nan: Value =
            serde_json::from_str(r#"{"code":0,"status":true,"data":{"available_balance":"NaN"}}"#)
                .unwrap();
        assert!(parse(&nan, "USD").is_err());
    }
}
