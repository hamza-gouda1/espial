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
    assert_eq!(responses[1]["result"]["tools"].as_array().unwrap().len(), 4);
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
