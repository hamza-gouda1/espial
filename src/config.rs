// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! The account list: `~/.config/espial/config.json`.

use crate::util;
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Codex,
    Claude,
    Zai,
    Antigravity,
}

impl Provider {
    /// In the order the guided `espial add` lists them.
    pub const ALL: [Provider; 4] = [
        Provider::Codex,
        Provider::Antigravity,
        Provider::Claude,
        Provider::Zai,
    ];

    /// Names people may type for each service.
    pub fn aliases(self) -> &'static [&'static str] {
        match self {
            Provider::Codex => &["codex", "openai", "chatgpt"],
            Provider::Antigravity => &["antigravity", "agy", "ag", "google", "gemini"],
            Provider::Claude => &["claude", "anthropic"],
            Provider::Zai => &["zai", "z.ai", "zcode", "glm"],
        }
    }

    pub fn parse(s: &str) -> Option<Provider> {
        let s = s.trim().to_ascii_lowercase();
        Provider::ALL
            .into_iter()
            .find(|p| p.aliases().contains(&s.as_str()))
    }

    /// Read a free-form answer to "which service?": a number from the list, a name, the start
    /// of a name ("anti"), or a name with the account name attached ("antigravity_main_acc",
    /// "codex work"). Returns the service and, when given, the account name.
    pub fn understand(answer: &str) -> Option<(Provider, Option<String>)> {
        let a = answer.trim().to_ascii_lowercase();
        if a.is_empty() {
            return None;
        }
        if let Ok(n) = a.parse::<usize>() {
            return Provider::ALL.get(n.checked_sub(1)?).map(|p| (*p, None));
        }
        if let Some(p) = Provider::parse(&a) {
            return Some((p, None));
        }
        let is_sep = |c: char| matches!(c, '_' | '-' | ' ' | ':' | '/' | '.');
        for p in Provider::ALL {
            for alias in p.aliases() {
                if let Some(rest) = a.strip_prefix(alias) {
                    if rest.starts_with(is_sep) {
                        let name = rest.trim_start_matches(is_sep).trim();
                        if !name.is_empty() {
                            return Some((p, Some(name.to_string())));
                        }
                    }
                }
            }
        }
        let mut hits = Provider::ALL
            .into_iter()
            .filter(|p| p.aliases().iter().any(|al| al.starts_with(a.as_str())));
        match (hits.next(), hits.next()) {
            (Some(p), None) => Some((p, None)),
            _ => None, // nothing, or ambiguous like "c" (codex / claude)
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Provider::Codex => "codex",
            Provider::Claude => "claude",
            Provider::Zai => "zai",
            Provider::Antigravity => "antigravity",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Provider::Codex => "Codex",
            Provider::Claude => "Claude",
            Provider::Zai => "Z.ai",
            Provider::Antigravity => "Antigravity",
        }
    }
}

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
    #[serde(default)]
    pub accounts: Vec<Account>,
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
        assert_eq!(u("5"), None);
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
        });
        cfg.accounts.push(Account {
            id: "claude-main".into(),
            provider: Provider::Claude,
            label: "Claude main".into(),
            home: None,
            shared: false,
            email: None,
            hidden: false,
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
}
