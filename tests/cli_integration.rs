// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later

use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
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
            std::env::temp_dir().join(format!("espial-cli-{name}-{}-{nanos}", std::process::id()));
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

fn run_espial(env: &TempEnv, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_espial"))
        .args(args)
        .env("HOME", &env.home)
        .env("XDG_CONFIG_HOME", &env.config_home)
        .env("XDG_DATA_HOME", &env.data_home)
        .output()
        .unwrap()
}

#[test]
fn subcommand_help_and_flag_validation() {
    let env = TempEnv::new("flags");

    for sub in ["add", "doctor", "mcp", "config", "service"] {
        let out = run_espial(&env, &[sub, "--help"]);
        assert!(out.status.success(), "{sub} --help failed");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("USAGE"));
    }

    let both = run_espial(&env, &["--cached", "--live"]);
    assert!(!both.status.success());

    let missing_only = run_espial(&env, &["--cached", "--only", "nope"]);
    assert!(!missing_only.status.success());
}

#[test]
fn doctor_json_and_rename_with_double_dash() {
    let env = TempEnv::new("doctor-rename");
    let cfg = json!({
        "interval_secs": 300,
        "codex_app_offered": true,
        "antigravity_app_offered": true,
        "accounts": [
            {
                "id": "zai-main",
                "provider": "zai",
                "label": "Z.ai Main"
            }
        ]
    });
    fs::write(
        env.config_home.join("espial/config.json"),
        serde_json::to_vec_pretty(&cfg).unwrap(),
    )
    .unwrap();

    // Rename using `--` so a leading `-` label is accepted safely.
    let ren = run_espial(&env, &["rename", "--", "zai-main", "-work-zai"]);
    assert!(
        ren.status.success(),
        "rename failed: {}",
        String::from_utf8_lossy(&ren.stderr)
    );
    let list = run_espial(&env, &["--cached", "--json"]);
    assert!(list.status.success());
    let v: Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(v["accounts"][0]["label"], "-work-zai");

    // Doctor emits structured JSON checks without exposing any secret values.
    let doc = run_espial(&env, &["doctor", "--json"]);
    let dv: Value = serde_json::from_slice(&doc.stdout).unwrap();
    assert_eq!(dv["version"], env!("CARGO_PKG_VERSION"));
    let checks = dv["checks"].as_array().unwrap();
    assert!(checks.iter().any(|c| c["name"] == "config"));
    assert!(checks
        .iter()
        .any(|c| c["name"] == "mcp" && c["status"] == "pass"));
}

#[test]
fn multi_provider_balance_recommend_and_custom_validation() {
    let env = TempEnv::new("multi-provider");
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
                "id": "kimi-main",
                "provider": "kimi",
                "label": "Kimi Main"
            },
            {
                "id": "custom-api",
                "provider": "custom",
                "label": "Custom API",
                "custom": {
                    "url": "https://api.example.com/quota",
                    "no_auth": true,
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
                    "balance": { "remaining": 25.0, "currency": "USD" }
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
            "kimi-main": {
                "last_ok_at": now - 30,
                "last_attempt_at": now - 30,
                "last_ok": {
                    "windows": [],
                    "balance": { "remaining": 7.25, "currency": "CNY" }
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

    // --cached --json emits all 8 provider metadata entries and balance fields.
    let cached_json = run_espial(&env, &["--cached", "--json"]);
    assert!(cached_json.status.success());
    let v: Value = serde_json::from_slice(&cached_json.stdout).unwrap();
    let provider_ids: Vec<&str> = v["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        provider_ids,
        vec![
            "codex",
            "antigravity",
            "claude",
            "zai",
            "openrouter",
            "deepseek",
            "kimi",
            "custom"
        ]
    );
    let accounts = v["accounts"].as_array().unwrap();
    let or_acc = accounts
        .iter()
        .find(|a| a["id"] == "openrouter-main")
        .unwrap();
    assert_eq!(or_acc["balance"]["remaining"], 18.0);
    assert_eq!(or_acc["balance"]["currency"], "USD");
    let ds_acc = accounts
        .iter()
        .find(|a| a["id"] == "deepseek-high")
        .unwrap();
    assert_eq!(ds_acc["balance"]["remaining"], 25.0);
    assert_eq!(ds_acc["headroom"], Value::Null);

    // --cached table renders "$X.XX left" for DeepSeek and a percentage bar for OpenRouter.
    let table_out = run_espial(&env, &["--cached"]);
    assert!(table_out.status.success());
    let table = String::from_utf8(table_out.stdout).unwrap();
    let ds_line = table
        .lines()
        .find(|l| l.contains("DeepSeek High"))
        .expect("missing DeepSeek High row");
    assert!(ds_line.contains("$25.00 left"), "row was: {ds_line}");
    let or_line = table
        .lines()
        .find(|l| l.contains("OpenRouter Main"))
        .expect("missing OpenRouter Main row");
    assert!(
        or_line.contains("60%") && or_line.contains('█') && or_line.contains("$18.00 left"),
        "row was: {or_line}"
    );

    // recommend --json and recommend --provider deepseek rank balance accounts cleanly.
    let rec_json_out = run_espial(&env, &["recommend", "--json"]);
    assert!(rec_json_out.status.success());
    let rec_json: Value = serde_json::from_slice(&rec_json_out.stdout).unwrap();
    assert_eq!(rec_json["recommended"]["id"], "openrouter-main");
    let rec_ids: Vec<&str> = rec_json["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert!(!rec_ids.contains(&"deepseek-empty"));
    let hi_pos = rec_ids
        .iter()
        .position(|&id| id == "deepseek-high")
        .unwrap();
    let lo_pos = rec_ids.iter().position(|&id| id == "deepseek-low").unwrap();
    assert!(hi_pos < lo_pos);

    let rec_ds_out = run_espial(&env, &["recommend", "--provider", "deepseek"]);
    assert!(rec_ds_out.status.success());
    let rec_ds = String::from_utf8(rec_ds_out.stdout).unwrap();
    let hi_idx = rec_ds
        .find("DeepSeek High")
        .expect("missing DeepSeek High in recommend output");
    let lo_idx = rec_ds
        .find("DeepSeek Low")
        .expect("missing DeepSeek Low in recommend output");
    assert!(hi_idx < lo_idx);
    assert!(rec_ds.contains("$25.00 left"));
    assert!(rec_ds.contains("$4.50 left"));
    assert!(!rec_ds.contains("DeepSeek Empty"));

    // add custom rejects non-localhost HTTP URLs.
    let bad_add = run_espial(
        &env,
        &["add", "custom", "test", "--url", "http://evil.com/quota"],
    );
    assert!(!bad_add.status.success());
    let bad_stderr = String::from_utf8_lossy(&bad_add.stderr);
    assert!(bad_stderr.contains("https://"), "stderr was: {bad_stderr}");

    // doctor --json passes custom check for valid https:// URL and fails for invalid URL.
    let good_doc = run_espial(&env, &["doctor", "--json"]);
    let good_dv: Value = serde_json::from_slice(&good_doc.stdout).unwrap();
    assert!(good_dv["checks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["name"] == "custom" && c["status"] == "pass"));

    let bad_cfg = json!({
        "interval_secs": 300,
        "codex_app_offered": true,
        "antigravity_app_offered": true,
        "accounts": [
            {
                "id": "custom-bad",
                "provider": "custom",
                "label": "Custom Bad",
                "custom": {
                    "url": "http://evil.com/quota",
                    "no_auth": true
                }
            }
        ]
    });
    fs::write(
        env.config_home.join("espial/config.json"),
        serde_json::to_vec_pretty(&bad_cfg).unwrap(),
    )
    .unwrap();
    let bad_doc = run_espial(&env, &["doctor", "--json"]);
    assert!(!bad_doc.status.success());
    let bad_dv: Value = serde_json::from_slice(&bad_doc.stdout).unwrap();
    assert_eq!(bad_dv["ok"], false);
    assert!(bad_dv["checks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["name"] == "custom" && c["status"] == "fail"));
}
