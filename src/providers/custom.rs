// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! Declarative custom HTTP quota/balance provider configured in `config.json`.
//!
//! Security guarantees:
//! - Requires `https://`, or `http://127.0.0.1` / `localhost` / `[::1]` only when
//!   `allow_http_localhost: true`. Rejects userinfo (`user:pass@host`) and unsafe schemes.
//! - Zero HTTP redirects (`max_redirects(0)`), preventing auth headers from leaking to another host.
//! - Strict global timeout (default 15 s, max 30 s) and 1 MiB response body cap.
//! - Exact header validation and secret redaction on all error paths.

use crate::providers;
use crate::state::{Balance, FetchError, Perk, PerkKind, Snapshot, Window};
use crate::util;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;

const DEFAULT_TIMEOUT_SECS: u64 = 15;
const MAX_TIMEOUT_SECS: u64 = 30;
const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct CustomExtract {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_pct: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_mins: Option<i64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct CustomConfig {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_scheme: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_auth: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_http_localhost: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub extract: CustomExtract,
}

pub fn validate_url(raw: &str, allow_http_localhost: bool) -> Result<(), String> {
    let url = raw.trim();
    if url.is_empty() || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(
            "custom URL must be a non-empty URL without whitespace or control chars".into(),
        );
    }
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| "custom URL must include https:// scheme".to_string())?;
    let scheme_lower = scheme.to_ascii_lowercase();
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return Err("custom URL is missing host".into());
    }
    if authority.contains('@') {
        return Err("custom URL must not embed credentials (user@host)".into());
    }
    let (host, port_opt) = split_host_port(authority)?;
    if host.is_empty() {
        return Err("custom URL is missing host".into());
    }
    if let Some(port) = port_opt {
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return Err("custom URL has invalid port".into());
        }
        let parsed: u16 = port
            .parse()
            .map_err(|_| "custom URL port out of range".to_string())?;
        if parsed == 0 {
            return Err("custom URL port must be 1..=65535".into());
        }
    }
    match scheme_lower.as_str() {
        "https" => Ok(()),
        "http" => {
            if !allow_http_localhost {
                return Err(
                    "custom URL must use https:// (set allow_http_localhost: true for http://127.0.0.1 or localhost)"
                        .into(),
                );
            }
            let h = host.to_ascii_lowercase();
            if matches!(h.as_str(), "127.0.0.1" | "localhost" | "[::1]") {
                Ok(())
            } else {
                Err("http:// is only allowed for 127.0.0.1, localhost, or [::1]".into())
            }
        }
        _ => Err("custom URL scheme must be https:// (or opt-in localhost http://)".into()),
    }
}

fn split_host_port(authority: &str) -> Result<(&str, Option<&str>), String> {
    if let Some(rest) = authority.strip_prefix('[') {
        let Some((inner, after)) = rest.split_once(']') else {
            return Err("custom URL has unclosed IPv6 bracket".into());
        };
        if inner.is_empty() {
            return Err("custom URL has empty IPv6 host".into());
        }
        let host = &authority[..inner.len() + 2];
        if after.is_empty() {
            Ok((host, None))
        } else if let Some(port) = after.strip_prefix(':') {
            Ok((host, Some(port)))
        } else {
            Err("custom URL has invalid IPv6 authority".into())
        }
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        if host.contains(':') {
            return Err("custom URL must bracket IPv6 addresses".into());
        }
        Ok((host, Some(port)))
    } else {
        Ok((authority, None))
    }
}

fn is_valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn is_forbidden_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "upgrade"
            | "te"
            | "proxy-authorization"
            | "content-type"
    )
}

fn is_valid_header_value(val: &str) -> bool {
    !val.chars().any(|c| c.is_control())
}

fn agent(timeout_secs: u64) -> ureq::Agent {
    let clamped = timeout_secs.clamp(1, MAX_TIMEOUT_SECS);
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(clamped)))
        .http_status_as_error(false)
        .max_redirects(0)
        .build();
    config.into()
}

pub fn fetch(account_id: &str, cfg: &CustomConfig) -> Result<Snapshot, FetchError> {
    let secret = if cfg.no_auth {
        None
    } else {
        let lookup_id = cfg.secret_id.as_deref().unwrap_or(account_id);
        Some(providers::lookup_keyring_secret(lookup_id)?)
    };
    fetch_with_secret(cfg, secret.as_deref())
}

/// Validate URL, method, auth header/scheme, and static headers without performing network I/O.
pub fn validate_config(cfg: &CustomConfig) -> Result<(String, String, String), String> {
    validate_url(&cfg.url, cfg.allow_http_localhost)?;
    let method = cfg
        .method
        .as_deref()
        .unwrap_or("GET")
        .trim()
        .to_ascii_uppercase();
    if method != "GET" && method != "POST" {
        return Err(format!(
            "unsupported custom HTTP method '{method}' (use GET or POST)"
        ));
    }

    let auth_header_name = cfg.auth_header.as_deref().unwrap_or("Authorization").trim();
    if !cfg.no_auth
        && (!is_valid_header_name(auth_header_name) || is_forbidden_header(auth_header_name))
    {
        return Err("invalid custom auth_header name".into());
    }
    let auth_scheme = cfg.auth_scheme.as_deref().unwrap_or("Bearer").trim();
    if !is_valid_header_value(auth_scheme) {
        return Err("invalid custom auth_scheme value".into());
    }

    for (k, v) in &cfg.headers {
        if !is_valid_header_name(k) || is_forbidden_header(k) {
            return Err(format!("invalid custom header '{k}'"));
        }
        if k.eq_ignore_ascii_case("authorization") || k.eq_ignore_ascii_case(auth_header_name) {
            return Err(
                "custom headers cannot override authorization; use GNOME Keyring via auth_header"
                    .into(),
            );
        }
        if !is_valid_header_value(v) {
            return Err(format!("invalid value for custom header '{k}'"));
        }
    }
    Ok((
        method,
        auth_header_name.to_string(),
        auth_scheme.to_string(),
    ))
}

pub(crate) fn fetch_with_secret(
    cfg: &CustomConfig,
    secret: Option<&str>,
) -> Result<Snapshot, FetchError> {
    let (method, auth_header_name, auth_scheme) =
        validate_config(cfg).map_err(FetchError::other)?;
    let auth_header_name = auth_header_name.as_str();
    let auth_scheme = auth_scheme.as_str();

    let timeout = cfg.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS);
    let ag = agent(timeout);
    let redact = |m: String| match secret {
        Some(s) => providers::redact_secret(&m, s),
        None => m,
    };

    let mut resp = if method == "POST" {
        let mut req = ag
            .post(cfg.url.trim())
            .header("Accept", "application/json")
            .header("User-Agent", util::USER_AGENT);
        if let Some(sec) = secret {
            let val = if auth_scheme.is_empty() {
                sec.to_string()
            } else {
                format!("{auth_scheme} {sec}")
            };
            req = req.header(auth_header_name, &val);
        }
        for (k, v) in &cfg.headers {
            req = req.header(k, v);
        }
        let body_bytes = match &cfg.body {
            Some(v) => serde_json::to_vec(v).map_err(|e| FetchError::other(e.to_string()))?,
            None => b"{}".to_vec(),
        };
        req.content_type("application/json")
            .send(&body_bytes)
            .map_err(|e| FetchError::other(redact(format!("network: {e}"))))?
    } else {
        let mut req = ag
            .get(cfg.url.trim())
            .header("Accept", "application/json")
            .header("User-Agent", util::USER_AGENT);
        if let Some(sec) = secret {
            let val = if auth_scheme.is_empty() {
                sec.to_string()
            } else {
                format!("{auth_scheme} {sec}")
            };
            req = req.header(auth_header_name, &val);
        }
        for (k, v) in &cfg.headers {
            req = req.header(k, v);
        }
        req.call()
            .map_err(|e| FetchError::other(redact(format!("network: {e}"))))?
    };

    let status = resp.status().as_u16();
    let v: Value = match status {
        200 => util::read_json_bounded(&mut resp, MAX_RESPONSE_BYTES)
            .map_err(|e| FetchError::other(redact(format!("unexpected custom reply: {e}"))))?,
        300..=399 => {
            return Err(FetchError::other(format!(
                "custom endpoint HTTP {status} redirect refused"
            )))
        }
        401 | 403 => return Err(FetchError::auth("API key rejected")),
        429 => {
            return Err(FetchError::rate(
                "custom endpoint is rate-limiting quota checks, retrying in 15m",
            ))
        }
        code => return Err(FetchError::other(format!("custom endpoint HTTP {code}"))),
    };
    parse(&v, &cfg.extract)
}

/// Resolve simple dot-paths with optional numeric or `[N]` array indices (e.g. `data.items[0].left`).
pub fn json_path<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = root;
    for raw_seg in path.trim().split('.') {
        if raw_seg.is_empty() {
            return None;
        }
        let seg = raw_seg;
        if let Some((key, rest)) = seg.split_once('[') {
            if !key.is_empty() {
                cur = cur.get(key)?;
            }
            let mut rem = rest;
            loop {
                let (idx_str, after) = rem.split_once(']')?;
                let idx: usize = idx_str.parse().ok()?;
                cur = cur.get(idx)?;
                if after.is_empty() {
                    break;
                }
                rem = after.strip_prefix('[')?;
            }
            continue;
        }
        if let Some(arr) = cur.as_array() {
            let idx: usize = seg.parse().ok()?;
            cur = arr.get(idx)?;
        } else {
            cur = cur.get(seg)?;
        }
    }
    Some(cur)
}

fn parse_reset(v: &Value) -> Option<i64> {
    if let Some(t) = util::num(v) {
        return Some(if t > 1e12 {
            (t / 1000.0) as i64
        } else {
            t as i64
        });
    }
    v.as_str().and_then(util::parse_iso8601)
}

pub fn parse(v: &Value, ex: &CustomExtract) -> Result<Snapshot, FetchError> {
    let pick_num = |path: &Option<String>| {
        path.as_deref()
            .and_then(|p| json_path(v, p))
            .and_then(util::num)
    };
    let pick_str = |path: &Option<String>| {
        path.as_deref()
            .and_then(|p| json_path(v, p))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };

    let used = pick_num(&ex.used);
    let limit = pick_num(&ex.limit).filter(|&l| l >= 0.0);
    let remaining = pick_num(&ex.remaining);
    let direct_pct = pick_num(&ex.used_pct);
    let balance_val = pick_num(&ex.balance);
    let currency = pick_str(&ex.currency_path)
        .or_else(|| {
            ex.currency
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "USD".into())
        .to_ascii_uppercase();
    let reset_at = ex
        .reset_at
        .as_deref()
        .and_then(|p| json_path(v, p))
        .and_then(parse_reset);
    let plan = pick_str(&ex.plan);

    let mut snap = Snapshot {
        plan,
        ..Default::default()
    };

    let computed_pct = if let Some(p) = direct_pct {
        Some(p.clamp(0.0, 100.0))
    } else if let Some(lim) = limit.filter(|&l| l > 0.0) {
        if let Some(u) = used {
            Some((u / lim * 100.0).clamp(0.0, 100.0))
        } else {
            remaining.map(|r| (((lim - r) / lim) * 100.0).clamp(0.0, 100.0))
        }
    } else {
        None
    };

    if let Some(pct) = computed_pct {
        let name = ex
            .window_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("quota")
            .to_string();
        let detail = match (remaining, used, limit) {
            (Some(r), _, Some(l)) => Some(format!("{r:.2} / {l:.2} left")),
            (None, Some(u), Some(l)) => Some(format!("{:.2} / {l:.2} left", (l - u).max(0.0))),
            _ => None,
        };
        snap.windows.push(Window {
            group: None,
            name,
            used_pct: pct,
            resets_at: reset_at,
            window_mins: ex.window_mins,
            detail,
        });
        if pct >= 100.0 {
            snap.blocked = Some("limit reached".into());
        }
    }

    if let Some(rem) = balance_val.or_else(|| {
        (ex.balance.is_none() && limit.is_some())
            .then_some(remaining)
            .flatten()
    }) {
        let bal = Balance {
            remaining: rem,
            currency,
            limit: limit.filter(|&l| l > 0.0),
            used: used.or_else(|| limit.map(|l| (l - rem).max(0.0))),
        };
        let label = bal.formatted();
        snap.perks.push(Perk {
            kind: PerkKind::Credits,
            label,
            count: None,
            expires_at: None,
            usable: Some(rem > 0.0),
            note: None,
        });
        snap.balance = Some(bal);
        if rem <= 0.0 && snap.blocked.is_none() {
            snap.blocked = Some("insufficient balance".into());
        }
    }

    if snap.windows.is_empty() && snap.balance.is_none() && snap.plan.is_none() {
        return Err(FetchError::other(
            "custom endpoint reply matched no configured extractors",
        ));
    }

    Ok(snap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_urls_strictly() {
        assert!(validate_url("https://api.example.com/quota", false).is_ok());
        assert!(validate_url("https://api.example.com:8443/v1/usage?x=1", false).is_ok());
        assert!(validate_url("http://127.0.0.1:8080/quota", true).is_ok());
        assert!(validate_url("http://localhost:3000/quota", true).is_ok());
        assert!(validate_url("http://[::1]:9000/quota", true).is_ok());

        // Plain HTTP rejected unless explicit localhost opt-in
        assert!(validate_url("http://127.0.0.1:8080/quota", false).is_err());
        assert!(validate_url("http://api.example.com/quota", true).is_err());
        // Host spoofing and credential injection rejected
        assert!(validate_url("http://localhost.evil.com/quota", true).is_err());
        assert!(validate_url("http://127.0.0.1.nip.io/quota", true).is_err());
        assert!(validate_url("http://127.0.0.1@evil.com/quota", true).is_err());
        assert!(validate_url("https://user:pass@api.example.com/quota", false).is_err());
        assert!(validate_url("file:///etc/passwd", true).is_err());
        assert!(validate_url("https://api.example.com:0/quota", false).is_err());
        assert!(validate_url("https://api.example.com/bad url", false).is_err());
    }

    #[test]
    fn resolves_dot_and_index_paths() {
        let v: Value = serde_json::from_str(
            r#"{"data":{"items":[{"remaining":25,"limit":100}],"balance":"14.20","plan":"pro"}}"#,
        )
        .unwrap();
        assert_eq!(
            json_path(&v, "data.items[0].remaining").and_then(util::num),
            Some(25.0)
        );
        assert_eq!(
            json_path(&v, "data.items.0.limit").and_then(util::num),
            Some(100.0)
        );
        assert_eq!(
            json_path(&v, "data.balance").and_then(util::num),
            Some(14.2)
        );
        assert_eq!(
            json_path(&v, "data.plan").and_then(Value::as_str),
            Some("pro")
        );
        assert!(json_path(&v, "data.items[5].remaining").is_none());
        assert!(json_path(&v, "data..plan").is_none());
    }

    #[test]
    fn parses_percentage_and_balance_extractors() {
        let v: Value = serde_json::from_str(
            r#"{"tier":"team","quota":{"used":30,"limit":120,"reset":"2026-12-25T00:00:00Z"},"wallet":{"left":"42.75","cur":"EUR"}}"#,
        )
        .unwrap();
        let ex = CustomExtract {
            used: Some("quota.used".into()),
            limit: Some("quota.limit".into()),
            balance: Some("wallet.left".into()),
            currency_path: Some("wallet.cur".into()),
            reset_at: Some("quota.reset".into()),
            plan: Some("tier".into()),
            window_name: Some("month".into()),
            ..Default::default()
        };
        let s = parse(&v, &ex).unwrap();
        assert_eq!(s.plan.as_deref(), Some("team"));
        assert_eq!(s.window("month").unwrap().used_pct, 25.0);
        assert_eq!(s.headroom(), Some(75.0));
        assert_eq!(s.balance.as_ref().unwrap().formatted(), "€42.75 left");
        assert!(s.windows[0].resets_at.is_some());
    }

    #[test]
    fn guards_non_finite_and_empty_extract() {
        let v: Value = serde_json::from_str(r#"{"used":"NaN","limit":0,"bal":"inf"}"#).unwrap();
        let ex = CustomExtract {
            used: Some("used".into()),
            limit: Some("limit".into()),
            balance: Some("bal".into()),
            ..Default::default()
        };
        assert!(parse(&v, &ex).is_err());
    }
}
