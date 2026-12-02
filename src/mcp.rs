// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only stdio MCP (Model Context Protocol, JSON-RPC 2.0) server for AI agents.

use crate::config::{Config, Provider};
use crate::display::{self, AccountView};
use crate::poll;
use crate::state::{PerkKind, Snapshot, State};
use crate::util;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, VecDeque};
use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const MAX_REQUEST_BYTES: usize = 65_536;
const MAX_HISTORY_BYTES: u64 = 2 * 1024 * 1024;
const MAX_CALLS_PER_MINUTE: usize = 60;
pub const MIN_LIVE_COOLDOWN_SECS: u64 = 30;
pub const DEFAULT_LIVE_COOLDOWN_SECS: u64 = 60;

const SUPPORTED_PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";

const ERR_PARSE: i64 = -32700;
const ERR_INVALID_REQUEST: i64 = -32600;
const ERR_METHOD_NOT_FOUND: i64 = -32601;
const ERR_INVALID_PARAMS: i64 = -32602;
const ERR_NOT_INITIALIZED: i64 = -32002;
const ERR_RATE_LIMITED: i64 = -32000;

#[derive(Clone, Debug)]
pub struct Options {
    pub allow_live: bool,
    pub live_cooldown_secs: u64,
    pub audit_log: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            allow_live: false,
            live_cooldown_secs: DEFAULT_LIVE_COOLDOWN_SECS,
            audit_log: true,
        }
    }
}

pub fn print_config() {
    let installed = util::home().join(".local/bin/espial");
    let cmd = if installed.is_file() {
        installed.display().to_string()
    } else {
        std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "espial".to_string())
    };
    let snippet = json!({
        "mcpServers": {
            "espial": {
                "command": cmd,
                "args": ["mcp"]
            }
        }
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&snippet).unwrap_or_default()
    );
    println!("\n# Cache-only by default. To allow cooldown-guarded live polling from agents, use:");
    println!("#   \"args\": [\"mcp\", \"--allow-live\", \"--live-cooldown\", \"60\"]");
}

pub fn serve(opts: Options) -> Result<(), String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = io::BufWriter::new(stdout.lock());
    serve_io(&mut reader, &mut writer, opts)
}

fn serve_io<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    opts: Options,
) -> Result<(), String> {
    let mut server = Server::new(opts);
    loop {
        match read_bounded_line(reader, MAX_REQUEST_BYTES) {
            Ok(None) => break,
            Ok(Some(line)) => {
                if line.trim().is_empty() {
                    continue;
                }
                if let Some(resp) = server.handle_raw_line(&line, util::now()) {
                    write_json_line(writer, &resp).map_err(|e| e.to_string())?;
                }
            }
            Err(LineReadError::TooLong) => {
                let resp = jsonrpc_error(
                    Value::Null,
                    ERR_INVALID_REQUEST,
                    &format!("request exceeds {MAX_REQUEST_BYTES} byte limit"),
                );
                write_json_line(writer, &resp).map_err(|e| e.to_string())?;
            }
            Err(LineReadError::Io(e)) => return Err(format!("reading stdin: {e}")),
        }
    }
    Ok(())
}

#[derive(Debug)]
enum LineReadError {
    TooLong,
    Io(io::Error),
}

/// Read a single LF-delimited UTF-8 line without ever buffering more than `max_bytes` in memory.
/// If a line exceeds `max_bytes`, drain the remainder of that line until `\n` (or EOF) and return `TooLong`.
fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<String>, LineReadError> {
    let mut buf = Vec::new();
    let mut too_long = false;
    loop {
        let avail = reader.fill_buf().map_err(LineReadError::Io)?;
        if avail.is_empty() {
            if too_long {
                return Err(LineReadError::TooLong);
            }
            if buf.is_empty() {
                return Ok(None);
            }
            return String::from_utf8(buf).map(Some).map_err(|_| {
                LineReadError::Io(io::Error::new(io::ErrorKind::InvalidData, "utf8"))
            });
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            if !too_long {
                if buf.len() + pos > max_bytes {
                    too_long = true;
                } else {
                    buf.extend_from_slice(&avail[..pos]);
                }
            }
            reader.consume(pos + 1);
            if too_long {
                return Err(LineReadError::TooLong);
            }
            if buf.ends_with(b"\r") {
                buf.pop();
            }
            return String::from_utf8(buf).map(Some).map_err(|_| {
                LineReadError::Io(io::Error::new(io::ErrorKind::InvalidData, "utf8"))
            });
        }
        if !too_long {
            if buf.len() + avail.len() > max_bytes {
                too_long = true;
                buf.clear();
            } else {
                buf.extend_from_slice(avail);
            }
        }
        let n = avail.len();
        reader.consume(n);
    }
}

fn write_json_line<W: Write>(writer: &mut W, value: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *writer, value).map_err(io::Error::other)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

struct RateLimiter {
    calls: VecDeque<i64>,
    max_per_min: usize,
}

impl RateLimiter {
    fn new(max_per_min: usize) -> Self {
        Self {
            calls: VecDeque::new(),
            max_per_min,
        }
    }

    fn allow(&mut self, now: i64) -> bool {
        while let Some(&oldest) = self.calls.front() {
            if now - oldest >= 60 {
                self.calls.pop_front();
            } else {
                break;
            }
        }
        if self.calls.len() >= self.max_per_min {
            return false;
        }
        self.calls.push_back(now);
        true
    }
}

struct Server {
    opts: Options,
    initialized: bool,
    last_live_poll_at: Option<i64>,
    limiter: RateLimiter,
}

impl Server {
    fn new(mut opts: Options) -> Self {
        opts.live_cooldown_secs = opts.live_cooldown_secs.max(MIN_LIVE_COOLDOWN_SECS);
        Self {
            opts,
            initialized: false,
            last_live_poll_at: None,
            limiter: RateLimiter::new(MAX_CALLS_PER_MINUTE),
        }
    }

    fn handle_raw_line(&mut self, line: &str, now: i64) -> Option<Value> {
        let req: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => return Some(jsonrpc_error(Value::Null, ERR_PARSE, "invalid JSON")),
        };
        self.handle_message(req, now)
    }

    fn handle_message(&mut self, msg: Value, now: i64) -> Option<Value> {
        let Some(obj) = msg.as_object() else {
            return Some(jsonrpc_error(
                Value::Null,
                ERR_INVALID_REQUEST,
                "JSON-RPC message must be an object",
            ));
        };
        let id = obj.get("id").cloned();
        let is_notification = id.is_none();

        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return id.map(|req_id| {
                jsonrpc_error(req_id, ERR_INVALID_REQUEST, "jsonrpc must be \"2.0\"")
            });
        }
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            return id
                .map(|req_id| jsonrpc_error(req_id, ERR_INVALID_REQUEST, "missing method string"));
        };

        if is_notification {
            return None;
        }
        let req_id = id.expect("checked above");
        let params = obj.get("params").cloned().unwrap_or(Value::Null);

        if !self.initialized && method != "initialize" && method != "ping" {
            return Some(jsonrpc_error(
                req_id,
                ERR_NOT_INITIALIZED,
                "server not initialized",
            ));
        }

        let resp = match method {
            "initialize" => self.handle_initialize(req_id, &params),
            "ping" => jsonrpc_ok(req_id, json!({})),
            "tools/list" => jsonrpc_ok(
                req_id,
                json!({ "tools": tool_definitions(self.opts.allow_live) }),
            ),
            "tools/call" => {
                if !self.limiter.allow(now) {
                    self.write_audit(now, "tools/call", "rate_limit", "denied");
                    return Some(jsonrpc_error(
                        req_id,
                        ERR_RATE_LIMITED,
                        "rate limit exceeded; retry shortly",
                    ));
                }
                self.handle_tools_call(req_id, &params, now)
            }
            "resources/list" => jsonrpc_ok(req_id, json!({ "resources": resource_definitions() })),
            "resources/read" => {
                if !self.limiter.allow(now) {
                    self.write_audit(now, "resources/read", "rate_limit", "denied");
                    return Some(jsonrpc_error(
                        req_id,
                        ERR_RATE_LIMITED,
                        "rate limit exceeded; retry shortly",
                    ));
                }
                self.handle_resources_read(req_id, &params, now)
            }
            _ => jsonrpc_error(
                req_id,
                ERR_METHOD_NOT_FOUND,
                &format!("method not found: {}", sanitize_text(method, 64)),
            ),
        };
        Some(resp)
    }

    fn handle_initialize(&mut self, id: Value, params: &Value) -> Value {
        let requested = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_PROTOCOL_VERSION);
        let negotiated = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
            requested
        } else {
            DEFAULT_PROTOCOL_VERSION
        };
        self.initialized = true;
        jsonrpc_ok(
            id,
            json!({
                "protocolVersion": negotiated,
                "capabilities": {
                    "tools": { "listChanged": false },
                    "resources": { "subscribe": false, "listChanged": false }
                },
                "serverInfo": {
                    "name": "espial",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        )
    }

    fn handle_tools_call(&mut self, id: Value, params: &Value, now: i64) -> Value {
        let Some(p) = params.as_object() else {
            return jsonrpc_error(id, ERR_INVALID_PARAMS, "params must be an object");
        };
        let Some(name) = p.get("name").and_then(Value::as_str) else {
            return jsonrpc_error(id, ERR_INVALID_PARAMS, "missing tool name");
        };
        let args = match p.get("arguments") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(m)) => m.clone(),
            Some(_) => return jsonrpc_error(id, ERR_INVALID_PARAMS, "arguments must be an object"),
        };

        let result = match name {
            "get_quota" => self.tool_get_quota(&args, now),
            "recommend_account" => self.tool_recommend_account(&args, now),
            "get_alerts" => self.tool_get_alerts(&args, now),
            "get_quota_history" => self.tool_get_quota_history(&args, now),
            _ => {
                self.write_audit(now, "tools/call", name, "unknown_tool");
                return jsonrpc_error(
                    id,
                    ERR_INVALID_PARAMS,
                    &format!("unknown tool: {}", sanitize_text(name, 64)),
                );
            }
        };

        match result {
            Ok(Outcome::Ok(payload)) => {
                self.write_audit(now, "tools/call", name, "ok");
                let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
                jsonrpc_ok(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": text }],
                        "structuredContent": payload,
                        "isError": false
                    }),
                )
            }
            Ok(Outcome::ToolError(msg)) => {
                self.write_audit(now, "tools/call", name, "tool_error");
                jsonrpc_ok(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": msg }],
                        "isError": true
                    }),
                )
            }
            Err(InvalidParam(msg)) => {
                self.write_audit(now, "tools/call", name, "invalid_params");
                jsonrpc_error(id, ERR_INVALID_PARAMS, &msg)
            }
        }
    }

    fn handle_resources_read(&mut self, id: Value, params: &Value, now: i64) -> Value {
        let Some(uri) = params.get("uri").and_then(Value::as_str) else {
            return jsonrpc_error(id, ERR_INVALID_PARAMS, "missing resource uri");
        };
        let cfg = match Config::load() {
            Ok(c) => c,
            Err(e) => {
                self.write_audit(now, "resources/read", uri, "config_error");
                return jsonrpc_error(id, -32603, &sanitize_error(&e));
            }
        };
        let st = State::load();
        let data = match uri {
            "espial://quota/current" => {
                self.write_audit(now, "resources/read", uri, "ok");
                build_quota_payload(
                    &cfg,
                    &st,
                    None,
                    None,
                    false,
                    "cache",
                    None,
                    self.opts.allow_live,
                    now,
                )
            }
            "espial://alerts" => {
                self.write_audit(now, "resources/read", uri, "ok");
                build_alerts_payload(&cfg, &st, 15.0, 24, false, now)
            }
            _ => {
                self.write_audit(now, "resources/read", uri, "unknown_uri");
                return jsonrpc_error(
                    id,
                    ERR_INVALID_PARAMS,
                    &format!("unknown resource uri: {}", sanitize_text(uri, 80)),
                );
            }
        };
        let text = serde_json::to_string_pretty(&data).unwrap_or_else(|_| "{}".to_string());
        jsonrpc_ok(
            id,
            json!({
                "contents": [{
                    "uri": uri,
                    "mimeType": "application/json",
                    "text": text
                }]
            }),
        )
    }

    fn tool_get_quota(
        &mut self,
        args: &Map<String, Value>,
        now: i64,
    ) -> Result<Outcome, InvalidParam> {
        reject_unknown_keys(args, &["provider", "account_id", "include_hidden", "live"])?;
        let provider = opt_provider(args, "provider")?;
        let account_id = opt_account_id(args, "account_id")?;
        let include_hidden = opt_bool(args, "include_hidden")?.unwrap_or(false);
        let live = opt_bool(args, "live")?.unwrap_or(false);

        if live && !self.opts.allow_live {
            return Ok(Outcome::ToolError(
                "live polling is disabled; restart the MCP server with `espial mcp --allow-live` to enable cooldown-guarded refreshes".into(),
            ));
        }

        let cfg = Config::load().map_err(|e| InvalidParam(sanitize_error(&e)))?;
        let mut st = State::load();
        let mut source = "cache";
        let mut cooldown_remaining: Option<i64> = None;

        if live {
            let cooldown = self.opts.live_cooldown_secs as i64;
            if let Some(last) = self.last_live_poll_at {
                let elapsed = now - last;
                if elapsed >= 0 && elapsed < cooldown {
                    source = "cache_cooldown";
                    cooldown_remaining = Some(cooldown - elapsed);
                }
            }
            if source != "cache_cooldown" {
                match poll::poll(&cfg, false, account_id.as_deref()) {
                    Ok(fresh) => {
                        st = fresh;
                        self.last_live_poll_at = Some(now);
                        source = "live";
                    }
                    Err(e) => {
                        return Ok(Outcome::ToolError(format!(
                            "live refresh failed: {}",
                            sanitize_error(&e)
                        )));
                    }
                }
            }
        }

        let payload = build_quota_payload(
            &cfg,
            &st,
            provider,
            account_id.as_deref(),
            include_hidden,
            source,
            cooldown_remaining,
            self.opts.allow_live,
            now,
        );
        Ok(Outcome::Ok(payload))
    }

    fn tool_recommend_account(
        &self,
        args: &Map<String, Value>,
        now: i64,
    ) -> Result<Outcome, InvalidParam> {
        reject_unknown_keys(args, &["provider", "min_headroom_pct", "include_offline"])?;
        let provider = opt_provider(args, "provider")?;
        let min_headroom = opt_f64_range(args, "min_headroom_pct", 0.0, 100.0)?.unwrap_or(15.0);
        let include_offline = opt_bool(args, "include_offline")?.unwrap_or(true);

        let cfg = Config::load().map_err(|e| InvalidParam(sanitize_error(&e)))?;
        let st = State::load();
        Ok(Outcome::Ok(build_recommend_payload(
            &cfg,
            &st,
            provider,
            min_headroom,
            include_offline,
            now,
        )))
    }

    fn tool_get_alerts(
        &self,
        args: &Map<String, Value>,
        now: i64,
    ) -> Result<Outcome, InvalidParam> {
        reject_unknown_keys(
            args,
            &[
                "low_threshold_pct",
                "expiring_within_hours",
                "include_hidden",
            ],
        )?;
        let low_threshold = opt_f64_range(args, "low_threshold_pct", 1.0, 50.0)?.unwrap_or(15.0);
        let expiring_hours = opt_i64_range(args, "expiring_within_hours", 1, 168)?.unwrap_or(24);
        let include_hidden = opt_bool(args, "include_hidden")?.unwrap_or(false);

        let cfg = Config::load().map_err(|e| InvalidParam(sanitize_error(&e)))?;
        let st = State::load();
        Ok(Outcome::Ok(build_alerts_payload(
            &cfg,
            &st,
            low_threshold,
            expiring_hours,
            include_hidden,
            now,
        )))
    }

    fn tool_get_quota_history(
        &self,
        args: &Map<String, Value>,
        now: i64,
    ) -> Result<Outcome, InvalidParam> {
        reject_unknown_keys(args, &["account_id", "provider", "hours", "limit"])?;
        let account_id = opt_account_id(args, "account_id")?;
        let provider = opt_provider(args, "provider")?;
        let hours = opt_i64_range(args, "hours", 1, 168)?.unwrap_or(24);
        let limit = opt_i64_range(args, "limit", 1, 200)?.unwrap_or(50) as usize;

        let cfg = Config::load().map_err(|e| InvalidParam(sanitize_error(&e)))?;
        let history_path = util::data_dir().join("history.jsonl");
        Ok(Outcome::Ok(build_history_payload(
            &cfg,
            &history_path,
            account_id.as_deref(),
            provider,
            hours,
            limit,
            now,
        )))
    }

    fn write_audit(&self, ts: i64, method: &str, target: &str, outcome: &str) {
        if !self.opts.audit_log {
            return;
        }
        let dir = util::data_dir();
        if util::mkdir_private(&dir).is_err() {
            return;
        }
        let entry = json!({
            "ts": ts,
            "method": sanitize_text(method, 32),
            "target": sanitize_text(target, 64),
            "outcome": sanitize_text(outcome, 32),
        });
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(dir.join("mcp-audit.jsonl"))
        {
            let _ = writeln!(f, "{entry}");
        }
    }
}

enum Outcome {
    Ok(Value),
    ToolError(String),
}

struct InvalidParam(String);

fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

fn tool_definitions(allow_live: bool) -> Value {
    let ro = json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    });
    let quota_annotations = json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": !allow_live,
        "openWorldHint": allow_live
    });
    json!([
        {
            "name": "get_quota",
            "description": "Read cached AI subscription quota snapshots across Codex, Antigravity, Claude, and Z.ai accounts (with refill projection and perks). Cache-only unless server started with --allow-live.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "provider": {
                        "type": "string",
                        "enum": ["codex", "antigravity", "claude", "zai"],
                        "description": "Filter by provider"
                    },
                    "account_id": {
                        "type": "string",
                        "pattern": "^[A-Za-z0-9._-]{1,64}$",
                        "description": "Filter by specific account ID"
                    },
                    "include_hidden": {
                        "type": "boolean",
                        "description": "Include accounts marked hidden (default false)"
                    },
                    "live": {
                        "type": "boolean",
                        "description": "Request a live refresh (requires --allow-live on server)"
                    }
                }
            },
            "annotations": quota_annotations
        },
        {
            "name": "recommend_account",
            "description": "Rank usable visible accounts by remaining headroom and indicate when switching from the active app login is beneficial.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "provider": {
                        "type": "string",
                        "enum": ["codex", "antigravity", "claude", "zai"],
                        "description": "Limit recommendation to one provider"
                    },
                    "min_headroom_pct": {
                        "type": "number",
                        "minimum": 0.0,
                        "maximum": 100.0,
                        "description": "Minimum headroom percentage required for recommendation (default 15)"
                    },
                    "include_offline": {
                        "type": "boolean",
                        "description": "Include last-seen offline accounts such as inactive Antigravity accounts (default true)"
                    }
                }
            },
            "annotations": ro
        },
        {
            "name": "get_alerts",
            "description": "Return actionable quota alerts: exhausted accounts, low headroom, expired logins, expiring free resets, fetch errors, or stale cache.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "low_threshold_pct": {
                        "type": "number",
                        "minimum": 1.0,
                        "maximum": 50.0,
                        "description": "Low quota warning threshold percentage (default 15)"
                    },
                    "expiring_within_hours": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 168,
                        "description": "Warn about usable free resets expiring within N hours (default 24)"
                    },
                    "include_hidden": {
                        "type": "boolean",
                        "description": "Include hidden accounts (default false)"
                    }
                }
            },
            "annotations": ro
        },
        {
            "name": "get_quota_history",
            "description": "Inspect recent quota deltas and burn-rate projections from Espial's local history log.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "account_id": {
                        "type": "string",
                        "pattern": "^[A-Za-z0-9._-]{1,64}$",
                        "description": "Filter by account ID"
                    },
                    "provider": {
                        "type": "string",
                        "enum": ["codex", "antigravity", "claude", "zai"],
                        "description": "Filter by provider"
                    },
                    "hours": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 168,
                        "description": "Lookback window in hours (default 24, max 168)"
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "description": "Maximum number of recent events to return (default 50, max 200)"
                    }
                }
            },
            "annotations": ro
        }
    ])
}

fn resource_definitions() -> Value {
    json!([
        {
            "uri": "espial://quota/current",
            "name": "Current Quota",
            "description": "Sanitized cached quota snapshot across all visible accounts.",
            "mimeType": "application/json"
        },
        {
            "uri": "espial://alerts",
            "name": "Quota Alerts",
            "description": "Current actionable quota, auth, and expiring-reset alerts.",
            "mimeType": "application/json"
        }
    ])
}

#[allow(clippy::too_many_arguments)]
fn build_quota_payload(
    cfg: &Config,
    st: &State,
    provider: Option<Provider>,
    account_id: Option<&str>,
    include_hidden: bool,
    source: &str,
    cooldown_remaining_secs: Option<i64>,
    live_enabled: bool,
    now: i64,
) -> Value {
    let views = display::account_views(cfg, st, include_hidden, now);
    let accounts: Vec<Value> = views
        .into_iter()
        .filter(|v| provider.is_none_or(|p| v.acc.provider == p))
        .filter(|v| account_id.is_none_or(|id| v.acc.id == id))
        .map(|v| sanitize_account_view(&v, now))
        .collect();

    let stale_secs = st.newest_attempt().map(|ts| (now - ts).max(0));

    let mut obj = Map::new();
    obj.insert("generated_at".into(), json!(now));
    obj.insert("source".into(), json!(source));
    obj.insert("live_enabled".into(), json!(live_enabled));
    if let Some(rem) = cooldown_remaining_secs {
        obj.insert("cooldown_remaining_secs".into(), json!(rem));
    }
    if let Some(stale) = stale_secs {
        obj.insert("stale_secs".into(), json!(stale));
    }
    obj.insert(
        "hidden_count".into(),
        json!(display::hidden_account_count(cfg, st)),
    );
    obj.insert("accounts".into(), Value::Array(accounts));
    Value::Object(obj)
}

fn sanitize_account_view(v: &AccountView<'_>, now: i64) -> Value {
    let snap = v.snap.as_ref();
    let windows: Vec<Value> = snap
        .map(|s| {
            s.windows
                .iter()
                .map(|w| {
                    json!({
                        "group": w.group.as_deref().map(|g| sanitize_text(g, 40)),
                        "name": sanitize_text(&w.name, 40),
                        "used_pct": w.used_pct,
                        "left_pct": w.left(),
                        "resets_at": w.resets_at,
                        "resets_in_secs": w.resets_at.map(|t| (t - now).max(0)),
                        "window_mins": w.window_mins,
                        "detail": w.detail.as_deref().map(|d| sanitize_text(d, 160)),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let perks: Vec<Value> = snap
        .map(|s| {
            s.perks
                .iter()
                .map(|p| {
                    json!({
                        "kind": p.kind,
                        "label": sanitize_text(&p.label, 80),
                        "count": p.count,
                        "expires_at": p.expires_at,
                        "usable": p.usable,
                        "note": p.note.as_deref().map(|n| sanitize_text(n, 160)),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let updated_at = v.st.and_then(|s| s.last_ok_at);
    json!({
        "id": v.acc.id,
        "provider": v.acc.provider.name(),
        "label": sanitize_text(&v.acc.label, 80),
        "shared": v.acc.shared,
        "hidden": v.acc.hidden,
        "in_app": v.in_app,
        "offline": v.offline,
        "usable": v.usable,
        "plan": snap.and_then(|s| s.plan.as_deref()).map(|p| sanitize_text(p, 40)),
        "blocked": snap.and_then(|s| s.blocked.as_deref()).map(|b| sanitize_text(b, 160)),
        "headroom_pct": snap.and_then(Snapshot::headroom),
        "windows": windows,
        "perks": perks,
        "updated_at": updated_at,
        "age_secs": updated_at.map(|t| (now - t).max(0)),
        "offline_reason": v.st.and_then(|s| s.offline.as_deref()).map(|o| sanitize_text(o, 160)),
        "error": v.st.and_then(|s| s.error.as_deref()).map(sanitize_error),
    })
}

fn build_recommend_payload(
    cfg: &Config,
    st: &State,
    provider: Option<Provider>,
    min_headroom_pct: f64,
    include_offline: bool,
    now: i64,
) -> Value {
    let views = display::account_views(cfg, st, false, now);

    struct Candidate<'a> {
        view: &'a AccountView<'a>,
        headroom: f64,
        usable_resets: i64,
    }

    let mut all_usable: Vec<Candidate<'_>> = views
        .iter()
        .filter(|v| v.usable)
        .filter(|v| provider.is_none_or(|p| v.acc.provider == p))
        .filter(|v| include_offline || !v.offline)
        .filter_map(|v| {
            let snap = v.snap.as_ref()?;
            let headroom = snap.headroom()?;
            let usable_resets: i64 = snap
                .perks
                .iter()
                .filter(|p| p.kind == PerkKind::Reset && p.usable != Some(false))
                .map(|p| p.count.unwrap_or(1).max(1))
                .sum();
            Some(Candidate {
                view: v,
                headroom,
                usable_resets,
            })
        })
        .collect();

    all_usable.sort_by(|a, b| {
        b.headroom
            .total_cmp(&a.headroom)
            .then_with(|| (!b.view.offline).cmp(&(!a.view.offline)))
            .then_with(|| b.usable_resets.cmp(&a.usable_resets))
            .then_with(|| b.view.in_app.cmp(&a.view.in_app))
            .then_with(|| a.view.acc.id.cmp(&b.view.acc.id))
    });

    let qualified: Vec<&Candidate<'_>> = all_usable
        .iter()
        .filter(|c| c.headroom >= min_headroom_pct)
        .collect();

    let recommended_cand = qualified.first().copied();
    let switch_suggested = recommended_cand.is_some_and(|best| {
        let same_provider_in_app = views
            .iter()
            .find(|v| v.acc.provider == best.view.acc.provider && v.in_app);
        match same_provider_in_app {
            Some(cur) if cur.acc.id != best.view.acc.id => {
                let cur_headroom = cur
                    .snap
                    .as_ref()
                    .and_then(Snapshot::headroom)
                    .filter(|_| cur.usable)
                    .unwrap_or(0.0);
                best.headroom >= cur_headroom + 10.0
            }
            _ => false,
        }
    });

    let candidate_json = |c: &Candidate<'_>| {
        json!({
            "id": c.view.acc.id,
            "provider": c.view.acc.provider.name(),
            "label": sanitize_text(&c.view.acc.label, 80),
            "headroom_pct": c.headroom,
            "in_app": c.view.in_app,
            "offline": c.view.offline,
            "usable_resets": c.usable_resets,
            "plan": c.view.snap.as_ref().and_then(|s| s.plan.as_deref()).map(|p| sanitize_text(p, 40)),
        })
    };

    json!({
        "generated_at": now,
        "min_headroom_pct": min_headroom_pct,
        "recommended": recommended_cand.map(candidate_json),
        "switch_suggested": switch_suggested,
        "candidates": qualified.into_iter().map(candidate_json).collect::<Vec<_>>(),
    })
}

fn build_alerts_payload(
    cfg: &Config,
    st: &State,
    low_threshold_pct: f64,
    expiring_within_hours: i64,
    include_hidden: bool,
    now: i64,
) -> Value {
    let views = display::account_views(cfg, st, include_hidden, now);
    let mut alerts: Vec<Value> = Vec::new();
    let expiring_secs = expiring_within_hours * 3600;

    for v in &views {
        let label = sanitize_text(&v.acc.label, 80);
        let provider = v.acc.provider.name();

        if let Some(err) = v.st.and_then(|s| s.error.as_deref()) {
            let auth = err.contains("espial login")
                || err.contains("not signed in")
                || err.contains("login expired");
            let kind = if auth { "auth_expired" } else { "fetch_error" };
            let severity = if auth { "critical" } else { "warning" };
            alerts.push(json!({
                "severity": severity,
                "kind": kind,
                "account_id": v.acc.id,
                "provider": provider,
                "label": label,
                "message": sanitize_error(err),
            }));
        }

        if let Some(snap) = &v.snap {
            if let Some(blocked) = &snap.blocked {
                alerts.push(json!({
                    "severity": "critical",
                    "kind": "exhausted",
                    "account_id": v.acc.id,
                    "provider": provider,
                    "label": label,
                    "message": sanitize_text(blocked, 160),
                }));
            } else if let Some(h) = snap.headroom() {
                if h <= 0.0 {
                    alerts.push(json!({
                        "severity": "critical",
                        "kind": "exhausted",
                        "account_id": v.acc.id,
                        "provider": provider,
                        "label": label,
                        "message": "quota exhausted (0% headroom)",
                    }));
                } else if h < low_threshold_pct {
                    alerts.push(json!({
                        "severity": "warning",
                        "kind": "low_quota",
                        "account_id": v.acc.id,
                        "provider": provider,
                        "label": label,
                        "message": format!("low headroom ({h:.0}% remaining)"),
                    }));
                }
            }

            for perk in &snap.perks {
                if perk.kind == PerkKind::Reset && perk.usable != Some(false) {
                    if let Some(exp) = perk.expires_at {
                        let rem = exp - now;
                        if rem > 0 && rem <= expiring_secs {
                            alerts.push(json!({
                                "severity": "warning",
                                "kind": "expiring_reset",
                                "account_id": v.acc.id,
                                "provider": provider,
                                "label": label,
                                "expires_in_secs": rem,
                                "message": format!(
                                    "{} expires in {}",
                                    sanitize_text(&perk.label, 80),
                                    util::fmt_dur(rem)
                                ),
                            }));
                        }
                    }
                }
            }
        }
    }

    let stale_limit = (cfg.interval_secs as i64 * 3).max(900);
    if !views.is_empty() {
        let is_stale = st.newest_attempt().is_none_or(|ts| now - ts > stale_limit);
        if is_stale {
            alerts.push(json!({
                "severity": "info",
                "kind": "stale_cache",
                "message": "cached quota data is stale; run `espial -l` or start `espial.service`",
            }));
        }
    }

    json!({
        "generated_at": now,
        "alert_count": alerts.len(),
        "alerts": alerts,
    })
}

fn read_bounded_history_lines(path: &Path, max_bytes: u64) -> (Vec<String>, bool) {
    let Ok(mut file) = OpenOptions::new().read(true).open(path) else {
        return (Vec::new(), false);
    };
    let Ok(meta) = file.metadata() else {
        return (Vec::new(), false);
    };
    let len = meta.len();
    let truncated = len > max_bytes;
    if truncated && file.seek(SeekFrom::Start(len - max_bytes)).is_err() {
        return (Vec::new(), false);
    }

    let mut raw = Vec::new();
    if file.read_to_end(&mut raw).is_err() {
        return (Vec::new(), truncated);
    }
    let text = String::from_utf8_lossy(&raw);
    let mut lines = text.lines();
    if truncated {
        // Drop partial first line after mid-file seek.
        let _ = lines.next();
    }
    (lines.map(ToString::to_string).collect(), truncated)
}

fn build_history_payload(
    cfg: &Config,
    history_path: &Path,
    account_id: Option<&str>,
    provider: Option<Provider>,
    hours: i64,
    limit: usize,
    now: i64,
) -> Value {
    let (lines, truncated) = read_bounded_history_lines(history_path, MAX_HISTORY_BYTES);
    let cutoff = now - hours * 3600;

    #[derive(Clone)]
    struct Sample {
        ts: i64,
        used_pct: f64,
    }

    let mut filtered_events: Vec<Value> = Vec::new();
    let mut series: BTreeMap<(String, Option<String>, String), Vec<Sample>> = BTreeMap::new();

    for line in lines {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(ts) = v.get("ts").and_then(Value::as_i64) else {
            continue;
        };
        if ts < cutoff || ts > now + 60 {
            continue;
        }
        let Some(id) = v.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !is_valid_account_id(id) {
            continue;
        }
        if account_id.is_some_and(|want| id != want) {
            continue;
        }
        let acc_provider = cfg.find(id).map(|a| a.provider);
        if provider.is_some_and(|want| acc_provider != Some(want)) {
            continue;
        }

        let windows: Vec<Value> = v
            .get("windows")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|w| {
                        let name = w.get("name").and_then(Value::as_str)?;
                        let used = w.get("used_pct").and_then(Value::as_f64)?;
                        if !used.is_finite() {
                            return None;
                        }
                        let group = w
                            .get("group")
                            .and_then(Value::as_str)
                            .map(|g| sanitize_text(g, 40));
                        let clean_name = sanitize_text(name, 40);
                        series
                            .entry((id.to_string(), group.clone(), clean_name.clone()))
                            .or_default()
                            .push(Sample { ts, used_pct: used });
                        Some(json!({
                            "group": group,
                            "name": clean_name,
                            "used_pct": used,
                            "resets_at": w.get("resets_at").and_then(Value::as_i64),
                        }))
                    })
                    .collect()
            })
            .unwrap_or_default();

        filtered_events.push(json!({
            "ts": ts,
            "id": id,
            "provider": acc_provider.map(Provider::name),
            "plan": v.get("plan").and_then(Value::as_str).map(|p| sanitize_text(p, 40)),
            "blocked": v.get("blocked").and_then(Value::as_str).map(|b| sanitize_text(b, 160)),
            "windows": windows,
        }));
    }

    let event_count = filtered_events.len();
    let start = event_count.saturating_sub(limit);
    let recent_events = filtered_events[start..].to_vec();

    let summaries: Vec<Value> = series
        .into_iter()
        .map(|((id, group, window), mut pts)| {
            pts.sort_by_key(|p| p.ts);
            let first = &pts[0];
            let last = &pts[pts.len() - 1];
            let dt = last.ts - first.ts;
            let delta = last.used_pct - first.used_pct;
            let burn_per_hour = if dt >= 300 && delta > 0.0 {
                Some((delta / (dt as f64 / 3600.0) * 10.0).round() / 10.0)
            } else {
                None
            };
            let est_hours_empty = burn_per_hour.and_then(|rate| {
                let left = (100.0 - last.used_pct).max(0.0);
                (rate > 0.0).then(|| (left / rate * 10.0).round() / 10.0)
            });
            json!({
                "account_id": id,
                "group": group,
                "window": window,
                "samples": pts.len(),
                "first_ts": first.ts,
                "last_ts": last.ts,
                "first_used_pct": first.used_pct,
                "last_used_pct": last.used_pct,
                "delta_used_pct": (delta * 10.0).round() / 10.0,
                "burn_pct_per_hour": burn_per_hour,
                "estimated_hours_until_empty": est_hours_empty,
            })
        })
        .collect();

    json!({
        "generated_at": now,
        "hours": hours,
        "truncated": truncated,
        "event_count": event_count,
        "summaries": summaries,
        "events": recent_events,
    })
}

fn reject_unknown_keys(args: &Map<String, Value>, allowed: &[&str]) -> Result<(), InvalidParam> {
    for k in args.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(InvalidParam(format!(
                "unknown argument '{}'",
                sanitize_text(k, 40)
            )));
        }
    }
    Ok(())
}

fn is_valid_account_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn opt_provider(args: &Map<String, Value>, key: &str) -> Result<Option<Provider>, InvalidParam> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => match s.as_str() {
            "codex" => Ok(Some(Provider::Codex)),
            "antigravity" => Ok(Some(Provider::Antigravity)),
            "claude" => Ok(Some(Provider::Claude)),
            "zai" => Ok(Some(Provider::Zai)),
            _ => Err(InvalidParam(format!(
                "invalid {key}: expected codex, antigravity, claude, or zai"
            ))),
        },
        _ => Err(InvalidParam(format!("{key} must be a string"))),
    }
}

fn opt_account_id(args: &Map<String, Value>, key: &str) -> Result<Option<String>, InvalidParam> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if is_valid_account_id(s) => Ok(Some(s.clone())),
        Some(Value::String(_)) => Err(InvalidParam(format!(
            "{key} must be 1..=64 ASCII characters matching [A-Za-z0-9._-]"
        ))),
        _ => Err(InvalidParam(format!("{key} must be a string"))),
    }
}

fn opt_bool(args: &Map<String, Value>, key: &str) -> Result<Option<bool>, InvalidParam> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        _ => Err(InvalidParam(format!("{key} must be a boolean"))),
    }
}

fn opt_f64_range(
    args: &Map<String, Value>,
    key: &str,
    min: f64,
    max: f64,
) -> Result<Option<f64>, InvalidParam> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let Some(n) = v.as_f64() else {
                return Err(InvalidParam(format!("{key} must be a number")));
            };
            if !n.is_finite() || n < min || n > max {
                return Err(InvalidParam(format!(
                    "{key} must be between {min} and {max}"
                )));
            }
            Ok(Some(n))
        }
    }
}

fn opt_i64_range(
    args: &Map<String, Value>,
    key: &str,
    min: i64,
    max: i64,
) -> Result<Option<i64>, InvalidParam> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let Some(n) = v.as_i64() else {
                return Err(InvalidParam(format!("{key} must be an integer")));
            };
            if n < min || n > max {
                return Err(InvalidParam(format!(
                    "{key} must be between {min} and {max}"
                )));
            }
            Ok(Some(n))
        }
    }
}

/// Strip ANSI CSI escapes and ASCII control chars, then redact secret/PII/home-path substrings.
pub fn sanitize_text(input: &str, max_chars: usize) -> String {
    let clean = strip_ansi_and_controls(input);
    let mut out = Vec::new();
    for raw_tok in clean.split_whitespace() {
        if out
            .last()
            .is_some_and(|prev: &String| prev.eq_ignore_ascii_case("bearer"))
        {
            out.pop();
            out.push("[redacted]".to_string());
            continue;
        }
        out.push(sanitize_token(raw_tok));
    }
    let joined = out.join(" ");
    truncate_chars(&joined, max_chars)
}

pub fn sanitize_error(input: &str) -> String {
    sanitize_text(input, 160)
}

fn strip_ansi_and_controls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            continue;
        }
        if c.is_control() {
            if matches!(c, '\n' | '\r' | '\t') {
                out.push(' ');
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn sanitize_token(tok: &str) -> String {
    let lower = tok.to_ascii_lowercase();
    if lower.starts_with("sk-") && tok.len() > 8 {
        return "[redacted]".into();
    }
    if tok.starts_with("eyJ") && tok.matches('.').count() >= 2 && tok.len() > 20 {
        return "[redacted]".into();
    }
    if looks_like_email(tok) {
        return "[redacted-email]".into();
    }
    if let Some(redacted_path) = redact_home_path(tok) {
        return redacted_path;
    }
    tok.to_string()
}

fn looks_like_email(tok: &str) -> bool {
    let trimmed = tok
        .trim_matches(|c: char| matches!(c, ',' | ';' | '.' | '"' | '\'' | '(' | ')' | '<' | '>'));
    let Some((user, domain)) = trimmed.split_once('@') else {
        return false;
    };
    !user.is_empty()
        && !user.contains('/')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
}

fn redact_home_path(tok: &str) -> Option<String> {
    if tok.contains("/accounts/") && tok.starts_with('/') {
        return Some("[path]".into());
    }
    let home = util::home();
    let home_str = home.to_string_lossy();
    if !home_str.is_empty() && home_str != "/" {
        if let Some(rest) = tok.strip_prefix(home_str.as_ref()) {
            if rest.is_empty() || rest.starts_with('/') {
                return Some(if rest.is_empty() {
                    "~".into()
                } else {
                    format!("~{rest}")
                });
            }
        }
    }
    if let Some(after_home) = tok.strip_prefix("/home/") {
        if let Some((_, rest)) = after_home.split_once('/') {
            return Some(format!("~/{rest}"));
        }
        return Some("~".into());
    }
    None
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Account;
    use crate::state::{AccountState, Perk, Window};
    use std::io::Cursor;

    fn sample_cfg_state(now: i64) -> (Config, State) {
        let mut cfg = Config {
            interval_secs: 300,
            ..Default::default()
        };
        cfg.accounts.push(Account {
            id: "codex-a".into(),
            provider: Provider::Codex,
            label: "Codex A".into(),
            home: Some("~/.local/share/espial/accounts/codex-a".into()),
            shared: true,
            email: None,
            hidden: false,
        });
        cfg.accounts.push(Account {
            id: "codex-b".into(),
            provider: Provider::Codex,
            label: "Codex B".into(),
            home: Some("~/.local/share/espial/accounts/codex-b".into()),
            shared: false,
            email: None,
            hidden: false,
        });
        cfg.accounts.push(Account {
            id: "claude-hidden".into(),
            provider: Provider::Claude,
            label: "Claude Hidden".into(),
            home: Some("~/.local/share/espial/accounts/claude-hidden".into()),
            shared: false,
            email: None,
            hidden: true,
        });

        let mut st = State::default();
        st.accounts.insert(
            "codex-a".into(),
            AccountState {
                last_ok: Some(Snapshot {
                    plan: Some("plus".into()),
                    email: Some("alice@example.com".into()),
                    account_key: Some("acct-1".into()),
                    windows: vec![
                        Window {
                            name: "5h".into(),
                            used_pct: 80.0,
                            resets_at: Some(now + 3600),
                            window_mins: Some(300),
                            ..Default::default()
                        },
                        Window {
                            name: "week".into(),
                            used_pct: 40.0,
                            resets_at: Some(now + 86_400),
                            window_mins: Some(10_080),
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                }),
                last_ok_at: Some(now - 60),
                last_attempt_at: Some(now - 60),
                ..Default::default()
            },
        );
        st.accounts.insert(
            "codex-b".into(),
            AccountState {
                last_ok: Some(Snapshot {
                    plan: Some("plus".into()),
                    windows: vec![Window {
                        name: "5h".into(),
                        used_pct: 10.0,
                        resets_at: Some(now + 7200),
                        window_mins: Some(300),
                        ..Default::default()
                    }],
                    perks: vec![Perk {
                        kind: PerkKind::Reset,
                        label: "1 reset credit".into(),
                        count: Some(1),
                        expires_at: Some(now + 3600),
                        usable: Some(true),
                        note: None,
                    }],
                    ..Default::default()
                }),
                last_ok_at: Some(now - 30),
                last_attempt_at: Some(now - 30),
                ..Default::default()
            },
        );
        st.accounts.insert(
            "claude-hidden".into(),
            AccountState {
                last_ok: Some(Snapshot {
                    windows: vec![Window {
                        name: "week".into(),
                        used_pct: 100.0,
                        resets_at: Some(now + 10_000),
                        ..Default::default()
                    }],
                    blocked: Some("limit reached".into()),
                    ..Default::default()
                }),
                last_ok_at: Some(now - 120),
                last_attempt_at: Some(now - 120),
                error: Some("login expired: run `espial login claude-hidden`".into()),
                ..Default::default()
            },
        );

        (cfg, st)
    }

    #[test]
    fn handshake_and_lifecycle_guards() {
        let mut srv = Server::new(Options {
            audit_log: false,
            ..Default::default()
        });
        let pre = srv
            .handle_raw_line(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#, 1000)
            .unwrap();
        assert_eq!(pre["error"]["code"], ERR_NOT_INITIALIZED);

        let ping = srv
            .handle_raw_line(r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#, 1000)
            .unwrap();
        assert_eq!(ping["result"], json!({}));

        let init = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":3,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
                1000,
            )
            .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "espial");

        assert!(srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                1000
            )
            .is_none());

        let tools = srv
            .handle_raw_line(r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#, 1000)
            .unwrap();
        let list = tools["result"]["tools"].as_array().unwrap();
        assert_eq!(list.len(), 4);
        for t in list {
            assert_eq!(t["annotations"]["readOnlyHint"], true);
            assert_eq!(t["inputSchema"]["additionalProperties"], false);
        }

        let bad_json = srv.handle_raw_line("{not json", 1000).unwrap();
        assert_eq!(bad_json["error"]["code"], ERR_PARSE);

        let unknown = srv
            .handle_raw_line(r#"{"jsonrpc":"2.0","id":5,"method":"tools/nope"}"#, 1000)
            .unwrap();
        assert_eq!(unknown["error"]["code"], ERR_METHOD_NOT_FOUND);
    }

    #[test]
    fn bounded_line_reader_rejects_oversized_and_continues() {
        let huge = "a".repeat(MAX_REQUEST_BYTES + 128);
        let input = format!("{huge}\n{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}}\n");
        let mut reader = BufReader::new(Cursor::new(input.as_bytes()));
        let mut out = Vec::new();
        serve_io(
            &mut reader,
            &mut out,
            Options {
                audit_log: false,
                ..Default::default()
            },
        )
        .unwrap();
        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["error"]["code"], ERR_INVALID_REQUEST);
        assert_eq!(lines[1]["id"], 1);
        assert_eq!(lines[1]["result"], json!({}));
    }

    #[test]
    fn rate_limiter_blocks_after_limit_and_recovers() {
        let mut rl = RateLimiter::new(3);
        assert!(rl.allow(100));
        assert!(rl.allow(110));
        assert!(rl.allow(120));
        assert!(!rl.allow(130));
        assert!(rl.allow(160));
    }

    #[test]
    fn input_validation_rejects_unknown_and_unsafe_args() {
        let mut srv = Server::new(Options {
            audit_log: false,
            ..Default::default()
        });
        srv.handle_raw_line(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#, 1000);

        let unknown_key = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_quota","arguments":{"shell":"rm -rf"}}}"#,
                1000,
            )
            .unwrap();
        assert_eq!(unknown_key["error"]["code"], ERR_INVALID_PARAMS);

        let bad_id = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_quota","arguments":{"account_id":"../etc/passwd"}}}"#,
                1000,
            )
            .unwrap();
        assert_eq!(bad_id["error"]["code"], ERR_INVALID_PARAMS);

        let bad_provider = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"recommend_account","arguments":{"provider":"openai"}}}"#,
                1000,
            )
            .unwrap();
        assert_eq!(bad_provider["error"]["code"], ERR_INVALID_PARAMS);

        let live_denied = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"get_quota","arguments":{"live":true}}}"#,
                1000,
            )
            .unwrap();
        assert_eq!(live_denied["result"]["isError"], true);
    }

    #[test]
    fn quota_recommend_and_alerts_payloads() {
        let now = 1_000_000;
        let (cfg, st) = sample_cfg_state(now);

        let quota = build_quota_payload(&cfg, &st, None, None, false, "cache", None, false, now);
        assert_eq!(quota["hidden_count"], 1);
        let accs = quota["accounts"].as_array().unwrap();
        assert_eq!(accs.len(), 2);
        assert!(!quota.to_string().contains("alice@example.com"));

        let rec = build_recommend_payload(&cfg, &st, Some(Provider::Codex), 15.0, true, now);
        assert_eq!(rec["recommended"]["id"], "codex-b");
        assert_eq!(rec["switch_suggested"], true);

        let alerts = build_alerts_payload(&cfg, &st, 25.0, 24, true, now);
        let list = alerts["alerts"].as_array().unwrap();
        assert!(list
            .iter()
            .any(|a| a["kind"] == "low_quota" && a["account_id"] == "codex-a"));
        assert!(list
            .iter()
            .any(|a| a["kind"] == "expiring_reset" && a["account_id"] == "codex-b"));
        assert!(list
            .iter()
            .any(|a| a["kind"] == "auth_expired" && a["account_id"] == "claude-hidden"));
        assert!(list
            .iter()
            .any(|a| a["kind"] == "exhausted" && a["account_id"] == "claude-hidden"));
    }

    #[test]
    fn history_burn_rate_and_bounded_tail() {
        let now = 1_000_000;
        let (cfg, _) = sample_cfg_state(now);
        let dir = std::env::temp_dir().join(format!("espial-mcp-hist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.jsonl");
        let content = format!(
            concat!(
                "{{\"ts\":{},\"id\":\"codex-a\",\"plan\":\"plus\",\"windows\":[{{\"name\":\"5h\",\"used_pct\":10.0}}]}}\n",
                "not valid json line\n",
                "{{\"ts\":{},\"id\":\"codex-a\",\"plan\":\"plus\",\"windows\":[{{\"name\":\"5h\",\"used_pct\":40.0}}]}}\n"
            ),
            now - 3600,
            now
        );
        std::fs::write(&path, content).unwrap();

        let payload = build_history_payload(&cfg, &path, Some("codex-a"), None, 24, 50, now);
        assert_eq!(payload["truncated"], false);
        assert_eq!(payload["event_count"], 2);
        let s = &payload["summaries"][0];
        assert_eq!(s["delta_used_pct"], 30.0);
        assert_eq!(s["burn_pct_per_hour"], 30.0);
        assert_eq!(s["estimated_hours_until_empty"], 2.0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bounded_history_marks_truncated_when_over_limit() {
        let now = 1_000_000;
        let (cfg, _) = sample_cfg_state(now);
        let dir = std::env::temp_dir().join(format!("espial-mcp-trunc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.jsonl");

        let filler_line = format!(
            "{{\"ts\":{},\"id\":\"codex-a\",\"windows\":[{{\"name\":\"5h\",\"used_pct\":5.0}}]}}\n",
            now - 120
        );
        let repeat_count = (MAX_HISTORY_BYTES as usize / filler_line.len()) + 200;
        let mut big = String::with_capacity(repeat_count * filler_line.len());
        for _ in 0..repeat_count {
            big.push_str(&filler_line);
        }
        std::fs::write(&path, big).unwrap();

        let payload = build_history_payload(&cfg, &path, Some("codex-a"), None, 24, 10, now);
        assert_eq!(payload["truncated"], true);
        assert_eq!(payload["events"].as_array().unwrap().len(), 10);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resources_read_rejects_unknown_uri_and_missing_uri() {
        let mut srv = Server::new(Options {
            audit_log: false,
            ..Default::default()
        });
        srv.handle_raw_line(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#, 1000);

        let missing = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{}}"#,
                1000,
            )
            .unwrap();
        assert_eq!(missing["error"]["code"], ERR_INVALID_PARAMS);

        let unknown = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":3,"method":"resources/read","params":{"uri":"espial://secret"}}"#,
                1000,
            )
            .unwrap();
        assert_eq!(unknown["error"]["code"], ERR_INVALID_PARAMS);
    }

    #[test]
    fn live_cooldown_returns_cached_without_polling() {
        let now = 1_000_000;
        let mut srv = Server::new(Options {
            allow_live: true,
            live_cooldown_secs: 60,
            audit_log: false,
        });
        srv.last_live_poll_at = Some(now - 15);
        srv.handle_raw_line(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#, now);

        let resp = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_quota","arguments":{"live":true}}}"#,
                now,
            )
            .unwrap();
        assert_eq!(resp["result"]["isError"], false);
        assert_eq!(
            resp["result"]["structuredContent"]["source"],
            "cache_cooldown"
        );
        assert_eq!(
            resp["result"]["structuredContent"]["cooldown_remaining_secs"],
            45
        );
    }

    #[test]
    fn sanitize_strips_ansi_and_redacts_secrets_emails_and_paths() {
        let raw = "\x1b[31mError\x1b[0m\n for alice@example.com with Bearer secret-token-123 and sk-abcdefgh123456 at /home/alice/.local/share/espial/accounts/codex-a";
        let clean = sanitize_error(raw);
        assert!(!clean.contains('\x1b'));
        assert!(!clean.contains("alice@example.com"));
        assert!(!clean.contains("secret-token-123"));
        assert!(!clean.contains("sk-abcdefgh123456"));
        assert!(!clean.contains("/home/alice"));
        assert!(clean.contains("[redacted-email]"));
        assert!(clean.contains("[redacted]"));
        assert!(clean.contains("[path]"));
    }
}
