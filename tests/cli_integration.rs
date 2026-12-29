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

    for sub in ["add", "doctor", "mcp", "config", "service", "report"] {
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

fn utc_today_ymd() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let z = secs.div_euclid(86_400) + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

#[test]
fn report_cli_formats_periods_pricing_overrides_and_privacy() {
    use std::os::unix::fs::PermissionsExt;

    let env = TempEnv::new("report");
    let today = utc_today_ymd();

    // Claude fixture with duplicate message.id blocks and secret prompt/folder name.
    let claude_dir = env.home.join(".claude/projects/secret-client-proj-42");
    fs::create_dir_all(&claude_dir).unwrap();
    fs::write(
        claude_dir.join("sess.jsonl"),
        format!(
            concat!(
                r#"{{"type":"assistant","cwd":"/home/x/secret-client-proj-42","timestamp":"{d}T10:00:00Z","message":{{"id":"m1","model":"claude-sonnet-5-6","content":[{{"type":"text","text":"SECRET_PROMPT_XYZ Bearer sk-secret-999 alice@example.com"}}],"usage":{{"input_tokens":100000,"output_tokens":50000,"cache_read_input_tokens":900000,"cache_creation_input_tokens":0}}}}}}"#,
                "\n",
                r#"{{"type":"assistant","timestamp":"{d}T10:00:02Z","message":{{"id":"m1","model":"claude-sonnet-5-6","usage":{{"input_tokens":100000,"output_tokens":50000,"cache_read_input_tokens":900000,"cache_creation_input_tokens":0}}}}}}"#,
                "\n"
            ),
            d = today
        ),
    )
    .unwrap();

    // Codex fixture with rate-limit rebroadcast.
    let codex_dir = env.home.join(".codex/sessions/2026/12/28");
    fs::create_dir_all(&codex_dir).unwrap();
    fs::write(
        codex_dir.join("rollout.jsonl"),
        format!(
            concat!(
                r#"{{"type":"turn_context","timestamp":"{d}T09:00:00Z","payload":{{"model":"gpt-5-codex"}}}}"#,
                "\n",
                r#"{{"type":"event_msg","timestamp":"{d}T09:00:05Z","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":100000,"cached_input_tokens":50000,"output_tokens":10000,"reasoning_output_tokens":2000,"total_tokens":110000}},"last_token_usage":{{"input_tokens":100000,"cached_input_tokens":50000,"output_tokens":10000,"reasoning_output_tokens":2000,"total_tokens":110000}}}}}}}}"#,
                "\n",
                r#"{{"type":"event_msg","timestamp":"{d}T09:00:06Z","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":100000,"cached_input_tokens":50000,"output_tokens":10000,"reasoning_output_tokens":2000,"total_tokens":110000}},"last_token_usage":{{"input_tokens":100000,"cached_input_tokens":50000,"output_tokens":10000,"reasoning_output_tokens":2000,"total_tokens":110000}}}}}}}}"#,
                "\n"
            ),
            d = today
        ),
    )
    .unwrap();

    // Antigravity fixture with unpriced internal model + CHECKPOINT compaction call.
    let ag_dir = env
        .home
        .join(".gemini/antigravity/brain/conv-1/.system_generated/logs");
    fs::create_dir_all(&ag_dir).unwrap();
    fs::write(
        ag_dir.join("transcript.jsonl"),
        format!(
            concat!(
                r#"{{"type":"PLANNER_RESPONSE","step_index":1,"created_at":"{d}T11:00:00Z","model":"gemini-4-neon-xhigh","input_tokens":10000,"output_tokens":5000,"cache_read_tokens":20000}}"#,
                "\n",
                r#"{{"type":"CHECKPOINT","step_index":2,"created_at":"{d}T11:05:00Z","model":null,"input_tokens":2000,"output_tokens":1000,"cache_read_tokens":0}}"#,
                "\n"
            ),
            d = today
        ),
    )
    .unwrap();

    // Invalid flag combinations fail cleanly.
    for bad in [
        &["report", "--today", "--week"][..],
        &["report", "--since", "2026-02-30"][..],
        &["report", "--by", "bogus"][..],
        &["report", "--format", "xml"][..],
        &["report", "--provider", "openai"][..],
    ] {
        assert!(
            !run_espial(&env, bad).status.success(),
            "expected failure for {bad:?}"
        );
    }

    // --cached before any scan reports cache_present: false and writes no cache file.
    let cache_path = env.data_home.join("espial/usage-cache.json");
    let pre = run_espial(&env, &["report", "--cached", "--today", "--format", "json"]);
    assert!(pre.status.success());
    let pre_v: Value = serde_json::from_slice(&pre.stdout).unwrap();
    assert_eq!(pre_v["cache_present"], false);
    assert!(!cache_path.exists());

    // Live scan builds 0600 dev:ino cache and strips secrets/paths.
    let j_out = run_espial(
        &env,
        &["report", "--today", "--by", "model", "--format", "json"],
    );
    assert!(
        j_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&j_out.stderr)
    );
    let mode = fs::metadata(&cache_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let raw_cache = fs::read_to_string(&cache_path).unwrap();
    for forbidden in [
        "secret-client-proj-42",
        "SECRET_PROMPT_XYZ",
        "sk-secret-999",
        "alice@example.com",
        "sess.jsonl",
    ] {
        assert!(!raw_cache.contains(forbidden), "cache leaked {forbidden}");
    }

    let jv: Value = serde_json::from_slice(&j_out.stdout).unwrap();
    assert_eq!(jv["cost_basis"], "api_equivalent_estimate");
    assert!(jv["cost_disclaimer"]
        .as_str()
        .unwrap()
        .contains("API-equivalent estimate"));
    let rows = jv["rows"].as_array().unwrap();
    let claude = rows
        .iter()
        .find(|r| r["key"] == "claude-sonnet-5-6")
        .unwrap();
    assert_eq!(claude["input_tokens"], 100_000);
    assert_eq!(claude["output_tokens"], 50_000);
    assert_eq!(claude["cache_read_tokens"], 900_000);
    assert_eq!(claude["requests"], 1);
    assert_eq!(claude["cache_hit_pct"], 90.0);
    // claude-sonnet-5-6: 0.1*2 + 0.05*10 + 0.9*0.1 = 0.79
    assert!((claude["estimated_cost_usd"].as_f64().unwrap() - 0.79).abs() < 1e-4);

    let neon = rows
        .iter()
        .find(|r| r["key"] == "gemini-4-neon-xhigh")
        .unwrap();
    assert_eq!(neon["estimated_cost_usd"], Value::Null);
    assert_eq!(neon["unpriced_tokens"], 35_000);
    let ckpt = rows
        .iter()
        .find(|r| r["key"] == "antigravity-checkpoint")
        .unwrap();
    assert_eq!(ckpt["unpriced_tokens"], 3_000);
    assert_eq!(jv["totals"]["unpriced_tokens"], 38_000);

    // Table, CSV, and Markdown formats all render cleanly with disclaimer.
    let tbl = run_espial(
        &env,
        &["report", "--week", "--by", "model", "--format", "table"],
    );
    assert!(tbl.status.success());
    let tbl_s = String::from_utf8(tbl.stdout).unwrap();
    assert!(tbl_s.contains("API-equivalent estimate"));
    assert!(tbl_s.contains("claude-sonnet-5-6"));
    assert!(tbl_s.contains("gemini-4-neon-xhigh"));
    assert!(tbl_s.contains("—"));

    let csv = run_espial(
        &env,
        &[
            "report", "--since", &today, "--by", "provider", "--format", "csv",
        ],
    );
    assert!(csv.status.success());
    let csv_s = String::from_utf8(csv.stdout).unwrap();
    assert!(csv_s.starts_with("key,input_tokens,output_tokens,"));
    assert!(csv_s.contains("api_equivalent_estimate"));
    assert!(csv_s.contains("claude,"));
    assert!(csv_s.contains("codex,"));
    assert!(csv_s.contains("antigravity,"));

    let md = run_espial(
        &env,
        &["report", "--month", "--by", "model", "--format", "md"],
    );
    assert!(md.status.success());
    let md_s = String::from_utf8(md.stdout).unwrap();
    assert!(md_s.contains("| Model |"));
    assert!(md_s.contains("**Total**"));
    assert!(md_s.contains("API-equivalent estimate"));

    // Add pricing override -> previously unpriced internal models become priced!
    fs::write(
        env.config_home.join("espial/pricing.json"),
        r#"{"models":{"gemini-4-neon-xhigh":{"input_per_mtok":1.0,"output_per_mtok":5.0,"cache_read_per_mtok":0.1},"antigravity-checkpoint":{"input_per_mtok":1.0,"output_per_mtok":1.0}}}"#,
    )
    .unwrap();
    let j2 = run_espial(
        &env,
        &[
            "report", "--cached", "--today", "--by", "model", "--format", "json",
        ],
    );
    assert!(j2.status.success());
    let jv2: Value = serde_json::from_slice(&j2.stdout).unwrap();
    assert_eq!(jv2["totals"]["unpriced_tokens"], 0);
    let neon2 = jv2["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["key"] == "gemini-4-neon-xhigh")
        .unwrap();
    // 0.01*1.0 + 0.005*5.0 + 0.02*0.1 = 0.037
    assert!((neon2["estimated_cost_usd"].as_f64().unwrap() - 0.037).abs() < 1e-4);

    // `espial --cached --json` exposes compact `usage_today` summary from cached stats.
    let status_json = run_espial(&env, &["--cached", "--json"]);
    assert!(status_json.status.success());
    let sv: Value = serde_json::from_slice(&status_json.stdout).unwrap();
    let ut = &sv["usage_today"];
    assert_eq!(ut["date"], today);
    assert_eq!(ut["cost_basis"], "api_equivalent_estimate");
    assert_eq!(ut["total_tokens"], 1_050_000 + 110_000 + 38_000);
    assert_eq!(ut["week_total_tokens"], 1_050_000 + 110_000 + 38_000);

    // Budget config commands persist cleanly and appear in `config --json` and `--cached --json`.
    assert!(run_espial(&env, &["config", "set-token-budget", "200M"])
        .status
        .success());
    assert!(run_espial(&env, &["config", "set-cost-budget", "15.50"])
        .status
        .success());
    assert!(!run_espial(&env, &["config", "set-token-budget", "-5"])
        .status
        .success());
    assert!(!run_espial(&env, &["config", "set-cost-budget", "NaN"])
        .status
        .success());

    let cfg_json = run_espial(&env, &["config", "--json"]);
    assert!(cfg_json.status.success());
    let cv: Value = serde_json::from_slice(&cfg_json.stdout).unwrap();
    assert_eq!(cv["daily_token_budget"], 200_000_000);
    assert_eq!(cv["daily_cost_budget_usd"], 15.5);

    let sv_budget: Value =
        serde_json::from_slice(&run_espial(&env, &["--cached", "--json"]).stdout).unwrap();
    assert_eq!(sv_budget["config"]["daily_token_budget"], 200_000_000);
    assert_eq!(sv_budget["config"]["daily_cost_budget_usd"], 15.5);

    // `espial report --overview` rejects `--by` and `--format csv`.
    assert!(
        !run_espial(&env, &["report", "--overview", "--by", "model"])
            .status
            .success()
    );
    assert!(
        !run_espial(&env, &["report", "--overview", "--format", "csv"])
            .status
            .success()
    );
    assert!(!run_espial(&env, &["report", "--since", "2099-01-01"])
        .status
        .success());

    // `espial report --overview --cached` supports json, table, and md.
    let ov_j_out = run_espial(
        &env,
        &[
            "report",
            "--overview",
            "--cached",
            "--week",
            "--format",
            "json",
        ],
    );
    assert!(ov_j_out.status.success());
    let ov_j: Value = serde_json::from_slice(&ov_j_out.stdout).unwrap();
    assert_eq!(ov_j["cache_present"], true);
    assert_eq!(ov_j["period"], "week");
    assert_eq!(ov_j["budgets"]["daily_token_budget"], 200_000_000);
    assert_eq!(ov_j["daily"].as_array().unwrap().len(), 7);
    assert!(ov_j["comparison"]["kind"].as_str().is_some());
    assert!(ov_j["cache_savings"]["estimated_saved_usd"]
        .as_f64()
        .is_some());

    let ov_t_out = run_espial(&env, &["report", "--overview", "--cached", "--today"]);
    assert!(ov_t_out.status.success());
    let ov_t = String::from_utf8(ov_t_out.stdout).unwrap();
    assert!(ov_t.contains("USAGE OVERVIEW"));
    assert!(ov_t.contains("DAILY BUDGETS"));
    assert!(ov_t.contains("BY PROVIDER"));
    assert!(ov_t.contains("TOP MODELS"));

    let ov_md_out = run_espial(
        &env,
        &[
            "report",
            "--overview",
            "--cached",
            "--week",
            "--provider",
            "claude",
            "--format",
            "md",
        ],
    );
    assert!(ov_md_out.status.success());
    let ov_md = String::from_utf8(ov_md_out.stdout).unwrap();
    assert!(ov_md.contains("## Usage Overview:"));
    assert!(ov_md.contains("### By Provider"));
    assert!(ov_md.contains("### Top Models"));

    assert!(run_espial(&env, &["config", "set-token-budget", "off"])
        .status
        .success());
    assert!(run_espial(&env, &["config", "set-cost-budget", "off"])
        .status
        .success());
    let cv_off: Value =
        serde_json::from_slice(&run_espial(&env, &["config", "--json"]).stdout).unwrap();
    assert_eq!(cv_off["daily_token_budget"], Value::Null);
    assert_eq!(cv_off["daily_cost_budget_usd"], Value::Null);
}

#[test]
fn recommend_and_table_clarify_offline_refilled_vs_partial_cached() {
    let env = TempEnv::new("offline-wording");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let four_days_ago = now - (4 * 86_400 + 15 * 3600);
    let three_hours_ago = now - (3 * 3600 + 10 * 60);

    let cfg = json!({
        "interval_secs": 300,
        "codex_app_offered": true,
        "antigravity_app_offered": true,
        "accounts": [
            {
                "id": "antigravity-app",
                "provider": "antigravity",
                "label": "Antigravity (app login)",
                "shared": true
            },
            {
                "id": "antigravity-1",
                "provider": "antigravity",
                "label": "AG Work",
                "shared": true,
                "email": "work@example.com"
            },
            {
                "id": "antigravity-2",
                "provider": "antigravity",
                "label": "AG Personal",
                "shared": true,
                "email": "personal@example.com"
            },
            {
                "id": "antigravity-3",
                "provider": "antigravity",
                "label": "AG Archive",
                "shared": true,
                "email": "archive@example.com"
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
            "antigravity-app": {
                "last_ok_at": now - 60,
                "last_attempt_at": now - 60,
                "last_ok": {
                    "plan": "pro",
                    "account_key": "work@example.com",
                    "windows": [
                        { "name": "5h", "used_pct": 70.0, "resets_at": now + 10000 },
                        { "name": "week", "used_pct": 50.0, "resets_at": now + 300000 }
                    ]
                }
            },
            "antigravity-1": {
                "last_ok_at": now - 60,
                "last_attempt_at": now - 60,
                "last_ok": {
                    "plan": "pro",
                    "account_key": "work@example.com",
                    "windows": [
                        { "name": "5h", "used_pct": 70.0, "resets_at": now + 10000 },
                        { "name": "week", "used_pct": 50.0, "resets_at": now + 300000 }
                    ]
                }
            },
            "antigravity-2": {
                "last_ok_at": four_days_ago,
                "last_attempt_at": now - 60,
                "offline": "not the account open in Antigravity",
                "last_ok": {
                    "plan": "pro",
                    "account_key": "personal@example.com",
                    "windows": [
                        { "name": "5h", "used_pct": 80.0, "resets_at": now - 3600 },
                        { "name": "week", "used_pct": 90.0, "resets_at": now - 1800 }
                    ]
                }
            },
            "antigravity-3": {
                "last_ok_at": three_hours_ago,
                "last_attempt_at": now - 60,
                "offline": "not the account open in Antigravity",
                "last_ok": {
                    "plan": "pro",
                    "account_key": "archive@example.com",
                    "windows": [
                        { "name": "5h", "used_pct": 20.0, "resets_at": now + 12000 },
                        { "name": "week", "used_pct": 28.0, "resets_at": now + 300000 }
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

    let rec_txt =
        String::from_utf8(run_espial(&env, &["recommend", "--provider", "antigravity"]).stdout)
            .unwrap();
    assert!(!rec_txt.contains("(last seen)"), "text was: {rec_txt}");
    assert!(
        rec_txt.contains("AG Personal") && rec_txt.contains("est. refilled (checked 4d 15h ago)"),
        "text was: {rec_txt}"
    );
    assert!(
        rec_txt.contains("AG Archive") && rec_txt.contains("cached 3h 10m ago"),
        "text was: {rec_txt}"
    );

    let rec_json: Value = serde_json::from_slice(
        &run_espial(&env, &["recommend", "--provider", "antigravity", "--json"]).stdout,
    )
    .unwrap();
    assert_eq!(rec_json["recommended"]["id"], "antigravity-2");
    assert_eq!(rec_json["recommended"]["estimated_refilled"], true);
    assert_eq!(rec_json["recommended"]["checked_at"], four_days_ago);
    let archive = rec_json["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "antigravity-3")
        .unwrap();
    assert_eq!(archive["estimated_refilled"], false);
    assert_eq!(archive["checked_at"], three_hours_ago);

    let tbl = String::from_utf8(run_espial(&env, &["--cached"]).stdout).unwrap();
    assert!(!tbl.contains("last seen)"), "table was: {tbl}");
    assert!(tbl.contains("est. refilled"), "table was: {tbl}");
    assert!(tbl.contains("checked 4d 15h ago"), "table was: {tbl}");
}
