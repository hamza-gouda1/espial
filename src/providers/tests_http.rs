// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! Deterministic local-TCP mock-HTTP tests for API providers.

use super::custom::{self, CustomConfig, CustomExtract};
use super::{deepseek, kimi, openrouter};
use crate::state::{ErrKind, PerkKind};
use crate::util;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

const IO_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_MOCK_HEADER_BYTES: usize = 64 * 1024;
const MAX_MOCK_REQUEST_BYTES: usize = 1024 * 1024;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl RecordedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        let target = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| *k == target)
            .map(|(_, v)| v.as_str())
    }
}

struct MockResponse {
    status: u16,
    reason: &'static str,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl MockResponse {
    fn json(status: u16, reason: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            reason,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    fn ok_json(body: impl Into<Vec<u8>>) -> Self {
        Self::json(200, "OK", body)
    }

    fn redirect(location: String) -> Self {
        Self {
            status: 302,
            reason: "Found",
            headers: vec![("Location".into(), location)],
            body: Vec::new(),
        }
    }
}

enum MockAction {
    Respond(MockResponse),
    Close,
}

struct MockServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<Vec<RecordedRequest>>>,
}

impl MockServer {
    fn spawn<F>(handler: F) -> Self
    where
        F: Fn(&RecordedRequest) -> MockAction + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback listener");
        let addr = listener.local_addr().expect("listener local_addr");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            let mut recorded = Vec::new();
            for incoming in listener.incoming() {
                if stop_bg.load(Ordering::Acquire) {
                    break;
                }
                let Ok(mut stream) = incoming else {
                    break;
                };
                if stop_bg.load(Ordering::Acquire) {
                    break;
                }
                let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
                let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                let Some(req) = read_http_request(&mut stream) else {
                    continue;
                };
                let action = handler(&req);
                recorded.push(req);
                match action {
                    MockAction::Respond(resp) => write_http_response(&mut stream, &resp),
                    MockAction::Close => drop(stream),
                }
            }
            recorded
        });

        Self {
            addr,
            stop,
            handle: Some(handle),
        }
    }

    fn spawn_single(resp: MockResponse) -> Self {
        let status = resp.status;
        let reason = resp.reason;
        let headers = resp.headers;
        let body = resp.body;
        Self::spawn(move |_| {
            MockAction::Respond(MockResponse {
                status,
                reason,
                headers: headers.clone(),
                body: body.clone(),
            })
        })
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    fn finish(mut self) -> Vec<RecordedRequest> {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_secs(1));
        self.handle
            .take()
            .map(|h| h.join().expect("mock server thread panicked"))
            .unwrap_or_default()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            self.stop.store(true, Ordering::Release);
            let _ = TcpStream::connect_timeout(&self.addr, Duration::from_secs(1));
            let _ = handle.join();
        }
    }
}

fn read_http_request(stream: &mut TcpStream) -> Option<RecordedRequest> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() >= MAX_MOCK_HEADER_BYTES {
            return None;
        }
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };

    let head_str = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head_str.split("\r\n");
    let req_line = lines.next()?;
    let mut req_parts = req_line.split_whitespace();
    let method = req_parts.next()?.to_string();
    let path = req_parts.next()?.to_string();

    let mut headers = Vec::new();
    let mut content_len: usize = 0;
    for line in lines {
        if let Some((name, val)) = line.split_once(':') {
            let lower = name.trim().to_ascii_lowercase();
            let trimmed = val.trim().to_string();
            if lower == "content-length" {
                content_len = trimmed.parse::<usize>().ok()?;
            }
            headers.push((lower, trimmed));
        }
    }

    if content_len > MAX_MOCK_REQUEST_BYTES {
        return None;
    }
    let body_start = header_end + 4;
    let mut body_bytes = buf[body_start..].to_vec();
    while body_bytes.len() < content_len {
        let remaining = content_len - body_bytes.len();
        let to_read = remaining.min(chunk.len());
        let n = stream.read(&mut chunk[..to_read]).ok()?;
        if n == 0 {
            break;
        }
        body_bytes.extend_from_slice(&chunk[..n]);
    }
    body_bytes.truncate(content_len);

    Some(RecordedRequest {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body_bytes).into_owned(),
    })
}

fn write_http_response(stream: &mut TcpStream, resp: &MockResponse) {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        resp.status,
        resp.reason,
        resp.body.len()
    );
    let has_content_type = resp
        .headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
    if !has_content_type {
        head.push_str("Content-Type: application/json\r\n");
    }
    for (k, v) in &resp.headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    if stream.write_all(head.as_bytes()).is_ok() {
        let _ = stream.write_all(&resp.body);
    }
    let _ = stream.flush();
}

fn closed_local_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let port = listener.local_addr().expect("ephemeral local_addr").port();
    drop(listener);
    port
}

fn base_custom_config(url: String) -> CustomConfig {
    CustomConfig {
        url,
        allow_http_localhost: true,
        timeout_secs: Some(5),
        extract: CustomExtract {
            used_pct: Some("used_pct".into()),
            ..Default::default()
        },
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// OpenRouter
// ---------------------------------------------------------------------------

#[test]
fn openrouter_limited_key_and_management_credits() {
    let secret = "or-limited-secret-key";

    // Standard limited key without /credits lookup
    let key_only = MockServer::spawn_single(MockResponse::ok_json(
        r#"{"data":{"label":"work","disabled":false,"limit":100.0,"limit_remaining":74.5,"limit_reset":"monthly","usage":25.5,"usage_daily":1.25,"usage_weekly":10.0,"usage_monthly":25.5,"is_free_tier":false,"is_management_key":false}}"#,
    ));
    let snap = openrouter::fetch_at(&key_only.url("/api/v1/key"), None, secret).unwrap();
    let reqs = key_only.finish();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].path, "/api/v1/key");
    assert_eq!(
        reqs[0].header("authorization"),
        Some("Bearer or-limited-secret-key")
    );
    assert_eq!(snap.plan.as_deref(), Some("payg"));
    assert_eq!(snap.blocked, None);
    assert_eq!(snap.window("month").unwrap().left(), 74.5);
    assert_eq!(snap.balance.as_ref().unwrap().remaining, 74.5);
    assert_eq!(snap.perks[0].kind, PerkKind::Credits);
    assert!(snap.perks[0].note.as_deref().unwrap().contains("day $1.25"));

    // Management key triggers optional /credits lookup and merges account balance
    let with_credits = MockServer::spawn(|req| match req.path.as_str() {
        "/api/v1/key" => MockAction::Respond(MockResponse::ok_json(
            r#"{"data":{"disabled":false,"limit":100.0,"limit_remaining":74.5,"limit_reset":"monthly","usage":25.5,"usage_daily":1.25,"is_free_tier":false,"is_management_key":true}}"#,
        )),
        "/api/v1/credits" => MockAction::Respond(MockResponse::ok_json(
            r#"{"data":{"total_credits":200.0,"total_usage":45.0}}"#,
        )),
        _ => MockAction::Respond(MockResponse::json(404, "Not Found", r#"{"error":"nope"}"#)),
    });
    let snap = openrouter::fetch_at(
        &with_credits.url("/api/v1/key"),
        Some(&with_credits.url("/api/v1/credits")),
        secret,
    )
    .unwrap();
    let reqs = with_credits.finish();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].path, "/api/v1/key");
    assert_eq!(reqs[1].path, "/api/v1/credits");
    for req in &reqs {
        assert_eq!(
            req.header("authorization"),
            Some("Bearer or-limited-secret-key")
        );
    }
    assert_eq!(snap.window("month").unwrap().left(), 74.5);
    let bal = snap.balance.as_ref().unwrap();
    assert_eq!(bal.remaining, 155.0);
    assert_eq!(bal.limit, Some(200.0));
    assert_eq!(bal.used, Some(45.0));
    assert_eq!(bal.currency, "USD");
    assert!(snap.perks[0]
        .note
        .as_deref()
        .unwrap()
        .contains("$45.00 used of $200.00 purchased"));
}

#[test]
fn openrouter_unlimited_key_ignores_credits_403() {
    let server = MockServer::spawn(|req| match req.path.as_str() {
        "/api/v1/key" => MockAction::Respond(MockResponse::ok_json(
            r#"{"data":{"disabled":false,"limit":null,"limit_remaining":null,"usage":4.2,"usage_daily":0.75,"is_free_tier":true,"is_management_key":false}}"#,
        )),
        "/api/v1/credits" => MockAction::Respond(MockResponse::json(
            403,
            "Forbidden",
            r#"{"error":"management key required"}"#,
        )),
        _ => MockAction::Respond(MockResponse::json(404, "Not Found", r#"{"error":"nope"}"#)),
    });
    let snap = openrouter::fetch_at(
        &server.url("/api/v1/key"),
        Some(&server.url("/api/v1/credits")),
        "or-free-key",
    )
    .unwrap();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].path, "/api/v1/key");
    assert_eq!(reqs[1].path, "/api/v1/credits");
    assert_eq!(snap.plan.as_deref(), Some("free"));
    assert!(snap.balance.is_none());
    assert!(snap.windows.is_empty());
    assert!(snap.perks[0].note.as_deref().unwrap().contains("day $0.75"));
}

#[test]
fn openrouter_auth_errors_return_auth_kind() {
    let secret = "or-secret-auth-err";
    for (status, reason) in [(401, "Unauthorized"), (403, "Forbidden")] {
        let server = MockServer::spawn_single(MockResponse::json(
            status,
            reason,
            format!(r#"{{"error":"rejected {secret}"}}"#),
        ));
        let err = openrouter::fetch_at(&server.url("/api/v1/key"), None, secret).unwrap_err();
        let reqs = server.finish();
        assert_eq!(reqs.len(), 1);
        assert_eq!(err.kind, ErrKind::Auth);
        assert!(!err.msg.contains(secret));
    }
}

#[test]
fn openrouter_rate_limit_returns_rate_limited() {
    let server = MockServer::spawn_single(MockResponse::json(
        429,
        "Too Many Requests",
        r#"{"error":"slow down"}"#,
    ));
    let err = openrouter::fetch_at(&server.url("/api/v1/key"), None, "or-rl-key").unwrap_err();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 1);
    assert_eq!(err.kind, ErrKind::RateLimited);
    assert!(err.msg.contains("rate-limiting"));
}

#[test]
fn openrouter_malformed_json_returns_other() {
    let secret = "or-malformed-secret";
    let server = MockServer::spawn_single(MockResponse::ok_json(format!("{{bad json {secret}")));
    let err = openrouter::fetch_at(&server.url("/api/v1/key"), None, secret).unwrap_err();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 1);
    assert_eq!(err.kind, ErrKind::Other);
    assert!(err.msg.contains("unexpected OpenRouter reply"));
    assert!(!err.msg.contains(secret));
}

#[test]
fn openrouter_non_finite_values_are_ignored() {
    let server = MockServer::spawn(|req| match req.path.as_str() {
        "/api/v1/key" => MockAction::Respond(MockResponse::ok_json(
            r#"{"data":{"disabled":false,"limit":"NaN","limit_remaining":"inf","usage":"-inf","usage_daily":"NaN","is_free_tier":false,"is_management_key":false}}"#,
        )),
        "/api/v1/credits" => MockAction::Respond(MockResponse::ok_json(
            r#"{"data":{"total_credits":"inf","total_usage":"NaN"}}"#,
        )),
        _ => MockAction::Respond(MockResponse::json(404, "Not Found", "{}")),
    });
    let snap = openrouter::fetch_at(
        &server.url("/api/v1/key"),
        Some(&server.url("/api/v1/credits")),
        "or-nan-key",
    )
    .unwrap();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 2);
    assert!(snap.balance.is_none());
    assert!(snap.windows.is_empty());
    assert!(snap.perks.is_empty());
}

#[test]
fn openrouter_never_echoes_secret_in_errors() {
    let secret = "or-super-secret-token-42";
    let cases = [
        MockResponse::json(500, "Internal Server Error", format!("boom {secret}")),
        MockResponse::ok_json(format!(r#"{{"error":"bad key {secret}"}}"#)),
        MockResponse::ok_json(format!("not-json-{secret}")),
    ];
    for resp in cases {
        let server = MockServer::spawn_single(resp);
        let err = openrouter::fetch_at(&server.url("/api/v1/key"), None, secret).unwrap_err();
        let reqs = server.finish();
        assert_eq!(reqs.len(), 1);
        assert_eq!(err.kind, ErrKind::Other);
        assert!(!err.msg.contains(secret), "secret leaked in: {}", err.msg);
    }
}

// ---------------------------------------------------------------------------
// DeepSeek
// ---------------------------------------------------------------------------

#[test]
fn deepseek_multi_currency_string_balances() {
    let server = MockServer::spawn_single(MockResponse::ok_json(
        r#"{"is_available":true,"balance_infos":[{"currency":"CNY","total_balance":"110.00","granted_balance":"10.00","topped_up_balance":"100.00"},{"currency":"USD","total_balance":"12.50","granted_balance":"0.00","topped_up_balance":"12.50"}]}"#,
    ));
    let snap = deepseek::fetch_at(&server.url("/user/balance"), "ds-secret-key").unwrap();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].path, "/user/balance");
    assert_eq!(
        reqs[0].header("authorization"),
        Some("Bearer ds-secret-key")
    );
    assert_eq!(reqs[0].header("accept"), Some("application/json"));
    assert!(reqs[0]
        .header("user-agent")
        .is_some_and(|ua| ua.starts_with("espial/")));
    assert_eq!(snap.plan.as_deref(), Some("api"));
    assert_eq!(snap.blocked, None);
    let bal = snap.balance.as_ref().unwrap();
    assert_eq!(bal.currency, "USD");
    assert_eq!(bal.remaining, 12.5);
    assert_eq!(bal.formatted(), "$12.50 left");
    assert_eq!(snap.perks.len(), 2);
    assert_eq!(snap.perks[0].kind, PerkKind::Credits);
    let cny_note = snap.perks[0].note.as_deref().unwrap();
    assert!(cny_note.contains("granted 10.00 CNY"));
    assert!(cny_note.contains("topped up 100.00 CNY"));
}

#[test]
fn deepseek_401_returns_auth_kind() {
    let secret = "ds-auth-secret";
    let server = MockServer::spawn_single(MockResponse::json(
        401,
        "Unauthorized",
        format!(r#"{{"error":"invalid {secret}"}}"#),
    ));
    let err = deepseek::fetch_at(&server.url("/user/balance"), secret).unwrap_err();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 1);
    assert_eq!(err.kind, ErrKind::Auth);
    assert!(!err.msg.contains(secret));
}

#[test]
fn deepseek_402_returns_insufficient_balance() {
    let server = MockServer::spawn_single(MockResponse::json(
        402,
        "Payment Required",
        r#"{"error":"insufficient balance"}"#,
    ));
    let err = deepseek::fetch_at(&server.url("/user/balance"), "ds-empty-key").unwrap_err();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 1);
    assert_eq!(err.kind, ErrKind::Other);
    assert!(err.msg.contains("insufficient balance"));
}

#[test]
fn deepseek_429_returns_rate_limited() {
    let server = MockServer::spawn_single(MockResponse::json(
        429,
        "Too Many Requests",
        r#"{"error":"rate limited"}"#,
    ));
    let err = deepseek::fetch_at(&server.url("/user/balance"), "ds-rl-key").unwrap_err();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 1);
    assert_eq!(err.kind, ErrKind::RateLimited);
}

#[test]
fn deepseek_malformed_json_returns_other() {
    let server = MockServer::spawn_single(MockResponse::ok_json(b"{truncated"));
    let err = deepseek::fetch_at(&server.url("/user/balance"), "ds-bad-json").unwrap_err();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 1);
    assert_eq!(err.kind, ErrKind::Other);
    assert!(err.msg.contains("unexpected DeepSeek reply"));
}

// ---------------------------------------------------------------------------
// Kimi
// ---------------------------------------------------------------------------

#[test]
fn kimi_usd_and_cny_balances() {
    let body = r#"{"code":0,"status":true,"scode":"0x0","data":{"available_balance":49.58894,"voucher_balance":46.58893,"cash_balance":3.00001}}"#;
    let cases = [
        ("USD", "kimi-global-key", "$49.59 left", "USD"),
        ("CNY", "kimi-cn-key", "¥49.59 left", "CNY"),
    ];
    for (currency, secret, expected_label, expected_cur) in cases {
        let server = MockServer::spawn_single(MockResponse::ok_json(body));
        let snap = kimi::fetch_at(&server.url("/v1/users/me/balance"), currency, secret).unwrap();
        let reqs = server.finish();
        assert_eq!(reqs.len(), 1);
        assert_eq!(
            reqs[0].header("authorization"),
            Some(format!("Bearer {secret}").as_str())
        );
        let bal = snap.balance.as_ref().unwrap();
        assert_eq!(bal.currency, expected_cur);
        assert_eq!(bal.formatted(), expected_label);
        assert_eq!(snap.blocked, None);
        assert_eq!(snap.perks[0].kind, PerkKind::Credits);
        let note = snap.perks[0].note.as_deref().unwrap();
        assert!(note.contains(&format!("cash 3.00 {expected_cur}")));
        assert!(note.contains(&format!("voucher 46.59 {expected_cur}")));
    }
}

#[test]
fn kimi_401_returns_auth_kind() {
    let secret = "kimi-auth-secret";
    let server = MockServer::spawn_single(MockResponse::json(
        401,
        "Unauthorized",
        format!(r#"{{"error":"bad {secret}"}}"#),
    ));
    let err = kimi::fetch_at(&server.url("/v1/users/me/balance"), "USD", secret).unwrap_err();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 1);
    assert_eq!(err.kind, ErrKind::Auth);
    assert!(!err.msg.contains(secret));
}

#[test]
fn kimi_429_returns_rate_limited() {
    let server = MockServer::spawn_single(MockResponse::json(
        429,
        "Too Many Requests",
        r#"{"error":"rate limited"}"#,
    ));
    let err = kimi::fetch_at(&server.url("/v1/users/me/balance"), "USD", "kimi-rl").unwrap_err();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 1);
    assert_eq!(err.kind, ErrKind::RateLimited);
}

#[test]
fn kimi_api_error_envelope_returns_other() {
    let server = MockServer::spawn_single(MockResponse::ok_json(
        r#"{"code":400,"status":false,"message":"bad request"}"#,
    ));
    let err = kimi::fetch_at(&server.url("/v1/users/me/balance"), "USD", "kimi-err").unwrap_err();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 1);
    assert_eq!(err.kind, ErrKind::Other);
    assert!(err.msg.contains("bad request"));
}

// ---------------------------------------------------------------------------
// Custom
// ---------------------------------------------------------------------------

#[test]
fn custom_get_bearer_and_dot_index_extractors() {
    let secret = "custom-bearer-secret";
    let server = MockServer::spawn_single(MockResponse::ok_json(
        r#"{"meta":{"tier":"team"},"quotas":[{"used":30,"limit":120,"reset":"2026-12-25T00:00:00Z"}],"wallet":{"left":"42.75","cur":"EUR"}}"#,
    ));
    let cfg = CustomConfig {
        url: server.url("/quota"),
        allow_http_localhost: true,
        timeout_secs: Some(5),
        extract: CustomExtract {
            used: Some("quotas[0].used".into()),
            limit: Some("quotas.0.limit".into()),
            balance: Some("wallet.left".into()),
            currency_path: Some("wallet.cur".into()),
            reset_at: Some("quotas[0].reset".into()),
            plan: Some("meta.tier".into()),
            window_name: Some("month".into()),
            window_mins: Some(43_200),
            ..Default::default()
        },
        ..Default::default()
    };
    let snap = custom::fetch_with_secret(&cfg, Some(secret)).unwrap();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].method, "GET");
    assert_eq!(reqs[0].path, "/quota");
    assert_eq!(
        reqs[0].header("authorization"),
        Some("Bearer custom-bearer-secret")
    );
    assert_eq!(snap.plan.as_deref(), Some("team"));
    let win = snap.window("month").unwrap();
    assert_eq!(win.used_pct, 25.0);
    assert_eq!(win.window_mins, Some(43_200));
    assert_eq!(win.detail.as_deref(), Some("90.00 / 120.00 left"));
    assert_eq!(win.resets_at, util::parse_iso8601("2026-12-25T00:00:00Z"));
    let bal = snap.balance.as_ref().unwrap();
    assert_eq!(bal.currency, "EUR");
    assert_eq!(bal.remaining, 42.75);
    assert_eq!(bal.formatted(), "€42.75 left");
}

#[test]
fn custom_post_json_body_with_raw_custom_auth_header() {
    let secret = "raw-custom-key";
    let payload = json!({"scope": "monthly", "include_credits": true});
    let server = MockServer::spawn_single(MockResponse::ok_json(
        r#"{"used":10,"limit":40,"remaining":30}"#,
    ));
    let cfg = CustomConfig {
        url: server.url("/usage"),
        method: Some("POST".into()),
        body: Some(payload.clone()),
        auth_header: Some("x-api-key".into()),
        auth_scheme: Some(String::new()),
        allow_http_localhost: true,
        timeout_secs: Some(5),
        extract: CustomExtract {
            used: Some("used".into()),
            limit: Some("limit".into()),
            remaining: Some("remaining".into()),
            currency: Some("usd".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    let snap = custom::fetch_with_secret(&cfg, Some(secret)).unwrap();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].method, "POST");
    assert_eq!(reqs[0].path, "/usage");
    assert_eq!(reqs[0].header("x-api-key"), Some("raw-custom-key"));
    assert!(reqs[0].header("authorization").is_none());
    assert!(reqs[0]
        .header("content-type")
        .is_some_and(|ct| ct.starts_with("application/json")));
    let received: Value = serde_json::from_str(&reqs[0].body).unwrap();
    assert_eq!(received, payload);
    assert_eq!(snap.window("quota").unwrap().used_pct, 25.0);
    assert_eq!(snap.balance.as_ref().unwrap().remaining, 30.0);
    assert_eq!(snap.balance.as_ref().unwrap().currency, "USD");
}

#[test]
fn custom_no_auth_omits_authorization_header() {
    let server = MockServer::spawn_single(MockResponse::ok_json(r#"{"used_pct":12.5}"#));
    let mut cfg = base_custom_config(server.url("/public"));
    cfg.no_auth = true;
    let snap = custom::fetch_with_secret(&cfg, None).unwrap();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0].header("authorization").is_none());
    assert_eq!(snap.window("quota").unwrap().used_pct, 12.5);
}

#[test]
fn custom_redirect_refused_without_contacting_target() {
    let secret = "custom-redirect-secret";
    let target = TcpListener::bind("127.0.0.1:0").expect("bind redirect target");
    target
        .set_nonblocking(true)
        .expect("set target nonblocking");
    let target_addr = target.local_addr().expect("target local_addr");

    let primary = MockServer::spawn_single(MockResponse::redirect(format!(
        "http://{target_addr}/steal"
    )));
    let cfg = base_custom_config(primary.url("/start"));
    let err = custom::fetch_with_secret(&cfg, Some(secret)).unwrap_err();
    let reqs = primary.finish();
    assert_eq!(reqs.len(), 1);
    assert_eq!(err.kind, ErrKind::Other);
    assert!(err.msg.contains("redirect refused"));
    assert!(!err.msg.contains(secret));
    assert!(
        matches!(target.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
        "redirect target listener must receive zero connections"
    );
}

#[test]
fn custom_auth_errors_return_auth_kind() {
    let secret = "custom-auth-secret";
    for (status, reason) in [(401, "Unauthorized"), (403, "Forbidden")] {
        let server = MockServer::spawn_single(MockResponse::json(
            status,
            reason,
            format!(r#"{{"error":"denied {secret}"}}"#),
        ));
        let cfg = base_custom_config(server.url("/quota"));
        let err = custom::fetch_with_secret(&cfg, Some(secret)).unwrap_err();
        let reqs = server.finish();
        assert_eq!(reqs.len(), 1);
        assert_eq!(err.kind, ErrKind::Auth);
        assert!(!err.msg.contains(secret));
    }
}

#[test]
fn custom_429_returns_rate_limited() {
    let server = MockServer::spawn_single(MockResponse::json(
        429,
        "Too Many Requests",
        r#"{"error":"slow down"}"#,
    ));
    let cfg = base_custom_config(server.url("/quota"));
    let err = custom::fetch_with_secret(&cfg, Some("custom-rl-key")).unwrap_err();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 1);
    assert_eq!(err.kind, ErrKind::RateLimited);
}

#[test]
fn custom_oversized_response_rejected() {
    let mut big_body = Vec::with_capacity(MAX_RESPONSE_BYTES + 128);
    big_body.extend_from_slice(br#"{"used_pct":10,"pad":""#);
    big_body.resize(MAX_RESPONSE_BYTES + 64, b'x');
    big_body.extend_from_slice(br#""}"#);
    assert!(big_body.len() > MAX_RESPONSE_BYTES);

    let server = MockServer::spawn_single(MockResponse::ok_json(big_body));
    let cfg = base_custom_config(server.url("/huge"));
    let err = custom::fetch_with_secret(&cfg, Some("custom-big-key")).unwrap_err();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 1);
    assert_eq!(err.kind, ErrKind::Other);
    assert!(err.msg.contains("byte limit"));
}

#[test]
fn custom_malformed_json_returns_other() {
    let secret = "custom-malformed-secret";
    let server = MockServer::spawn_single(MockResponse::ok_json(format!("not json {secret}")));
    let cfg = base_custom_config(server.url("/bad"));
    let err = custom::fetch_with_secret(&cfg, Some(secret)).unwrap_err();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 1);
    assert_eq!(err.kind, ErrKind::Other);
    assert!(err.msg.contains("unexpected custom reply"));
    assert!(!err.msg.contains(secret));
}

#[test]
fn custom_non_finite_percentages_return_other() {
    let server = MockServer::spawn_single(MockResponse::ok_json(
        r#"{"used_pct":"NaN","used":"inf","limit":0,"bal":"-inf"}"#,
    ));
    let cfg = CustomConfig {
        url: server.url("/nan"),
        allow_http_localhost: true,
        timeout_secs: Some(5),
        extract: CustomExtract {
            used_pct: Some("used_pct".into()),
            used: Some("used".into()),
            limit: Some("limit".into()),
            balance: Some("bal".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    let err = custom::fetch_with_secret(&cfg, Some("custom-nan-key")).unwrap_err();
    let reqs = server.finish();
    assert_eq!(reqs.len(), 1);
    assert_eq!(err.kind, ErrKind::Other);
    assert!(err.msg.contains("matched no configured extractors"));
}

#[test]
fn custom_network_failure_and_invalid_headers_do_not_leak_secret() {
    let secret = "custom-leak-guard-9988";

    // Network failure (connection refused) with secret present in URL
    let closed_port = closed_local_port();
    let cfg_refused = base_custom_config(format!("http://127.0.0.1:{closed_port}/t/{secret}"));
    let err = custom::fetch_with_secret(&cfg_refused, Some(secret)).unwrap_err();
    assert_eq!(err.kind, ErrKind::Other);
    assert!(!err.msg.contains(secret), "secret leaked in: {}", err.msg);

    // Abrupt server disconnect with secret present in query string
    let drop_server = MockServer::spawn(|_| MockAction::Close);
    let cfg_drop = base_custom_config(drop_server.url(&format!("/drop?k={secret}")));
    let err = custom::fetch_with_secret(&cfg_drop, Some(secret)).unwrap_err();
    let _reqs = drop_server.finish();
    assert_eq!(err.kind, ErrKind::Other);
    assert!(!err.msg.contains(secret), "secret leaked in: {}", err.msg);

    // Invalid auth_header name containing secret
    let mut cfg_hdr = base_custom_config("http://127.0.0.1:9/unused".into());
    cfg_hdr.auth_header = Some(format!("Bad Header {secret}"));
    let err = custom::fetch_with_secret(&cfg_hdr, Some(secret)).unwrap_err();
    assert_eq!(err.kind, ErrKind::Other);
    assert!(!err.msg.contains(secret));

    // Invalid auth_scheme containing control char and secret
    let mut cfg_scheme = base_custom_config("http://127.0.0.1:9/unused".into());
    cfg_scheme.auth_scheme = Some(format!("Bearer\r\n{secret}"));
    let err = custom::fetch_with_secret(&cfg_scheme, Some(secret)).unwrap_err();
    assert_eq!(err.kind, ErrKind::Other);
    assert!(!err.msg.contains(secret));

    // Invalid custom header value containing control char and secret
    let mut cfg_val = base_custom_config("http://127.0.0.1:9/unused".into());
    cfg_val.headers = BTreeMap::from([("X-Test".into(), format!("ok\r\n{secret}"))]);
    let err = custom::fetch_with_secret(&cfg_val, Some(secret)).unwrap_err();
    assert_eq!(err.kind, ErrKind::Other);
    assert!(!err.msg.contains(secret));

    // Custom header trying to override Authorization with secret
    let mut cfg_override = base_custom_config("http://127.0.0.1:9/unused".into());
    cfg_override.headers = BTreeMap::from([("Authorization".into(), format!("Bearer {secret}"))]);
    let err = custom::fetch_with_secret(&cfg_override, Some(secret)).unwrap_err();
    assert_eq!(err.kind, ErrKind::Other);
    assert!(!err.msg.contains(secret));

    // Secret itself containing CRLF is rejected without sending a request or echoing secret
    let live = MockServer::spawn_single(MockResponse::ok_json(r#"{"used_pct":1}"#));
    let crlf_secret = format!("prefix\r\n{secret}");
    let cfg_crlf = base_custom_config(live.url("/quota"));
    let err = custom::fetch_with_secret(&cfg_crlf, Some(&crlf_secret)).unwrap_err();
    let reqs = live.finish();
    assert!(reqs.is_empty());
    assert_eq!(err.kind, ErrKind::Other);
    assert!(!err.msg.contains(secret), "secret leaked in: {}", err.msg);
    assert!(
        !err.msg.contains(&crlf_secret),
        "secret leaked in: {}",
        err.msg
    );
}
