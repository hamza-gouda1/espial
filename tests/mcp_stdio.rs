// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later

use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

struct TempEnv {
    root: PathBuf,
    home: PathBuf,
    config_home: PathBuf,
    data_home: PathBuf,
}

impl TempEnv {
    fn new(name: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("espial-{name}-{}-{nanos}", std::process::id()));
        let home = root.join("home");
        let config_home = home.join(".config");
        let data_home = home.join(".local/share");
        fs::create_dir_all(config_home.join("espial")).unwrap();
        fs::create_dir_all(data_home.join("espial")).unwrap();
        Self {
            root,
            home,
            config_home,
            data_home,
        }
    }
}

impl Drop for TempEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn mcp_stdio_end_to_end_and_sanitization() {
    let env = TempEnv::new("mcp-stdio");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;

    let cfg = json!({
        "interval_secs": 300,
        "antigravity_pools": ["Gemini"],
        "codex_app_offered": true,
        "antigravity_app_offered": true,
        "accounts": [
            {
                "id": "codex-a",
                "provider": "codex",
                "label": "Codex Work",
                "home": "~/.local/share/espial/accounts/codex-a",
                "shared": true
            },
            {
                "id": "claude-main",
                "provider": "claude",
                "label": "Claude Main",
                "home": "~/.local/share/espial/accounts/claude-main"
            }
        ]
    });
    fs::write(
        env.config_home.join("espial/config.json"),
        serde_json::to_vec_pretty(&cfg).unwrap(),
    )
    .unwrap();

    let state = json!({
        "accounts": {
            "codex-a": {
                "last_ok_at": now - 45,
                "last_attempt_at": now - 45,
                "last_ok": {
                    "plan": "plus",
                    "email": "secret.person@example.com",
                    "account_key": "acct-secret-1",
                    "windows": [
                        {
                            "name": "5h",
                            "used_pct": 25.0,
                            "resets_at": now + 3600,
                            "window_mins": 300
                        },
                        {
                            "name": "week",
                            "used_pct": 15.0,
                            "resets_at": now + 86400,
                            "window_mins": 10080
                        }
                    ],
                    "perks": [
                        {
                            "kind": "reset",
                            "label": "1 reset credit",
                            "count": 1,
                            "expires_at": now + 7200,
                            "usable": true
                        }
                    ]
                }
            },
            "claude-main": {
                "last_ok_at": now - 90,
                "last_attempt_at": now - 90,
                "error": "auth failed for secret.person@example.com Bearer supersecrettoken999 at /home/hamza/.local/share/espial/accounts/claude-main",
                "last_ok": {
                    "plan": "pro",
                    "windows": [
                        {
                            "name": "5h",
                            "used_pct": 92.0,
                            "resets_at": now + 1800,
                            "window_mins": 300
                        }
                    ]
                }
            }
        }
    });
    fs::write(
        env.data_home.join("espial/state.json"),
        serde_json::to_vec_pretty(&state).unwrap(),
    )
    .unwrap();

    let history = format!(
        "{}\n{}\n",
        json!({
            "ts": now - 3600,
            "id": "codex-a",
            "plan": "plus",
            "windows": [{"name": "5h", "used_pct": 10.0}]
        }),
        json!({
            "ts": now - 60,
            "id": "codex-a",
            "plan": "plus",
            "windows": [{"name": "5h", "used_pct": 25.0}]
        })
    );
    fs::write(env.data_home.join("espial/history.jsonl"), history).unwrap();

    let bin = env!("CARGO_BIN_EXE_espial");
    let mut child = Command::new(bin)
        .arg("mcp")
        .env("HOME", &env.home)
        .env("XDG_CONFIG_HOME", &env.config_home)
        .env("XDG_DATA_HOME", &env.data_home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    {
        let mut stdin = child.stdin.take().unwrap();
        let messages = [
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {"protocolVersion": "2025-06-18"}
            }),
            json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/list"
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {"name": "get_quota", "arguments": {}}
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {"name": "recommend_account", "arguments": {"provider": "codex"}}
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {"name": "get_alerts", "arguments": {}}
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {"name": "get_quota_history", "arguments": {"account_id": "codex-a"}}
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {"name": "get_quota", "arguments": {"live": true}}
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "resources/list"
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "resources/read",
                "params": {"uri": "espial://quota/current"}
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "resources/read",
                "params": {"uri": "espial://alerts"}
            }),
        ];
        for msg in &messages {
            writeln!(stdin, "{msg}").unwrap();
        }
    }

    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "espial mcp failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8(output.stdout).unwrap();
    // Prove zero PII or secret leakage across the entire stdio transcript.
    assert!(!stdout.contains("secret.person@example.com"));
    assert!(!stdout.contains("acct-secret-1"));
    assert!(!stdout.contains("supersecrettoken999"));
    assert!(!stdout.contains("/home/hamza"));

    let responses: Vec<Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(responses.len(), 10);
    assert_eq!(responses[0]["id"], 1);
    assert_eq!(responses[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(responses[1]["result"]["tools"].as_array().unwrap().len(), 5);
    assert_eq!(
        responses[2]["result"]["structuredContent"]["accounts"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        responses[3]["result"]["structuredContent"]["recommended"]["id"],
        "codex-a"
    );
    assert!(
        responses[4]["result"]["structuredContent"]["alert_count"]
            .as_u64()
            .unwrap()
            >= 2
    );
    assert_eq!(
        responses[5]["result"]["structuredContent"]["event_count"],
        2
    );
    assert_eq!(responses[6]["result"]["isError"], true);
    assert_eq!(
        responses[7]["result"]["resources"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        responses[8]["result"]["contents"][0]["uri"],
        "espial://quota/current"
    );
    assert_eq!(
        responses[9]["result"]["contents"][0]["uri"],
        "espial://alerts"
    );

    let audit_path = env.data_home.join("espial/mcp-audit.jsonl");
    let mode = fs::metadata(&audit_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let audit_text = fs::read_to_string(&audit_path).unwrap();
    assert!(!audit_text.contains("secret.person@example.com"));
    assert!(!audit_text.contains("supersecrettoken999"));
}

#[test]
fn mcp_print_config_emits_pure_json_to_stdout() {
    let bin = env!("CARGO_BIN_EXE_espial");
    let out = Command::new(bin)
        .args(["mcp", "--print-config"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let v: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["mcpServers"]["espial"]["args"], json!(["mcp"]));
}

#[test]
fn mcp_cache_only_does_not_create_config_file() {
    let env = TempEnv::new("mcp-readonly");
    let cfg_path = env.config_home.join("espial/config.json");
    assert!(!cfg_path.exists());

    let bin = env!("CARGO_BIN_EXE_espial");
    let mut child = Command::new(bin)
        .args(["mcp", "--no-audit"])
        .env("HOME", &env.home)
        .env("XDG_CONFIG_HOME", &env.config_home)
        .env("XDG_DATA_HOME", &env.data_home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    {
        let mut stdin = child.stdin.take().unwrap();
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":"initialize"})
        )
        .unwrap();
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_quota"}})
        )
        .unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(!cfg_path.exists());
    assert!(!env.data_home.join("espial/mcp-audit.jsonl").exists());
}

#[test]
fn mcp_multi_provider_and_balance_parity() {
    let env = TempEnv::new("mcp-multi-provider");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;

    let cfg = json!({
        "interval_secs": 300,
        "codex_app_offered": true,
        "antigravity_app_offered": true,
        "accounts": [
            {
                "id": "openrouter-main",
                "provider": "openrouter",
                "label": "OpenRouter Main"
            },
            {
                "id": "deepseek-low",
                "provider": "deepseek",
                "label": "DeepSeek Low"
            },
            {
                "id": "deepseek-high",
                "provider": "deepseek",
                "label": "DeepSeek High"
            },
            {
                "id": "deepseek-empty",
                "provider": "deepseek",
                "label": "DeepSeek Empty"
            },
            {
                "id": "kimi-zero",
                "provider": "kimi",
                "label": "Kimi Zero"
            },
            {
                "id": "custom-api",
                "provider": "custom",
                "label": "Custom API",
                "custom": {
                    "url": "https://api.example.com/quota",
                    "extract": { "balance": "balance" }
                }
            }
        ]
    });
    fs::write(
        env.config_home.join("espial/config.json"),
        serde_json::to_vec_pretty(&cfg).unwrap(),
    )
    .unwrap();

    let state = json!({
        "accounts": {
            "openrouter-main": {
                "last_ok_at": now - 30,
                "last_attempt_at": now - 30,
                "error": "auth failed sk-or-v1-secretopenrouter123456 xai-secretxai987654 github_pat_secretpat123456789",
                "last_ok": {
                    "plan": "credits",
                    "windows": [
                        { "name": "limit", "used_pct": 40.0 }
                    ],
                    "balance": {
                        "remaining": 18.0,
                        "currency": "USD",
                        "limit": 30.0,
                        "used": 12.0
                    }
                }
            },
            "deepseek-low": {
                "last_ok_at": now - 30,
                "last_attempt_at": now - 30,
                "last_ok": {
                    "windows": [],
                    "balance": { "remaining": 4.5, "currency": "USD" }
                }
            },
            "deepseek-high": {
                "last_ok_at": now - 30,
                "last_attempt_at": now - 30,
                "last_ok": {
                    "windows": [],
                    "balance": { "remaining": 25.0, "currency": "CNY" }
                }
            },
            "deepseek-empty": {
                "last_ok_at": now - 30,
                "last_attempt_at": now - 30,
                "last_ok": {
                    "windows": [],
                    "balance": { "remaining": 0.0, "currency": "USD" }
                }
            },
            "kimi-zero": {
                "last_ok_at": now - 30,
                "last_attempt_at": now - 30,
                "last_ok": {
                    "windows": [],
                    "balance": { "remaining": 0.0, "currency": "USD" }
                }
            },
            "custom-api": {
                "last_ok_at": now - 30,
                "last_attempt_at": now - 30,
                "last_ok": {
                    "windows": [],
                    "balance": { "remaining": 9.75, "currency": "EUR" }
                }
            }
        }
    });
    fs::write(
        env.data_home.join("espial/state.json"),
        serde_json::to_vec_pretty(&state).unwrap(),
    )
    .unwrap();

    let history = format!(
        "{}\n{}\n{}\n",
        json!({
            "ts": now - 3600,
            "id": "openrouter-main",
            "plan": "credits",
            "windows": [{ "name": "limit", "used_pct": 25.0 }],
            "balance": { "remaining": 22.5, "currency": "USD", "limit": 30.0, "used": 7.5 }
        }),
        json!({
            "ts": now - 60,
            "id": "openrouter-main",
            "plan": "credits",
            "windows": [{ "name": "limit", "used_pct": 40.0 }],
            "balance": { "remaining": 18.0, "currency": "USD", "limit": 30.0, "used": 12.0 }
        }),
        json!({
            "ts": now - 60,
            "id": "deepseek-high",
            "windows": [],
            "balance": { "remaining": 25.0, "currency": "CNY" }
        })
    );
    fs::write(env.data_home.join("espial/history.jsonl"), history).unwrap();

    let bin = env!("CARGO_BIN_EXE_espial");
    let mut child = Command::new(bin)
        .arg("mcp")
        .env("HOME", &env.home)
        .env("XDG_CONFIG_HOME", &env.config_home)
        .env("XDG_DATA_HOME", &env.data_home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    {
        let mut stdin = child.stdin.take().unwrap();
        let messages = [
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": "2025-06-18" }
            }),
            json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/list"
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "get_quota", "arguments": {} }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": { "name": "get_quota", "arguments": { "provider": "deepseek" } }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": { "name": "get_quota", "arguments": { "provider": "custom" } }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": { "name": "recommend_account", "arguments": { "provider": "deepseek" } }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": { "name": "get_alerts", "arguments": {} }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "tools/call",
                "params": { "name": "get_quota_history", "arguments": { "provider": "openrouter" } }
            }),
        ];
        for msg in &messages {
            writeln!(stdin, "{msg}").unwrap();
        }
    }

    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "espial mcp failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains("sk-or-v1-secretopenrouter123456"));
    assert!(!stdout.contains("xai-secretxai987654"));
    assert!(!stdout.contains("github_pat_secretpat123456789"));

    let responses: Vec<Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(responses.len(), 8);

    // tools/list exposes all 8 provider ids.
    let expected_providers = json!([
        "codex",
        "antigravity",
        "claude",
        "zai",
        "openrouter",
        "deepseek",
        "kimi",
        "custom"
    ]);
    let tools = responses[1]["result"]["tools"].as_array().unwrap();
    for tool_name in ["get_quota", "recommend_account", "get_quota_history"] {
        let tool = tools.iter().find(|t| t["name"] == tool_name).unwrap();
        assert_eq!(
            tool["inputSchema"]["properties"]["provider"]["enum"],
            expected_providers
        );
    }

    // get_quota returns all new providers with balance fields and redacted error.
    let all_accounts = responses[2]["result"]["structuredContent"]["accounts"]
        .as_array()
        .unwrap();
    assert_eq!(all_accounts.len(), 6);
    for prov in ["openrouter", "deepseek", "kimi", "custom"] {
        let acc = all_accounts.iter().find(|a| a["provider"] == prov).unwrap();
        assert!(acc["balance"]["remaining"].as_f64().is_some());
        assert!(acc["balance"]["currency"].as_str().is_some());
    }
    let or_acc = all_accounts
        .iter()
        .find(|a| a["id"] == "openrouter-main")
        .unwrap();
    assert_eq!(
        or_acc["error"],
        "auth failed [redacted] [redacted] [redacted]"
    );

    // get_quota provider filters for deepseek and custom.
    let ds_accounts = responses[3]["result"]["structuredContent"]["accounts"]
        .as_array()
        .unwrap();
    assert_eq!(ds_accounts.len(), 3);
    assert!(ds_accounts.iter().all(|a| a["provider"] == "deepseek"));

    let custom_accounts = responses[4]["result"]["structuredContent"]["accounts"]
        .as_array()
        .unwrap();
    assert_eq!(custom_accounts.len(), 1);
    assert_eq!(custom_accounts[0]["id"], "custom-api");
    assert_eq!(custom_accounts[0]["balance"]["remaining"], 9.75);
    assert_eq!(custom_accounts[0]["balance"]["currency"], "EUR");

    // recommend_account ranks funded balance-only accounts and omits exhausted ones.
    let rec = &responses[5]["result"]["structuredContent"];
    assert_eq!(rec["recommended"]["id"], "deepseek-high");
    let candidates = rec["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0]["id"], "deepseek-high");
    assert_eq!(candidates[1]["id"], "deepseek-low");
    assert!(!candidates.iter().any(|c| c["id"] == "deepseek-empty"));

    // get_alerts emits exhausted alert for zero-balance kimi account.
    let alerts = responses[6]["result"]["structuredContent"]["alerts"]
        .as_array()
        .unwrap();
    assert!(alerts.iter().any(|a| {
        a["account_id"] == "kimi-zero"
            && a["provider"] == "kimi"
            && a["kind"] == "exhausted"
            && a["severity"] == "critical"
    }));

    // get_quota_history filters by openrouter and preserves balance objects.
    let hist = &responses[7]["result"]["structuredContent"];
    assert_eq!(hist["event_count"], 2);
    let events = hist["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    for ev in events {
        assert_eq!(ev["provider"], "openrouter");
        assert!(ev["balance"]["remaining"].as_f64().is_some());
        assert_eq!(ev["balance"]["currency"], "USD");
    }

    let audit_path = env.data_home.join("espial/mcp-audit.jsonl");
    let mode = fs::metadata(&audit_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let audit_text = fs::read_to_string(&audit_path).unwrap();
    assert!(!audit_text.contains("sk-or-v1-secretopenrouter123456"));
    assert!(!audit_text.contains("xai-secretxai987654"));
    assert!(!audit_text.contains("github_pat_secretpat123456789"));
}

#[test]
fn mcp_get_usage_report_cache_only_and_bounds() {
    let env = TempEnv::new("mcp-usage-report");
    let bin = env!("CARGO_BIN_EXE_espial");
    let cache_path = env.data_home.join("espial/usage-cache.json");

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let z = now.div_euclid(86_400) + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    let today = format!("{y:04}-{m:02}-{d:02}");

    // Seed a local Claude log with secret prompt/folder name.
    let proj = env.home.join(".claude/projects/secret-proj-name-77");
    fs::create_dir_all(&proj).unwrap();
    fs::write(
        proj.join("s.jsonl"),
        format!(
            concat!(
                r#"{{"type":"assistant","cwd":"/home/alice/secret-proj-name-77","timestamp":"{d}T10:00:00Z","message":{{"id":"u1","model":"claude-sonnet-5-6","content":[{{"type":"text","text":"TOP_SECRET_PROMPT_88"}}],"usage":{{"input_tokens":2000,"output_tokens":500,"cache_read_input_tokens":8000,"cache_creation_input_tokens":0}}}}}}"#,
                "\n",
                r#"{{"type":"assistant","timestamp":"{d}T10:01:00Z","message":{{"id":"u2","model":"claude-haiku-5-5","usage":{{"input_tokens":100,"output_tokens":50,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}}}}"#,
                "\n"
            ),
            d = today
        ),
    )
    .unwrap();

    // 1. Before any scan, MCP must remain strictly cache-only (no cache file created).
    let call_mcp = |msgs: &[Value]| -> (Vec<Value>, String) {
        let mut child = Command::new(bin)
            .arg("mcp")
            .env("HOME", &env.home)
            .env("XDG_CONFIG_HOME", &env.config_home)
            .env("XDG_DATA_HOME", &env.data_home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        {
            let mut stdin = child.stdin.take().unwrap();
            for m in msgs {
                writeln!(stdin, "{m}").unwrap();
            }
        }
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert!(out.stderr.is_empty());
        let stdout = String::from_utf8(out.stdout).unwrap();
        let res = stdout
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        (res, stdout)
    };

    let (res0, raw0) = call_mcp(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_usage_report","arguments":{"period":"today"}}}),
    ]);
    assert_eq!(
        res0[1]["result"]["structuredContent"]["cache_present"],
        false
    );
    assert_eq!(res0[1]["result"]["structuredContent"]["source"], "cache");
    assert!(!cache_path.exists());
    assert!(!raw0.contains("TOP_SECRET_PROMPT_88"));
    assert!(!raw0.contains("secret-proj-name-77"));

    // 2. Populate cache via `espial report`, then query via MCP with filters & limit.
    let rep = Command::new(bin)
        .args(["report", "--today", "--format", "json"])
        .env("HOME", &env.home)
        .env("XDG_CONFIG_HOME", &env.config_home)
        .env("XDG_DATA_HOME", &env.data_home)
        .output()
        .unwrap();
    assert!(rep.status.success());
    assert!(cache_path.exists());

    let (res1, raw1) = call_mcp(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_usage_report","arguments":{"period":"today","group_by":"model","provider":"claude","limit":1}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_usage_report","arguments":{"since":today,"group_by":"provider","include_overview":true}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"get_usage_report","arguments":{"period":"today","extra":true}}}),
    ]);
    assert!(!raw1.contains("TOP_SECRET_PROMPT_88"));
    assert!(!raw1.contains("secret-proj-name-77"));
    assert!(!raw1.contains("/home/alice"));

    let by_model = &res1[1]["result"]["structuredContent"];
    assert_eq!(by_model["cache_present"], true);
    assert_eq!(by_model["truncated"], true);
    assert_eq!(by_model["total_rows"], 2);
    assert_eq!(by_model["rows"].as_array().unwrap().len(), 1);
    assert_eq!(by_model["rows"][0]["key"], "claude-sonnet-5-6");
    assert_eq!(by_model["cost_basis"], "api_equivalent_estimate");
    assert!(by_model["comparison"].is_object());
    assert!(by_model["cache_savings"].is_object());
    assert!(by_model["stats"].is_object());
    assert!(by_model["unpriced_models"].is_array());
    assert!(by_model.get("overview").is_none());

    let by_prov = &res1[2]["result"]["structuredContent"];
    assert_eq!(by_prov["rows"][0]["key"], "claude");
    assert_eq!(by_prov["totals"]["total_tokens"], 10_650);
    assert!(by_prov["overview"]["daily"].is_array());
    assert!(by_prov["overview"]["recent_7d"].as_array().unwrap().len() == 7);
    assert_eq!(by_prov["overview"]["providers"][0]["key"], "claude");
    assert!(by_prov["overview"]["models"].as_array().unwrap().len() == 2);

    assert_eq!(res1[3]["error"]["code"], -32602);
    let audit_path = env.data_home.join("espial/mcp-audit.jsonl");
    assert_eq!(
        fs::metadata(&audit_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}
