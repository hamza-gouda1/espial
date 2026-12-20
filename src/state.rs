// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! Latest quota per account (`~/.local/share/espial/state.json`) and fetch errors.

use crate::util;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One quota window, e.g. the rolling 5 hours or the week.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Window {
    /// Separate pool inside one account, e.g. Antigravity's "Gemini" and "Claude/GPT".
    /// `None` is the account's main pool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// "5h", "week", or a provider-specific name such as "week opus" or "tools/mo".
    pub name: String,
    pub used_pct: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_mins: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Window {
    pub fn left(&self) -> f64 {
        if !self.used_pct.is_finite() {
            return 0.0;
        }
        (100.0 - self.used_pct).clamp(0.0, 100.0)
    }

    pub fn is_main(&self) -> bool {
        self.name == "5h" || self.name == "week"
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PerkKind {
    /// A free quota reset the account can use (Codex reset credit, Antigravity banked reset, Z.ai reset pack).
    Reset,
    /// Money-like credits or extra usage.
    Credits,
}

/// Something extra the account holds: free resets or credits.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Perk {
    pub kind: PerkKind,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    /// `Some(false)` when the provider says it can't be used yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Monetary credit or prepaid balance reported by a provider.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Balance {
    pub remaining: f64,
    pub currency: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<f64>,
}

impl Balance {
    /// Human-readable remaining balance string, e.g. `"$12.50 left"`.
    pub fn formatted(&self) -> String {
        let amount = if self.remaining.is_finite() {
            self.remaining
        } else {
            0.0
        };
        let sign = if amount < 0.0 { "-" } else { "" };
        let abs = amount.abs();
        match self.currency.to_ascii_uppercase().as_str() {
            "USD" => format!("{sign}${abs:.2} left"),
            "EUR" => format!("{sign}€{abs:.2} left"),
            "CNY" | "JPY" => format!("{sign}¥{abs:.2} left"),
            "GBP" => format!("{sign}£{abs:.2} left"),
            cur if !cur.is_empty() => format!("{sign}{abs:.2} {cur} left"),
            _ => format!("{sign}{abs:.2} left"),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Snapshot {
    pub plan: Option<String>,
    pub email: Option<String>,
    /// Provider-side account id, used to spot the same account added twice.
    pub account_key: Option<String>,
    pub windows: Vec<Window>,
    /// Set when the provider says usage is currently blocked.
    pub blocked: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub perks: Vec<Perk>,
    /// Monetary credit or prepaid balance for credit-based providers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance: Option<Balance>,
}

impl Snapshot {
    pub fn plan_ref(&self) -> Option<&str> {
        self.plan.as_deref()
    }

    /// A window of the main pool (or, when there is no main pool, of the first group).
    #[cfg(test)]
    pub fn window(&self, name: &str) -> Option<&Window> {
        let main = self
            .windows
            .iter()
            .find(|w| w.group.is_none() && w.name == name);
        main.or_else(|| self.windows.iter().find(|w| w.name == name))
    }

    /// Pools in display order: the main pool first, then named groups.
    pub fn groups(&self) -> Vec<Option<&str>> {
        let mut out: Vec<Option<&str>> = Vec::new();
        for w in &self.windows {
            let g = w.group.as_deref();
            if !out.contains(&g) {
                out.push(g);
            }
        }
        out.sort_by_key(|g| g.is_some());
        out
    }

    /// Usable share left in a pool: the tighter of its 5-hour and weekly windows.
    pub fn pool_left(&self, group: Option<&str>) -> Option<f64> {
        self.windows
            .iter()
            .filter(|w| w.group.as_deref() == group && w.is_main())
            .map(Window::left)
            .reduce(f64::min)
    }

    /// How much room the account has: its main pool, its roomiest named group,
    /// or its tightest non-group window when the provider uses a single budget window.
    pub fn headroom(&self) -> Option<f64> {
        if let Some(main) = self.pool_left(None) {
            return Some(main);
        }
        if let Some(group_best) = self
            .groups()
            .into_iter()
            .filter_map(|g| self.pool_left(g))
            .reduce(f64::max)
        {
            return Some(group_best);
        }
        self.windows
            .iter()
            .filter(|w| w.group.is_none())
            .map(Window::left)
            .reduce(f64::min)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct AccountState {
    #[serde(default)]
    pub last_ok: Option<Snapshot>,
    #[serde(default)]
    pub last_ok_at: Option<i64>,
    #[serde(default)]
    pub last_attempt_at: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub backoff_until: Option<i64>,
    /// Set when the source is simply not running (e.g. the Antigravity app is closed):
    /// the last numbers stay, shown as "last seen".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline: Option<String>,
    /// When the numbers last changed: an account in use gets checked more often.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_change_at: Option<i64>,
}

#[derive(Serialize, Deserialize, Default)]
pub struct State {
    #[serde(default)]
    pub accounts: BTreeMap<String, AccountState>,
}

impl State {
    pub fn path() -> PathBuf {
        util::data_dir().join("state.json")
    }

    pub fn try_load() -> Result<Option<State>, String> {
        Self::load_from(&Self::path())
    }

    fn load_from(path: &Path) -> Result<Option<State>, String> {
        match std::fs::read(path) {
            Ok(b) => serde_json::from_slice(&b)
                .map(Some)
                .map_err(|e| format!("{}: {e}", util::tilde(path))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", util::tilde(path))),
        }
    }

    pub fn load() -> State {
        Self::try_load().ok().flatten().unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let data = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        util::write_private(&Self::path(), &data).map_err(|e| format!("saving state: {e}"))
    }

    /// Time of the most recent poll attempt for any account.
    pub fn newest_attempt(&self) -> Option<i64> {
        self.accounts
            .values()
            .filter_map(|a| a.last_attempt_at)
            .max()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrKind {
    /// The account must be signed in again.
    Auth,
    /// The provider asked us to slow down; skip this account for a while.
    RateLimited,
    /// The local source isn't running; keep the last numbers.
    Offline,
    Other,
}

#[derive(Debug, Clone)]
pub struct FetchError {
    pub kind: ErrKind,
    pub msg: String,
}

impl FetchError {
    pub fn auth(m: impl Into<String>) -> Self {
        FetchError {
            kind: ErrKind::Auth,
            msg: m.into(),
        }
    }
    pub fn rate(m: impl Into<String>) -> Self {
        FetchError {
            kind: ErrKind::RateLimited,
            msg: m.into(),
        }
    }
    pub fn offline(m: impl Into<String>) -> Self {
        FetchError {
            kind: ErrKind::Offline,
            msg: m.into(),
        }
    }
    pub fn other(m: impl Into<String>) -> Self {
        FetchError {
            kind: ErrKind::Other,
            msg: m.into(),
        }
    }
}

impl From<std::io::Error> for FetchError {
    fn from(e: std::io::Error) -> Self {
        FetchError::other(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_left_clamps_and_guards_non_finite() {
        let mk = |u: f64| Window {
            name: "5h".into(),
            used_pct: u,
            ..Default::default()
        };
        assert_eq!(mk(25.0).left(), 75.0);
        assert_eq!(mk(-10.0).left(), 100.0);
        assert_eq!(mk(125.0).left(), 0.0);
        assert_eq!(mk(f64::NAN).left(), 0.0);
        assert_eq!(mk(f64::INFINITY).left(), 0.0);
    }

    #[test]
    fn headroom_picks_main_or_roomiest_group() {
        let mut s = Snapshot::default();
        assert_eq!(s.headroom(), None);
        s.windows.push(Window {
            group: Some("Gemini".into()),
            name: "5h".into(),
            used_pct: 60.0,
            ..Default::default()
        });
        s.windows.push(Window {
            group: Some("Claude/GPT".into()),
            name: "5h".into(),
            used_pct: 20.0,
            ..Default::default()
        });
        assert_eq!(s.headroom(), Some(80.0));
    }

    #[test]
    fn balance_formatting_and_budget_headroom_fallback() {
        let usd = Balance {
            remaining: 12.5,
            currency: "USD".into(),
            limit: Some(50.0),
            used: Some(37.5),
        };
        assert_eq!(usd.formatted(), "$12.50 left");
        let neg_cny = Balance {
            remaining: -3.25,
            currency: "CNY".into(),
            limit: None,
            used: None,
        };
        assert_eq!(neg_cny.formatted(), "-¥3.25 left");
        let nan_eur = Balance {
            remaining: f64::NAN,
            currency: "EUR".into(),
            limit: None,
            used: None,
        };
        assert_eq!(nan_eur.formatted(), "€0.00 left");

        let s = Snapshot {
            windows: vec![Window {
                name: "month".into(),
                used_pct: 25.0,
                ..Default::default()
            }],
            balance: Some(usd),
            ..Default::default()
        };
        assert_eq!(s.headroom(), Some(75.0));
    }

    #[test]
    fn state_load_from_handles_missing_valid_and_corrupt() {
        let dir = std::env::temp_dir().join(format!("espial-state-load-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let missing = dir.join("missing.json");
        assert!(State::load_from(&missing).unwrap().is_none());

        let valid = dir.join("valid.json");
        std::fs::write(&valid, r#"{"accounts":{}}"#).unwrap();
        assert!(State::load_from(&valid).unwrap().is_some());

        let corrupt = dir.join("corrupt.json");
        std::fs::write(&corrupt, "{not json").unwrap();
        assert!(State::load_from(&corrupt).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
