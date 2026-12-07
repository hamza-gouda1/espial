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
