// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! The account list: `~/.config/espial/config.json`.

use crate::providers::custom::CustomConfig;
pub use crate::providers::Provider;
use crate::util;
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Account {
    pub id: String,
    pub provider: Provider,
    pub label: String,
    /// Folder holding this account's own login (Codex / Claude). Z.ai keys live in the keyring.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    /// The login belongs to an app (the Codex app's `~/.codex`), not to espial:
    /// espial reads it through the official CLI but never signs it in or out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
    /// For an Antigravity account remembered from the app: which Google account it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// Hidden from the top bar, menu, default CLI output, alerts, and background polling.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// Optional region override for multi-region API providers (e.g. Kimi: "global" or "cn").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// Declarative HTTP configuration for `Provider::Custom`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<CustomConfig>,
}

impl Account {
    pub fn home_path(&self) -> Option<PathBuf> {
        self.home.as_deref().map(util::expand)
    }

    /// The app's own current login (e.g. `codex-app`, `antigravity-app`), rather than one account.
    pub fn is_app_source(&self) -> bool {
        self.shared && self.email.is_none()
    }
}

#[derive(Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_interval")]
    pub interval_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_bin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_bin: Option<String>,
    /// Set once the Codex app's login has been offered, so removing it sticks.
    #[serde(default)]
    pub codex_app_offered: bool,
    /// Same, for the Antigravity app's own login (read through its local server).
    #[serde(default)]
    pub antigravity_app_offered: bool,
    /// Antigravity quota pools to show ("Gemini", "Claude/GPT"). Empty shows all.
    #[serde(default = "default_antigravity_pools")]
    pub antigravity_pools: Vec<String>,
    /// Antigravity accounts removed with `espial remove`: not remembered again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub antigravity_forgotten: Vec<String>,
    /// Optional daily total-token budget (disabled when `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_token_budget: Option<u64>,
    /// Optional daily API-equivalent USD cost budget (disabled when `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_cost_budget_usd: Option<f64>,
    #[serde(default)]
    pub accounts: Vec<Account>,
}

const MAX_DAILY_TOKEN_BUDGET: u64 = 1_000_000_000_000;
const MAX_DAILY_COST_BUDGET_USD: f64 = 100_000.0;

/// Parse a daily token budget such as `"off"`, `"0"`, `"200M"`, `"1.5B"`, or `"500000"`.
pub fn parse_token_budget(raw: &str) -> Result<Option<u64>, String> {
    let s = raw.trim().replace([',', '_'], "");
    let lower = s.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "off" | "none" | "disable" | "disabled" | "0"
    ) {
        return Ok(None);
    }
    if s.is_empty() {
        return Err("token budget cannot be empty (use a number like 200M or 'off')".into());
    }
    if s.starts_with('-') {
        return Err("token budget must be positive or 'off'".into());
    }
    let (num_str, mult) = if let Some(rest) = lower.strip_suffix('b') {
        (rest, 1_000_000_000.0_f64)
    } else if let Some(rest) = lower.strip_suffix('m') {
        (rest, 1_000_000.0_f64)
    } else if let Some(rest) = lower.strip_suffix('k') {
        (rest, 1_000.0_f64)
    } else {
        (lower.as_str(), 1.0_f64)
    };
    let val: f64 = num_str
        .trim()
        .parse()
        .map_err(|_| format!("bad token budget '{raw}' (use e.g. 500K, 200M, 1.5B, or off)"))?;
    if !val.is_finite() || val < 0.0 {
        return Err(format!(
            "bad token budget '{raw}' (must be finite and >= 0)"
        ));
    }
    let scaled = (val * mult).round();
    if !scaled.is_finite() || scaled < 1.0 {
        return Ok(None);
    }
    if scaled > MAX_DAILY_TOKEN_BUDGET as f64 {
        return Err(format!(
            "token budget '{raw}' exceeds maximum of 1T ({MAX_DAILY_TOKEN_BUDGET})"
        ));
    }
    Ok(Some(scaled as u64))
}

/// Parse a daily API-equivalent USD cost budget such as `"off"`, `"0"`, `"$15.50"`, or `"25"`.
pub fn parse_cost_budget_usd(raw: &str) -> Result<Option<f64>, String> {
    let s = raw.trim().replace(',', "");
    let lower = s.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "off" | "none" | "disable" | "disabled" | "0" | "$0"
    ) {
        return Ok(None);
    }
    let stripped = s.strip_prefix('$').unwrap_or(&s).trim();
    if stripped.is_empty() {
        return Err("cost budget cannot be empty (use e.g. 15, 12.50, or 'off')".into());
    }
    if stripped.starts_with('-') {
        return Err("cost budget must be positive or 'off'".into());
    }
    let val: f64 = stripped
        .parse()
        .map_err(|_| format!("bad cost budget '{raw}' (use e.g. 15, 12.50, or off)"))?;
    if !val.is_finite() || val < 0.0 {
        return Err(format!("bad cost budget '{raw}' (must be finite and >= 0)"));
    }
    if val == 0.0 {
        return Ok(None);
    }
    let rounded = (val * 100.0).round() / 100.0;
    if rounded <= 0.0 {
        return Err(format!("cost budget '{raw}' must be at least $0.01 or off"));
    }
    if rounded > MAX_DAILY_COST_BUDGET_USD {
        return Err(format!(
            "cost budget '{raw}' exceeds maximum of ${MAX_DAILY_COST_BUDGET_USD:.0}"
        ));
    }
    Ok(Some(rounded))
}

fn default_interval() -> u64 {
    300
}

fn default_antigravity_pools() -> Vec<String> {
    vec!["Gemini".into()]
}

impl Default for Config {
    fn default() -> Self {
        Config {
            interval_secs: default_interval(),
            codex_bin: None,
            claude_bin: None,
            codex_app_offered: false,
            antigravity_app_offered: false,
            antigravity_pools: default_antigravity_pools(),
            antigravity_forgotten: Vec::new(),
            daily_token_budget: None,
            daily_cost_budget_usd: None,
            accounts: Vec::new(),
        }
    }
}

impl Config {
    pub fn path() -> PathBuf {
        util::config_dir().join("config.json")
    }

    /// Read `config.json` without creating or mutating any files on disk.
    pub fn load_readonly() -> Result<Config, String> {
        let p = Self::path();
        match std::fs::read(&p) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", util::tilde(&p))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(format!("{}: {e}", util::tilde(&p))),
        }
    }

    /// Run a read-modify-write config transaction under `~/.config/espial/config.lock`.
    pub fn with_lock<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let dir = util::config_dir();
        util::mkdir_private(&dir).map_err(|e| format!("{}: {e}", util::tilde(&dir)))?;
        let lock = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .mode(0o600)
            .open(dir.join("config.lock"))
            .map_err(|e| format!("opening config lock: {e}"))?;
        lock.lock().map_err(|e| format!("locking config: {e}"))?;
        f()
    }

    pub fn load() -> Result<Config, String> {
        let cfg = Self::load_readonly()?;
        let needs_offer_or_migration = !cfg.codex_app_offered
            || !cfg.antigravity_app_offered
            || cfg
                .accounts
                .iter()
                .any(|a| a.provider == Provider::Antigravity && !a.shared);
        if !needs_offer_or_migration {
            return Ok(cfg);
        }
        Self::with_lock(|| {
            let mut cfg = Self::load_readonly()?;
            let mut changed = false;
            if !cfg.codex_app_offered {
                // First run: the Codex app's current login can be shown with zero setup.
                cfg.codex_app_offered = true;
                changed = true;
                if util::home().join(".codex/auth.json").exists() && cfg.find("codex-app").is_none()
                {
                    cfg.accounts.insert(
                        0,
                        Account {
                            id: "codex-app".into(),
                            provider: Provider::Codex,
                            label: "Codex (app login)".into(),
                            home: Some("~/.codex".into()),
                            shared: true,
                            email: None,
                            hidden: false,
                            region: None,
                            custom: None,
                        },
                    );
                }
            }
            if !cfg.antigravity_app_offered {
                cfg.antigravity_app_offered = true;
                changed = true;
                if util::home().join(".gemini/antigravity/daemon").is_dir()
                    && cfg.find("antigravity-app").is_none()
                {
                    cfg.accounts.push(Account {
                        id: "antigravity-app".into(),
                        provider: Provider::Antigravity,
                        label: "Antigravity (app login)".into(),
                        home: None,
                        shared: true,
                        email: None,
                        hidden: false,
                        region: None,
                        custom: None,
                    });
                }
            }
            if cfg.migrate_antigravity_sign_ins() {
                changed = true;
            }
            if changed {
                let _ = cfg.save();
            }
            Ok(cfg)
        })
        .or(Ok(cfg))
    }

    /// Antigravity accounts added with their own Google sign-in (Google now refuses that) become
    /// accounts remembered from the app, keeping their label. The saved sign-in stays in the
    /// keyring until `espial remove`.
    fn migrate_antigravity_sign_ins(&mut self) -> bool {
        let mut changed = false;
        for a in self
            .accounts
            .iter_mut()
            .filter(|a| a.provider == Provider::Antigravity && !a.shared)
        {
            let email = a
                .home_path()
                .and_then(|h| std::fs::read(h.join("account.json")).ok())
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .and_then(|v| v["email"].as_str().map(str::to_lowercase));
            a.shared = true;
            a.home = None;
            a.email = email.or_else(|| Some(format!("unknown:{}", a.id)));
            changed = true;
        }
        changed
    }

    /// Remember an Antigravity account the app showed, unless it's known or was forgotten.
    /// Returns its id.
    pub fn remember_antigravity(&mut self, email: &str) -> Option<String> {
        let email = email.to_lowercase();
        if let Some(a) = self
            .accounts
            .iter()
            .find(|a| a.email.as_deref() == Some(email.as_str()))
        {
            return Some(a.id.clone());
        }
        if self.antigravity_forgotten.contains(&email) {
            return None;
        }
        // Neutral ids (no email in them); the label shows a masked name until renamed.
        let id = (1..)
            .map(|n| format!("antigravity-{n}"))
            .find(|id| self.find(id).is_none())
            .unwrap_or_default();
        let masked = util::mask_email(&email);
        let short = masked.split('@').next().unwrap_or(&masked).to_string();
        self.accounts.push(Account {
            id: id.clone(),
            provider: Provider::Antigravity,
            label: format!("Antigravity {short}"),
            home: None,
            shared: true,
            email: Some(email),
            hidden: false,
            region: None,
            custom: None,
        });
        Some(id)
    }

    pub fn save(&self) -> Result<(), String> {
        let data = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        util::write_private(&Self::path(), &data).map_err(|e| format!("saving config: {e}"))
    }

    pub fn find(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.id == id)
    }

    pub fn find_mut(&mut self, id: &str) -> Option<&mut Account> {
        self.accounts.iter_mut().find(|a| a.id == id)
    }

    /// Hide or show an account by exact id, or all user-visible accounts of a provider alias.
    pub fn set_hidden_matching(
        &mut self,
        query: &str,
        hidden: bool,
    ) -> Result<Vec<String>, String> {
        if let Some(acc) = self.find_mut(query) {
            acc.hidden = hidden;
            return Ok(vec![acc.label.clone()]);
        }
        let Some(prov) = Provider::parse(query) else {
            return Err(format!(
                "no account or service '{query}' (see `espial list`)"
            ));
        };
        let remembers_ag = self
            .accounts
            .iter()
            .any(|a| a.provider == Provider::Antigravity && a.email.is_some());
        let mut labels = Vec::new();
        for acc in &mut self.accounts {
            if acc.provider != prov {
                continue;
            }
            if prov == Provider::Antigravity && remembers_ag && acc.is_app_source() {
                continue;
            }
            acc.hidden = hidden;
            labels.push(acc.label.clone());
        }
        if labels.is_empty() {
            return Err(format!("no {} accounts configured", prov.title()));
        }
        Ok(labels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_antigravity_accounts() {
        let mut c = Config::default();
        let id = c.remember_antigravity("Some.One@Gmail.com").unwrap();
        assert_eq!(id, "antigravity-1");
        assert_eq!(c.accounts[0].email.as_deref(), Some("some.one@gmail.com"));
        assert_eq!(c.accounts[0].label, "Antigravity so•••e");
        assert!(c.accounts[0].shared && !c.accounts[0].is_app_source());
        // Known again: same account, no duplicate.
        assert_eq!(
            c.remember_antigravity("some.one@gmail.com").as_deref(),
            Some("antigravity-1")
        );
        assert_eq!(c.accounts.len(), 1);
        assert_eq!(
            c.remember_antigravity("someone@work.com").as_deref(),
            Some("antigravity-2")
        );
        // Forgotten accounts stay forgotten.
        c.antigravity_forgotten.push("gone@gmail.com".into());
        assert_eq!(c.remember_antigravity("gone@gmail.com"), None);
        assert_eq!(c.accounts.len(), 2);
    }

    #[test]
    fn understands_service_answers() {
        let u = |s: &str| Provider::understand(s);
        assert_eq!(
            u("antigravity_main_acc"),
            Some((Provider::Antigravity, Some("main_acc".into())))
        );
        assert_eq!(
            u("Codex work"),
            Some((Provider::Codex, Some("work".into())))
        );
        assert_eq!(u("2"), Some((Provider::Antigravity, None)));
        assert_eq!(u("4"), Some((Provider::Zai, None)));
        assert_eq!(u("anti"), Some((Provider::Antigravity, None)));
        assert_eq!(u("cl"), Some((Provider::Claude, None)));
        assert_eq!(u("z"), Some((Provider::Zai, None)));
        assert_eq!(u("gemini"), Some((Provider::Antigravity, None)));
        assert_eq!(u("c"), None); // codex or claude?
        assert_eq!(u("5"), Some((Provider::Openrouter, None)));
        assert_eq!(u("6"), Some((Provider::Deepseek, None)));
        assert_eq!(u("7"), Some((Provider::Kimi, None)));
        assert_eq!(u("8"), Some((Provider::Custom, None)));
        assert_eq!(u("9"), None);
        assert_eq!(u("0"), None);
        assert_eq!(u("agx"), None);
        assert_eq!(u(""), None);
    }

    #[test]
    fn hidden_roundtrip_and_matching() {
        let mut cfg = Config::default();
        cfg.accounts.push(Account {
            id: "zai-main".into(),
            provider: Provider::Zai,
            label: "Zai main account".into(),
            home: None,
            shared: false,
            email: None,
            hidden: false,
            region: None,
            custom: None,
        });
        cfg.accounts.push(Account {
            id: "claude-main".into(),
            provider: Provider::Claude,
            label: "Claude main".into(),
            home: None,
            shared: false,
            email: None,
            hidden: false,
            region: None,
            custom: None,
        });

        let json_default = serde_json::to_string(&cfg.accounts[0]).unwrap();
        assert!(!json_default.contains("\"hidden\""));

        let labels = cfg.set_hidden_matching("glm", true).unwrap();
        assert_eq!(labels, vec!["Zai main account".to_string()]);
        assert!(cfg.accounts[0].hidden);
        assert!(!cfg.accounts[1].hidden);

        let json_hidden = serde_json::to_string(&cfg.accounts[0]).unwrap();
        assert!(json_hidden.contains("\"hidden\":true"));
        let decoded: Account = serde_json::from_str(&json_hidden).unwrap();
        assert!(decoded.hidden);

        let labels = cfg.set_hidden_matching("zai-main", false).unwrap();
        assert_eq!(labels, vec!["Zai main account".to_string()]);
        assert!(!cfg.accounts[0].hidden);

        assert!(cfg.set_hidden_matching("unknown-thing", true).is_err());
    }

    #[test]
    fn budget_parsing_and_config_roundtrip() {
        let def = Config::default();
        let def_json = serde_json::to_string(&def).unwrap();
        assert!(!def_json.contains("daily_token_budget"));
        assert!(!def_json.contains("daily_cost_budget_usd"));

        let mut cfg = Config {
            daily_token_budget: parse_token_budget("200M").unwrap(),
            daily_cost_budget_usd: parse_cost_budget_usd("$15.505").unwrap(),
            ..Default::default()
        };
        assert_eq!(cfg.daily_token_budget, Some(200_000_000));
        assert_eq!(cfg.daily_cost_budget_usd, Some(15.51));
        let json = serde_json::to_string(&cfg).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(back.daily_token_budget, Some(200_000_000));
        assert_eq!(back.daily_cost_budget_usd, Some(15.51));

        assert_eq!(parse_token_budget("off").unwrap(), None);
        assert_eq!(parse_token_budget("0").unwrap(), None);
        assert_eq!(parse_token_budget("1.5B").unwrap(), Some(1_500_000_000));
        assert_eq!(parse_token_budget("500k").unwrap(), Some(500_000));
        assert_eq!(parse_token_budget("1,250,000").unwrap(), Some(1_250_000));
        assert!(parse_token_budget("-100").is_err());
        assert!(parse_token_budget("NaN").is_err());
        assert!(parse_token_budget("2000B").is_err());
        assert!(parse_token_budget("").is_err());

        assert_eq!(parse_cost_budget_usd("none").unwrap(), None);
        assert_eq!(parse_cost_budget_usd("$0").unwrap(), None);
        assert_eq!(parse_cost_budget_usd("25").unwrap(), Some(25.0));
        assert!(parse_cost_budget_usd("-5").is_err());
        assert!(parse_cost_budget_usd("inf").is_err());
        assert!(parse_cost_budget_usd("0.001").is_err());
        assert!(parse_cost_budget_usd("250000").is_err());

        cfg.daily_token_budget = parse_token_budget("none").unwrap();
        cfg.daily_cost_budget_usd = parse_cost_budget_usd("off").unwrap();
        assert!(!serde_json::to_string(&cfg)
            .unwrap()
            .contains("daily_token_budget"));
    }
}
