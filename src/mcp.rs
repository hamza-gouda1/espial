// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only stdio MCP (Model Context Protocol, JSON-RPC 2.0) server for AI agents.

use crate::config::{Config, Provider};
use crate::display::{self, AccountView};
use crate::poll::{self, PollOptions};
use crate::pricing::PricingTable;
use crate::providers;
use crate::state::{PerkKind, Snapshot, State};
use crate::usage::{self, GroupBy, ReportPeriod, UsageProvider};
use crate::util;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, VecDeque};
use std::fs::{OpenOptions, Permissions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::time::Instant;

const MAX_REQUEST_BYTES: usize = 65_536;
const MAX_HISTORY_BYTES: u64 = 2 * 1024 * 1024;
const MAX_AUDIT_BYTES: u64 = 2 * 1024 * 1024;
const AUDIT_KEEP_BYTES: u64 = 1024 * 1024;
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
    eprintln!("# Cache-only by default. To allow cooldown-guarded live polling from agents, use:");
    eprintln!("#   \"args\": [\"mcp\", \"--allow-live\", \"--live-cooldown\", \"60\"]");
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
    let started = Instant::now();
    loop {
        match read_bounded_line(reader, MAX_REQUEST_BYTES) {
            Ok(None) => break,
            Ok(Some(line)) => {
                if line.trim().is_empty() {
                    continue;
                }
                let mono_now = started.elapsed().as_secs();
                if let Some(resp) = server.handle_raw_line(&line, util::now(), mono_now) {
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
            Err(LineReadError::InvalidUtf8) => {
                let resp = jsonrpc_error(Value::Null, ERR_PARSE, "invalid UTF-8");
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
    InvalidUtf8,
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
            return String::from_utf8(buf)
                .map(Some)
                .map_err(|_| LineReadError::InvalidUtf8);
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
            return String::from_utf8(buf)
                .map(Some)
                .map_err(|_| LineReadError::InvalidUtf8);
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
    calls: VecDeque<u64>,
    max_per_min: usize,
}

impl RateLimiter {
    fn new(max_per_min: usize) -> Self {
        Self {
            calls: VecDeque::new(),
            max_per_min,
        }
    }

    fn allow(&mut self, mono_now: u64) -> bool {
        while let Some(&oldest) = self.calls.front() {
            if mono_now.saturating_sub(oldest) >= 60 {
                self.calls.pop_front();
            } else {
                break;
            }
        }
        if self.calls.len() >= self.max_per_min {
            return false;
        }
        self.calls.push_back(mono_now);
        true
    }
}

fn is_valid_rpc_id(v: &Value) -> bool {
    match v {
        Value::String(_) => true,
        Value::Number(n) => n.is_i64() || n.is_u64(),
        _ => false,
    }
}

struct Server {
    opts: Options,
    initialized: bool,
    negotiated_protocol: &'static str,
    last_live_poll_mono: Option<u64>,
    limiter: RateLimiter,
}

impl Server {
    fn new(mut opts: Options) -> Self {
        opts.live_cooldown_secs = opts.live_cooldown_secs.max(MIN_LIVE_COOLDOWN_SECS);
        Self {
            opts,
            initialized: false,
            negotiated_protocol: DEFAULT_PROTOCOL_VERSION,
            last_live_poll_mono: None,
            limiter: RateLimiter::new(MAX_CALLS_PER_MINUTE),
        }
    }

    fn handle_raw_line(&mut self, line: &str, wall_now: i64, mono_now: u64) -> Option<Value> {
        let req: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => return Some(jsonrpc_error(Value::Null, ERR_PARSE, "invalid JSON")),
        };
        self.handle_message(req, wall_now, mono_now)
    }

    fn handle_message(&mut self, msg: Value, wall_now: i64, mono_now: u64) -> Option<Value> {
        let Some(obj) = msg.as_object() else {
            return Some(jsonrpc_error(
                Value::Null,
                ERR_INVALID_REQUEST,
                "JSON-RPC message must be an object",
            ));
        };
        let raw_id = obj.get("id");
        if let Some(id_val) = raw_id {
            if !is_valid_rpc_id(id_val) {
                return Some(jsonrpc_error(
                    Value::Null,
                    ERR_INVALID_REQUEST,
                    "request id must be a string or integer",
                ));
            }
        }
        let id = raw_id.cloned();
        let is_notification = id.is_none();

        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Some(jsonrpc_error(
                id.unwrap_or(Value::Null),
                ERR_INVALID_REQUEST,
                "jsonrpc must be \"2.0\"",
            ));
        }
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            return Some(jsonrpc_error(
                id.unwrap_or(Value::Null),
                ERR_INVALID_REQUEST,
                "missing method string",
            ));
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
                if !self.limiter.allow(mono_now) {
                    self.write_audit(wall_now, "tools/call", "rate_limit", "denied");
                    return Some(jsonrpc_error(
                        req_id,
                        ERR_RATE_LIMITED,
                        "rate limit exceeded; retry shortly",
                    ));
                }
                self.handle_tools_call(req_id, &params, wall_now, mono_now)
            }
            "resources/list" => jsonrpc_ok(req_id, json!({ "resources": resource_definitions() })),
            "resources/read" => {
                if !self.limiter.allow(mono_now) {
                    self.write_audit(wall_now, "resources/read", "rate_limit", "denied");
                    return Some(jsonrpc_error(
                        req_id,
                        ERR_RATE_LIMITED,
                        "rate limit exceeded; retry shortly",
                    ));
                }
                self.handle_resources_read(req_id, &params, wall_now)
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
        if !params.is_null() && !params.is_object() {
            return jsonrpc_error(id, ERR_INVALID_PARAMS, "params must be an object");
        }
        let requested = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_PROTOCOL_VERSION);
        let negotiated = SUPPORTED_PROTOCOL_VERSIONS
            .iter()
            .copied()
            .find(|&v| v == requested)
            .unwrap_or(DEFAULT_PROTOCOL_VERSION);
        self.negotiated_protocol = negotiated;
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

    fn handle_tools_call(
        &mut self,
        id: Value,
        params: &Value,
        wall_now: i64,
        mono_now: u64,
    ) -> Value {
        let Some(p) = params.as_object() else {
            return jsonrpc_error(id, ERR_INVALID_PARAMS, "params must be an object");
        };
        if let Err(InvalidParam(msg)) = reject_unknown_keys(p, &["name", "arguments"]) {
            return jsonrpc_error(id, ERR_INVALID_PARAMS, &msg);
        }
        let Some(name) = p.get("name").and_then(Value::as_str) else {
            return jsonrpc_error(id, ERR_INVALID_PARAMS, "missing tool name");
        };
        let args = match p.get("arguments") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(m)) => m.clone(),
            Some(_) => return jsonrpc_error(id, ERR_INVALID_PARAMS, "arguments must be an object"),
        };

        let result = match name {
            "get_quota" => self.tool_get_quota(&args, wall_now, mono_now),
            "recommend_account" => self.tool_recommend_account(&args, wall_now),
            "get_alerts" => self.tool_get_alerts(&args, wall_now),
            "get_quota_history" => self.tool_get_quota_history(&args, wall_now),
            "get_usage_report" => self.tool_get_usage_report(&args, wall_now),
            _ => {
                self.write_audit(wall_now, "tools/call", name, "unknown_tool");
                return jsonrpc_error(
                    id,
                    ERR_INVALID_PARAMS,
                    &format!("unknown tool: {}", sanitize_text(name, 64)),
                );
            }
        };

        match result {
            Ok(Outcome::Ok(payload)) => {
                self.write_audit(wall_now, "tools/call", name, "ok");
                let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
                let mut res = json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": false
                });
                if self.negotiated_protocol == "2025-06-18" {
                    res["structuredContent"] = payload;
                }
                jsonrpc_ok(id, res)
            }
            Ok(Outcome::ToolError(msg)) => {
                self.write_audit(wall_now, "tools/call", name, "tool_error");
                jsonrpc_ok(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": msg }],
                        "isError": true
                    }),
                )
            }
            Err(InvalidParam(msg)) => {
                self.write_audit(wall_now, "tools/call", name, "invalid_params");
                jsonrpc_error(id, ERR_INVALID_PARAMS, &msg)
            }
        }
    }

    fn handle_resources_read(&mut self, id: Value, params: &Value, wall_now: i64) -> Value {
        let Some(p) = params.as_object() else {
            return jsonrpc_error(id, ERR_INVALID_PARAMS, "params must be an object");
        };
        if let Err(InvalidParam(msg)) = reject_unknown_keys(p, &["uri"]) {
            return jsonrpc_error(id, ERR_INVALID_PARAMS, &msg);
        }
        let Some(uri) = p.get("uri").and_then(Value::as_str) else {
            return jsonrpc_error(id, ERR_INVALID_PARAMS, "missing resource uri");
        };
        let cfg = match Config::load_readonly() {
            Ok(c) => c,
            Err(e) => {
                self.write_audit(wall_now, "resources/read", uri, "config_error");
                return jsonrpc_error(id, -32603, &sanitize_error(&e));
            }
        };
        let st = State::load();
        let data = match uri {
            "espial://quota/current" => {
                self.write_audit(wall_now, "resources/read", uri, "ok");
                build_quota_payload(
                    &cfg,
                    &st,
                    None,
                    None,
                    false,
                    "cache",
                    None,
                    self.opts.allow_live,
                    wall_now,
                )
            }
            "espial://alerts" => {
                self.write_audit(wall_now, "resources/read", uri, "ok");
                build_alerts_payload(&cfg, &st, 15.0, 24, false, wall_now)
            }
            _ => {
                self.write_audit(wall_now, "resources/read", uri, "unknown_uri");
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
        wall_now: i64,
        mono_now: u64,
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

        let cfg = Config::load_readonly().map_err(|e| InvalidParam(sanitize_error(&e)))?;
        let mut st = State::load();
        let mut source = "cache";
        let mut cooldown_remaining: Option<i64> = None;

        let target_is_hidden = account_id
            .as_deref()
            .is_some_and(|id| cfg.find(id).is_some_and(|a| a.hidden));

        if live && !(target_is_hidden && !include_hidden) {
            let cooldown = self.opts.live_cooldown_secs;
            if let Some(last) = self.last_live_poll_mono {
                let elapsed = mono_now.saturating_sub(last);
                if elapsed < cooldown {
                    source = "cache_cooldown";
                    cooldown_remaining = Some((cooldown - elapsed) as i64);
                }
            }
            if source != "cache_cooldown" {
                self.last_live_poll_mono = Some(mono_now);
                match poll::poll_with_options(
                    &cfg,
                    PollOptions {
                        force: false,
                        only: account_id.as_deref(),
                        non_blocking_lock: true,
                        quiet_lock_wait: true,
                        allow_config_mutation: false,
                    },
                ) {
                    Ok(fresh) => {
                        st = fresh;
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
            wall_now,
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

        let cfg = Config::load_readonly().map_err(|e| InvalidParam(sanitize_error(&e)))?;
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

        let cfg = Config::load_readonly().map_err(|e| InvalidParam(sanitize_error(&e)))?;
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

        let cfg = Config::load_readonly().map_err(|e| InvalidParam(sanitize_error(&e)))?;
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

    fn tool_get_usage_report(
        &self,
        args: &Map<String, Value>,
        now: i64,
    ) -> Result<Outcome, InvalidParam> {
        reject_unknown_keys(
            args,
            &[
                "period",
                "since",
                "group_by",
                "provider",
                "limit",
                "include_overview",
            ],
        )?;

        let period_opt = match args.get("period") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => match s.as_str() {
                "today" => Some(ReportPeriod::Today),
                "week" => Some(ReportPeriod::Week),
                "month" => Some(ReportPeriod::Month),
                _ => {
                    return Err(InvalidParam(
                        "invalid period: expected today, week, or month".into(),
                    ))
                }
            },
            _ => return Err(InvalidParam("period must be a string".into())),
        };
        let since_opt = match args.get("since") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                let ts = util::parse_date_ymd(s)
                    .ok_or_else(|| InvalidParam("invalid since: expected YYYY-MM-DD".into()))?;
                if ts > util::start_of_utc_day(now) {
                    return Err(InvalidParam("since date cannot be in the future".into()));
                }
                Some(ts)
            }
            _ => return Err(InvalidParam("since must be a string".into())),
        };
        if period_opt.is_some() && since_opt.is_some() {
            return Err(InvalidParam(
                "specify either period or since, not both".into(),
            ));
        }
        let period = since_opt
            .map(ReportPeriod::Since)
            .or(period_opt)
            .unwrap_or(ReportPeriod::Week);

        let group_by = match args.get("group_by") {
            None | Some(Value::Null) => GroupBy::Day,
            Some(Value::String(s)) => match s.as_str() {
                "day" => GroupBy::Day,
                "model" => GroupBy::Model,
                "provider" => GroupBy::Provider,
                _ => {
                    return Err(InvalidParam(
                        "invalid group_by: expected day, model, or provider".into(),
                    ))
                }
            },
            _ => return Err(InvalidParam("group_by must be a string".into())),
        };

        let provider = match args.get("provider") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => match s.as_str() {
                "claude" => Some(UsageProvider::Claude),
                "codex" => Some(UsageProvider::Codex),
                "antigravity" => Some(UsageProvider::Antigravity),
                _ => {
                    return Err(InvalidParam(
                        "invalid provider: expected claude, codex, or antigravity".into(),
                    ))
                }
            },
            _ => return Err(InvalidParam("provider must be a string".into())),
        };

        let limit = opt_i64_range(args, "limit", 1, 100)?.unwrap_or(50) as usize;
        let include_overview = opt_bool(args, "include_overview")?.unwrap_or(false);
        let cache = usage::load_cache_readonly(&usage::cache_path());
        let pricing = PricingTable::load_or_default();
        Ok(Outcome::Ok(build_usage_report_payload(
            cache.as_ref(),
            &pricing,
            period,
            group_by,
            provider,
            limit,
            include_overview,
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
        let audit_path = dir.join("mcp-audit.jsonl");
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
            .open(&audit_path)
        {
            let _ = std::fs::set_permissions(&audit_path, Permissions::from_mode(0o600));
            let _ = writeln!(f, "{entry}");
            drop(f);
            compact_audit_log(&audit_path);
        }
    }
}

fn compact_audit_log(path: &Path) {
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    let len = meta.len();
    if len <= MAX_AUDIT_BYTES {
        return;
    }
    let Ok(mut f) = OpenOptions::new().read(true).open(path) else {
        return;
    };
    let start = len.saturating_sub(AUDIT_KEEP_BYTES);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return;
    }
    let mut buf = Vec::new();
    if f.take(AUDIT_KEEP_BYTES).read_to_end(&mut buf).is_err() {
        return;
    }
    if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
        let _ = util::write_private(path, &buf[pos + 1..]);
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
    let provider_ids = Provider::all_ids();
    let provider_titles: Vec<&str> = providers::REGISTRY.iter().map(|s| s.title).collect();
    let provider_desc = match provider_titles.as_slice() {
        [head @ .., last] if !head.is_empty() => format!("{}, and {last}", head.join(", ")),
        _ => provider_titles.join(", "),
    };
    json!([
        {
            "name": "get_quota",
            "description": format!("Read cached AI subscription quota snapshots across {provider_desc} accounts (with refill projection and perks). Cache-only unless server started with --allow-live."),
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "provider": {
                        "type": "string",
                        "enum": provider_ids,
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
                        "enum": provider_ids,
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
                        "enum": provider_ids,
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
        },
        {
            "name": "get_usage_report",
            "description": "Read cached local token usage totals and API-equivalent cost estimates (never scans session logs, never billed cost).",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "period": {
                        "type": "string",
                        "enum": ["today", "week", "month"],
                        "description": "Preset UTC date window (default week; mutually exclusive with since)"
                    },
                    "since": {
                        "type": "string",
                        "pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}$",
                        "description": "Start UTC date YYYY-MM-DD (mutually exclusive with period)"
                    },
                    "group_by": {
                        "type": "string",
                        "enum": ["day", "model", "provider"],
                        "description": "Aggregation grouping (default day)"
                    },
                    "provider": {
                        "type": "string",
                        "enum": ["claude", "codex", "antigravity"],
                        "description": "Filter by local log provider"
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100,
                        "description": "Maximum number of rows to return (default 50, max 100)"
                    },
                    "include_overview": {
                        "type": "boolean",
                        "description": "Include full daily, provider, and model overview breakdowns alongside period comparison and cache savings (default false)"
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
    obj.insert("hidden_count".into(), json!(display::hidden_count(cfg, st)));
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
                    let used = if w.used_pct.is_finite() {
                        w.used_pct.clamp(0.0, 100.0)
                    } else {
                        0.0
                    };
                    json!({
                        "group": w.group.as_deref().map(|g| sanitize_text(g, 40)),
                        "name": sanitize_text(&w.name, 40),
                        "used_pct": used,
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

    let balance = snap.and_then(|s| s.balance.as_ref()).map(sanitize_balance);
    let updated_at = v.st.and_then(|s| s.last_ok_at);
    let clean_id = sanitize_text(&v.acc.id, 64);
    json!({
        "id": clean_id,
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
        "balance": balance,
        "windows": windows,
        "perks": perks,
        "updated_at": updated_at,
        "age_secs": updated_at.map(|t| (now - t).max(0)),
        "offline_reason": v.st.and_then(|s| s.offline.as_deref()).map(|o| sanitize_text(o, 160)),
        "error": v.st.and_then(|s| s.error.as_deref()).map(sanitize_error),
    })
}

fn sanitize_balance(b: &crate::state::Balance) -> Value {
    let finite_opt = |x: Option<f64>| x.filter(|v| v.is_finite());
    json!({
        "remaining": if b.remaining.is_finite() { b.remaining } else { 0.0 },
        "currency": sanitize_text(&b.currency, 8),
        "limit": finite_opt(b.limit),
        "used": finite_opt(b.used),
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
        headroom: Option<f64>,
        balance: Option<&'a crate::state::Balance>,
        usable_resets: i64,
    }

    let mut all_usable: Vec<Candidate<'_>> = views
        .iter()
        .filter(|v| v.usable)
        .filter(|v| provider.is_none_or(|p| v.acc.provider == p))
        .filter(|v| include_offline || !v.offline)
        .filter_map(|v| {
            let snap = v.snap.as_ref()?;
            let headroom = snap.headroom();
            let balance = snap.balance.as_ref();
            if headroom.is_none()
                && balance.is_none_or(|b| !b.remaining.is_finite() || b.remaining <= 0.0)
            {
                return None;
            }
            let usable_resets: i64 = snap
                .perks
                .iter()
                .filter(|p| p.kind == PerkKind::Reset && p.usable != Some(false))
                .map(|p| p.count.unwrap_or(1).max(1))
                .sum();
            Some(Candidate {
                view: v,
                headroom,
                balance,
                usable_resets,
            })
        })
        .collect();

    all_usable.sort_by(|a, b| match (a.headroom, b.headroom) {
        (Some(ha), Some(hb)) => hb
            .total_cmp(&ha)
            .then_with(|| (!b.view.offline).cmp(&(!a.view.offline)))
            .then_with(|| b.usable_resets.cmp(&a.usable_resets))
            .then_with(|| b.view.in_app.cmp(&a.view.in_app))
            .then_with(|| a.view.acc.id.cmp(&b.view.acc.id)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => {
            let ra = a.balance.map(|x| x.remaining).unwrap_or(0.0);
            let rb = b.balance.map(|x| x.remaining).unwrap_or(0.0);
            rb.total_cmp(&ra)
                .then_with(|| (!b.view.offline).cmp(&(!a.view.offline)))
                .then_with(|| a.view.acc.id.cmp(&b.view.acc.id))
        }
    });

    let qualified: Vec<&Candidate<'_>> = all_usable
        .iter()
        .filter(|c| c.headroom.is_none_or(|h| h >= min_headroom_pct))
        .collect();

    let recommended_cand = qualified.first().copied();
    let switch_suggested = recommended_cand.is_some_and(|best| {
        let Some(best_h) = best.headroom else {
            return false;
        };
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
                best_h >= cur_headroom + 10.0
            }
            _ => false,
        }
    });

    let candidate_json = |c: &Candidate<'_>| {
        json!({
            "id": sanitize_text(&c.view.acc.id, 64),
            "provider": c.view.acc.provider.name(),
            "label": sanitize_text(&c.view.acc.label, 80),
            "headroom_pct": c.headroom,
            "balance": c.balance.map(sanitize_balance),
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
        let clean_id = sanitize_text(&v.acc.id, 64);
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
                "account_id": clean_id,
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
                    "account_id": clean_id,
                    "provider": provider,
                    "label": label,
                    "message": sanitize_text(blocked, 160),
                }));
            } else if let Some(h) = snap.headroom() {
                if h <= 0.0 {
                    alerts.push(json!({
                        "severity": "critical",
                        "kind": "exhausted",
                        "account_id": clean_id,
                        "provider": provider,
                        "label": label,
                        "message": "quota exhausted (0% headroom)",
                    }));
                } else if h < low_threshold_pct {
                    alerts.push(json!({
                        "severity": "warning",
                        "kind": "low_quota",
                        "account_id": clean_id,
                        "provider": provider,
                        "label": label,
                        "message": format!("low headroom ({h:.0}% remaining)"),
                    }));
                }
            } else if let Some(b) = &snap.balance {
                if !b.remaining.is_finite() || b.remaining <= 0.0 {
                    alerts.push(json!({
                        "severity": "critical",
                        "kind": "exhausted",
                        "account_id": clean_id,
                        "provider": provider,
                        "label": label,
                        "message": "balance exhausted (0.00 remaining)",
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
                                "account_id": clean_id,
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

    let stale_limit = (cfg.interval_secs as i64).saturating_mul(3).max(900);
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
    if file.take(max_bytes).read_to_end(&mut raw).is_err() {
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

fn sanitize_usage_key(s: &str) -> String {
    sanitize_text(s, 80)
}

#[allow(clippy::too_many_arguments)]
fn build_usage_report_payload(
    cache: Option<&usage::UsageCache>,
    pricing: &PricingTable,
    period: ReportPeriod,
    group_by: GroupBy,
    provider: Option<UsageProvider>,
    limit: usize,
    include_overview: bool,
    now: i64,
) -> Value {
    let report = usage::build_report(cache, pricing, period, group_by, provider, now);
    let mut payload = usage::report_to_json(&report, Some(limit), sanitize_usage_key);
    let overview = usage::build_overview(cache, pricing, period, provider, now);
    let ov_json = usage::overview_to_json(&overview, Some(limit), sanitize_usage_key);
    let unpriced_cap = limit.min(50);
    let unpriced_models: Vec<Value> = ov_json["unpriced_models"]
        .as_array()
        .map(|arr| arr.iter().take(unpriced_cap).cloned().collect())
        .unwrap_or_default();
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("source".into(), json!("cache"));
        obj.insert("comparison".into(), ov_json["comparison"].clone());
        obj.insert("cache_savings".into(), ov_json["cache_savings"].clone());
        obj.insert("stats".into(), ov_json["stats"].clone());
        obj.insert("unpriced_models".into(), Value::Array(unpriced_models));
        if include_overview {
            obj.insert(
                "overview".into(),
                json!({
                    "available_providers": ov_json["available_providers"].clone(),
                    "daily": ov_json["daily"].clone(),
                    "recent_7d": ov_json["recent_7d"].clone(),
                    "providers": ov_json["providers"].clone(),
                    "models": ov_json["models"].clone(),
                }),
            );
        }
        if !report.cache_present {
            obj.insert(
                "note".into(),
                json!(
                    "usage cache not populated yet; run `espial report` or start `espial.service`"
                ),
            );
        }
    }
    payload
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
        resets_at: Option<i64>,
    }

    let mut event_count: usize = 0;
    let mut recent_events: VecDeque<Value> = VecDeque::with_capacity(limit);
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
                        let raw_used = w.get("used_pct").and_then(Value::as_f64)?;
                        if !raw_used.is_finite() {
                            return None;
                        }
                        let used = raw_used.clamp(0.0, 100.0);
                        let resets_at = w.get("resets_at").and_then(Value::as_i64);
                        let group = w
                            .get("group")
                            .and_then(Value::as_str)
                            .map(|g| sanitize_text(g, 40));
                        let clean_name = sanitize_text(name, 40);
                        series
                            .entry((id.to_string(), group.clone(), clean_name.clone()))
                            .or_default()
                            .push(Sample {
                                ts,
                                used_pct: used,
                                resets_at,
                            });
                        Some(json!({
                            "group": group,
                            "name": clean_name,
                            "used_pct": used,
                            "resets_at": resets_at,
                        }))
                    })
                    .collect()
            })
            .unwrap_or_default();

        event_count += 1;
        if recent_events.len() == limit {
            recent_events.pop_front();
        }
        let balance_json = v.get("balance").and_then(|b| {
            let rem = b.get("remaining")?.as_f64().filter(|x| x.is_finite())?;
            let cur = b.get("currency").and_then(Value::as_str).unwrap_or("USD");
            Some(json!({
                "remaining": rem,
                "currency": sanitize_text(cur, 8),
                "limit": b.get("limit").and_then(Value::as_f64).filter(|x| x.is_finite()),
                "used": b.get("used").and_then(Value::as_f64).filter(|x| x.is_finite()),
            }))
        });
        let mut ev = json!({
            "ts": ts,
            "id": id,
            "provider": acc_provider.map(Provider::name),
            "plan": v.get("plan").and_then(Value::as_str).map(|p| sanitize_text(p, 40)),
            "blocked": v.get("blocked").and_then(Value::as_str).map(|b| sanitize_text(b, 160)),
            "windows": windows,
        });
        if let Some(b) = balance_json {
            ev["balance"] = b;
        }
        recent_events.push_back(ev);
    }

    let summaries: Vec<Value> = series
        .into_iter()
        .map(|((id, group, window), mut pts)| {
            pts.sort_by_key(|p| p.ts);
            // Measure burn rate over the latest contiguous segment (after any window reset).
            let mut seg_start = 0usize;
            for i in 1..pts.len() {
                let used_dropped = pts[i - 1].used_pct - pts[i].used_pct > 5.0;
                let reset_jumped = match (pts[i - 1].resets_at, pts[i].resets_at) {
                    (Some(a), Some(b)) => b > a + 300,
                    _ => false,
                };
                if used_dropped || reset_jumped {
                    seg_start = i;
                }
            }
            let seg = &pts[seg_start..];
            let first = &seg[0];
            let last = &seg[seg.len() - 1];
            let dt = last.ts - first.ts;
            let delta = last.used_pct - first.used_pct;
            let burn_per_hour = if dt >= 300 && delta > 0.0 {
                let r = (delta / (dt as f64 / 3600.0) * 10.0).round() / 10.0;
                (r > 0.0).then_some(r)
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
        "events": recent_events.into_iter().collect::<Vec<_>>(),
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
        Some(Value::String(s)) => Provider::parse_id(s).map(Some).ok_or_else(|| {
            InvalidParam(format!(
                "invalid {key}: expected {}",
                providers::format_id_list("or")
            ))
        }),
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

/// Strip ANSI/OSC/DCS escapes, Unicode bidi/zero-width/tag chars, and ASCII controls,
/// then redact secrets, emails, URL credentials, and home/account paths.
pub fn sanitize_text(input: &str, max_chars: usize) -> String {
    let clean = strip_ansi_and_controls(input);
    let mut out: Vec<String> = Vec::new();
    let mut redact_next = false;
    for raw_tok in clean.split_whitespace() {
        let stripped = trim_delims(raw_tok);
        let is_bearer = stripped.eq_ignore_ascii_case("bearer");
        if redact_next {
            if out
                .last()
                .is_some_and(|prev| trim_delims(prev).eq_ignore_ascii_case("bearer"))
            {
                out.pop();
            }
            out.push("[redacted]".to_string());
            redact_next = is_bearer;
            continue;
        }
        if is_bearer {
            redact_next = true;
            out.push(raw_tok.to_string());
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

fn is_unsafe_unicode(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
            | '\u{E0000}'..='\u{E007F}'
    )
}

fn strip_ansi_and_controls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']' | 'P' | '_' | '^' | 'X') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\x07' {
                            break;
                        }
                        if next == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }
        if matches!(c, '\n' | '\r' | '\t' | '\u{2028}' | '\u{2029}') {
            out.push(' ');
            continue;
        }
        if c.is_control() || is_unsafe_unicode(c) {
            continue;
        }
        out.push(c);
    }
    out
}

fn trim_delims(s: &str) -> &str {
    s.trim_matches(|c: char| {
        matches!(
            c,
            ',' | ';'
                | '.'
                | '"'
                | '\''
                | '('
                | ')'
                | '<'
                | '>'
                | '{'
                | '}'
                | '['
                | ']'
                | ':'
                | '='
        )
    })
}

fn sanitize_token(tok: &str) -> String {
    if tok.contains("://") && tok.contains('@') {
        if let Some((scheme_user, host_rest)) = tok.split_once('@') {
            if let Some((scheme, _)) = scheme_user.split_once("://") {
                return format!("{scheme}://[redacted]@{host_rest}");
            }
        }
    }
    if !tok.contains("://") && tok.contains(['=', ':', ',']) {
        let mut out = String::with_capacity(tok.len());
        let mut redact_next = false;
        let mut changed = false;
        for chunk in tok.split_inclusive(['=', ':', ',']) {
            let (piece, sep) = match chunk.strip_suffix(['=', ':', ',']) {
                Some(p) => (p, &chunk[p.len()..]),
                None => (chunk, ""),
            };
            let clean = trim_delims(piece);
            if redact_next && !clean.is_empty() {
                out.push_str("[redacted]");
                out.push_str(sep);
                redact_next = clean.eq_ignore_ascii_case("bearer");
                changed = true;
                continue;
            }
            if clean.eq_ignore_ascii_case("bearer") {
                redact_next = true;
                out.push_str(piece);
                out.push_str(sep);
                continue;
            }
            let sanitized = sanitize_atom(clean);
            if sanitized != clean {
                out.push_str(&sanitized);
                changed = true;
            } else {
                out.push_str(piece);
            }
            out.push_str(sep);
        }
        if changed {
            return out;
        }
    }
    let clean = trim_delims(tok);
    let sanitized = sanitize_atom(clean);
    if sanitized != clean {
        return sanitized;
    }
    tok.to_string()
}

fn sanitize_atom(atom: &str) -> String {
    let lower = atom.to_ascii_lowercase();
    if (lower.starts_with("sk-")
        || lower.starts_with("ghp_")
        || lower.starts_with("gho_")
        || lower.starts_with("ghs_")
        || lower.starts_with("ghu_")
        || lower.starts_with("github_pat_")
        || lower.starts_with("xai-"))
        && atom.len() > 8
    {
        return "[redacted]".into();
    }
    if atom.starts_with("AIza") && atom.len() > 16 {
        return "[redacted]".into();
    }
    if atom.starts_with("eyJ") && atom.matches('.').count() >= 2 && atom.len() > 20 {
        return "[redacted]".into();
    }
    if looks_like_email(atom) {
        return "[redacted-email]".into();
    }
    if let Some(redacted_path) = redact_home_path(atom) {
        return redacted_path;
    }
    atom.to_string()
}

fn looks_like_email(tok: &str) -> bool {
    let trimmed = trim_delims(tok);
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
    let clean = trim_delims(tok);
    if clean.contains("/accounts/") && clean.starts_with('/') {
        return Some("[path]".into());
    }
    let home = util::home();
    let home_str = home.to_string_lossy();
    if !home_str.is_empty() && home_str != "/" {
        if let Some(rest) = clean.strip_prefix(home_str.as_ref()) {
            if rest.is_empty() || rest.starts_with('/') {
                return Some(if rest.is_empty() {
                    "~".into()
                } else {
                    format!("~{rest}")
                });
            }
        }
    }
    if let Some(after_home) = clean.strip_prefix("/home/") {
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
            region: None,
            custom: None,
        });
        cfg.accounts.push(Account {
            id: "codex-b".into(),
            provider: Provider::Codex,
            label: "Codex B".into(),
            home: Some("~/.local/share/espial/accounts/codex-b".into()),
            shared: false,
            email: None,
            hidden: false,
            region: None,
            custom: None,
        });
        cfg.accounts.push(Account {
            id: "claude-hidden".into(),
            provider: Provider::Claude,
            label: "Claude Hidden".into(),
            home: Some("~/.local/share/espial/accounts/claude-hidden".into()),
            shared: false,
            email: None,
            hidden: true,
            region: None,
            custom: None,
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
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
                1000,
                10,
            )
            .unwrap();
        assert_eq!(pre["error"]["code"], ERR_NOT_INITIALIZED);

        let ping = srv
            .handle_raw_line(r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#, 1000, 10)
            .unwrap();
        assert_eq!(ping["result"], json!({}));

        let init = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":3,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
                1000,
                10,
            )
            .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "espial");

        assert!(srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                1000,
                10
            )
            .is_none());

        let tools = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
                1000,
                10,
            )
            .unwrap();
        let list = tools["result"]["tools"].as_array().unwrap();
        assert_eq!(list.len(), 5);
        for t in list {
            assert_eq!(t["annotations"]["readOnlyHint"], true);
            assert_eq!(t["inputSchema"]["additionalProperties"], false);
        }

        // Negotiated 2025-03-26 omits structuredContent for compatibility.
        let call = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":41,"method":"tools/call","params":{"name":"get_alerts","arguments":{}}}"#,
                1000,
                10,
            )
            .unwrap();
        assert!(call["result"].get("structuredContent").is_none());

        let bad_json = srv.handle_raw_line("{not json", 1000, 10).unwrap();
        assert_eq!(bad_json["error"]["code"], ERR_PARSE);

        let unknown = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":5,"method":"tools/nope"}"#,
                1000,
                10,
            )
            .unwrap();
        assert_eq!(unknown["error"]["code"], ERR_METHOD_NOT_FOUND);
    }

    #[test]
    fn rejects_invalid_ids_malformed_objects_and_invalid_utf8() {
        let mut srv = Server::new(Options {
            audit_log: false,
            ..Default::default()
        });
        for bad in [
            r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":true,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":[1],"method":"ping"}"#,
            r#"{"foo":1}"#,
            r#"{"jsonrpc":"2.0"}"#,
        ] {
            let r = srv.handle_raw_line(bad, 1000, 10).unwrap();
            assert_eq!(r["error"]["code"], ERR_INVALID_REQUEST, "{bad}");
        }

        // Invalid UTF-8 line emits -32700 parse error and keeps serving.
        let mut raw_input = Vec::from(&b"\xff\xfe\n"[..]);
        raw_input.extend_from_slice(br#"{"jsonrpc":"2.0","id":"s1","method":"ping"}"#);
        raw_input.push(b'\n');
        let mut reader = BufReader::new(Cursor::new(raw_input));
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
        assert_eq!(lines[0]["error"]["code"], ERR_PARSE);
        assert_eq!(lines[1]["id"], "s1");
        assert_eq!(lines[1]["result"], json!({}));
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
        srv.handle_raw_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#,
            1000,
            10,
        );

        let unknown_key = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_quota","arguments":{"shell":"rm -rf"}}}"#,
                1000,
                10,
            )
            .unwrap();
        assert_eq!(unknown_key["error"]["code"], ERR_INVALID_PARAMS);

        let unknown_outer = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":21,"method":"tools/call","params":{"name":"get_quota","extra":1}}"#,
                1000,
                10,
            )
            .unwrap();
        assert_eq!(unknown_outer["error"]["code"], ERR_INVALID_PARAMS);

        let bad_id = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_quota","arguments":{"account_id":"../etc/passwd"}}}"#,
                1000,
                10,
            )
            .unwrap();
        assert_eq!(bad_id["error"]["code"], ERR_INVALID_PARAMS);

        let bad_provider = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"recommend_account","arguments":{"provider":"openai"}}}"#,
                1000,
                10,
            )
            .unwrap();
        assert_eq!(bad_provider["error"]["code"], ERR_INVALID_PARAMS);

        let live_denied = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"get_quota","arguments":{"live":true}}}"#,
                1000,
                10,
            )
            .unwrap();
        assert_eq!(live_denied["result"]["isError"], true);
    }

    #[test]
    fn server_enforces_rate_limit_across_calls() {
        let mut srv = Server::new(Options {
            audit_log: false,
            ..Default::default()
        });
        srv.handle_raw_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#,
            1000,
            100,
        );
        for i in 0..MAX_CALLS_PER_MINUTE {
            let r = srv
                .handle_raw_line(
                    &format!(r#"{{"jsonrpc":"2.0","id":{},"method":"tools/call","params":{{"name":"get_alerts"}}}}"#, i + 10),
                    1000,
                    100,
                )
                .unwrap();
            assert_eq!(r["result"]["isError"], false);
        }
        let denied = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":999,"method":"tools/call","params":{"name":"get_alerts"}}"#,
                1000,
                100,
            )
            .unwrap();
        assert_eq!(denied["error"]["code"], ERR_RATE_LIMITED);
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
    fn history_burn_rate_across_reset_uses_latest_segment() {
        let now = 1_000_000;
        let (cfg, _) = sample_cfg_state(now);
        let dir = std::env::temp_dir().join(format!("espial-mcp-reset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.jsonl");
        let content = format!(
            concat!(
                "{{\"ts\":{},\"id\":\"codex-a\",\"windows\":[{{\"name\":\"5h\",\"used_pct\":90.0,\"resets_at\":{}}}]}}\n",
                "{{\"ts\":{},\"id\":\"codex-a\",\"windows\":[{{\"name\":\"5h\",\"used_pct\":5.0,\"resets_at\":{}}}]}}\n",
                "{{\"ts\":{},\"id\":\"codex-a\",\"windows\":[{{\"name\":\"5h\",\"used_pct\":25.0,\"resets_at\":{}}}]}}\n"
            ),
            now - 7200,
            now - 3600,
            now - 3600,
            now + 14400,
            now,
            now + 14400,
        );
        std::fs::write(&path, content).unwrap();

        let payload = build_history_payload(&cfg, &path, Some("codex-a"), None, 24, 50, now);
        let s = &payload["summaries"][0];
        assert_eq!(s["delta_used_pct"], 20.0);
        assert_eq!(s["burn_pct_per_hour"], 20.0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resources_read_rejects_unknown_uri_and_missing_uri() {
        let mut srv = Server::new(Options {
            audit_log: false,
            ..Default::default()
        });
        srv.handle_raw_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#,
            1000,
            10,
        );

        let missing = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{}}"#,
                1000,
                10,
            )
            .unwrap();
        assert_eq!(missing["error"]["code"], ERR_INVALID_PARAMS);

        let unknown = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":3,"method":"resources/read","params":{"uri":"espial://secret"}}"#,
                1000,
                10,
            )
            .unwrap();
        assert_eq!(unknown["error"]["code"], ERR_INVALID_PARAMS);
    }

    #[test]
    fn live_cooldown_returns_cached_without_polling_even_on_clock_jump() {
        let wall_now = 1_000_000;
        let mono_now = 100;
        let mut srv = Server::new(Options {
            allow_live: true,
            live_cooldown_secs: 60,
            audit_log: false,
        });
        srv.last_live_poll_mono = Some(mono_now - 15);
        srv.handle_raw_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#,
            wall_now - 5000,
            mono_now,
        );

        let resp = srv
            .handle_raw_line(
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_quota","arguments":{"live":true}}}"#,
                wall_now - 5000,
                mono_now,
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

    #[test]
    fn sanitize_blocks_adversarial_bypasses() {
        let raw = concat!(
            "\x1b]0;evil\x07",
            "\u{202E}Bearer\u{200B} Bearer double-secret ",
            r#"{"email":"bob@corp.org","key":"AIzaSyDummyKeyValue123456789"} "#,
            "https://user:pass123@api.example.com/v1 ",
            "\"/home/bob/.codex/auth.json\""
        );
        let clean = sanitize_text(raw, 500);
        assert!(!clean.contains("evil"));
        assert!(!clean.contains('\u{202E}'));
        assert!(!clean.contains('\u{200B}'));
        assert!(!clean.contains("double-secret"));
        assert!(!clean.contains("bob@corp.org"));
        assert!(!clean.contains("AIzaSyDummyKeyValue123456789"));
        assert!(!clean.contains("pass123"));
        assert!(!clean.contains("/home/bob"));
        assert!(clean.contains("[redacted-email]"));
        assert!(clean.contains("[redacted]"));
        assert!(clean.contains("~/.codex/auth.json"));
    }

    #[test]
    fn get_usage_report_validation_truncation_and_redaction() {
        let mut srv = Server::new(Options {
            audit_log: false,
            ..Default::default()
        });
        srv.handle_raw_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#,
            1_700_000_000,
            10,
        );

        let bad_cases = [
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_usage_report","arguments":{"extra":1}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_usage_report","arguments":{"period":"today","since":"2026-12-01"}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"get_usage_report","arguments":{"since":"2026-02-30"}}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"get_usage_report","arguments":{"since":"../etc"}}}"#,
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"get_usage_report","arguments":{"provider":"openai"}}}"#,
            r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"get_usage_report","arguments":{"group_by":"project"}}}"#,
            r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"get_usage_report","arguments":{"limit":0}}}"#,
            r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"get_usage_report","arguments":{"limit":101}}}"#,
            r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"get_usage_report","arguments":{"since":"2099-01-01"}}}"#,
        ];
        for raw in bad_cases {
            let r = srv.handle_raw_line(raw, 1_700_000_000, 10).unwrap();
            assert_eq!(r["error"]["code"], ERR_INVALID_PARAMS, "case: {raw}");
        }

        // Defense-in-depth redaction + limit truncation on crafted cache data.
        let now = util::parse_iso8601("2026-12-27T12:00:00Z").unwrap();
        let mut files = BTreeMap::new();
        files.insert(
            "1:2".to_string(),
            usage::CachedFile {
                dev: 1,
                ino: 2,
                provider: UsageProvider::Claude,
                offset: 100,
                size: 100,
                mtime_secs: now,
                buckets: vec![
                    usage::DailyModelBucket {
                        date: "2026-12-27".into(),
                        model: "\x1b[31mBearer sk-secret123456 alice@example.com /home/bob/proj"
                            .into(),
                        counts: usage::TokenCounts {
                            input: 1000,
                            output: 500,
                            cache_read: 0,
                            cache_write: 0,
                            requests: 1,
                        },
                    },
                    usage::DailyModelBucket {
                        date: "2026-12-27".into(),
                        model: "claude-sonnet-5-6".into(),
                        counts: usage::TokenCounts {
                            input: 100,
                            output: 50,
                            cache_read: 200,
                            cache_write: 0,
                            requests: 1,
                        },
                    },
                ],
                claude_dedup: None,
                codex_state: None,
            },
        );
        let cache = usage::UsageCache {
            schema_version: usage::CACHE_SCHEMA_VERSION,
            updated_at: now,
            files,
            stats: usage::CacheStats::default(),
        };
        let pricing = PricingTable::default();
        let payload = build_usage_report_payload(
            Some(&cache),
            &pricing,
            ReportPeriod::Today,
            GroupBy::Model,
            None,
            1,
            true,
            now,
        );
        assert_eq!(payload["source"], "cache");
        assert_eq!(payload["truncated"], true);
        assert_eq!(payload["total_rows"], 2);
        assert_eq!(payload["rows"].as_array().unwrap().len(), 1);
        assert!(payload["comparison"].is_object());
        assert!(payload["cache_savings"].is_object());
        assert!(payload["stats"].is_object());
        assert!(payload["unpriced_models"].is_array());
        assert_eq!(payload["overview"]["models"].as_array().unwrap().len(), 1);
        let s = payload.to_string();
        assert!(!s.contains('\x1b'));
        assert!(!s.contains("sk-secret123456"));
        assert!(!s.contains("alice@example.com"));
        assert!(!s.contains("/home/bob"));
        assert!(s.contains("[redacted]"));
        assert!(s.contains("[redacted-email]"));
    }
}
