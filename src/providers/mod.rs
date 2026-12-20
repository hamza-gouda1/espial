// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! Table-driven provider registry and shared adapter helpers.

pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod custom;
pub mod deepseek;
pub mod kimi;
pub mod openrouter;
#[cfg(test)]
mod tests_http;
pub mod zai;

use crate::config::{Account, Config};
use crate::keyring;
use crate::state::{FetchError, Snapshot};
use crate::util;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Codex,
    Antigravity,
    Claude,
    Zai,
    Openrouter,
    Deepseek,
    Kimi,
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthKind {
    /// Isolated CLI login directory (`CODEX_HOME` / `CLAUDE_CONFIG_DIR`).
    CliHome,
    /// Local desktop app server; no separate sign-in managed by espial.
    AppLocal,
    /// API key stored in GNOME Keyring via `secret-tool`.
    Keyring,
    /// Optional API key stored in GNOME Keyring (for custom endpoints).
    OptionalKeyring,
}

pub struct FetchCtx<'a> {
    pub cfg: &'a Config,
    pub acc: &'a Account,
    pub app: Option<&'a Result<Snapshot, FetchError>>,
}

pub struct ProviderSpec {
    pub provider: Provider,
    pub id: &'static str,
    pub title: &'static str,
    pub tag: &'static str,
    pub aliases: &'static [&'static str],
    pub auth: AuthKind,
    pub busy_interval_secs: i64,
    pub can_add_cli: bool,
    pub login_store_label: &'static str,
    pub key_prompt: Option<&'static str>,
    pub fetch: fn(&FetchCtx<'_>) -> Result<Snapshot, FetchError>,
}

fn fetch_codex(ctx: &FetchCtx<'_>) -> Result<Snapshot, FetchError> {
    let home = ctx
        .acc
        .home_path()
        .ok_or_else(|| FetchError::other("no login folder set"))?;
    codex::fetch(&codex::bin(ctx.cfg), &home)
}

fn fetch_claude(ctx: &FetchCtx<'_>) -> Result<Snapshot, FetchError> {
    let home = ctx
        .acc
        .home_path()
        .ok_or_else(|| FetchError::other("no login folder set"))?;
    claude::fetch(&home, !ctx.acc.shared)
}

fn fetch_zai(ctx: &FetchCtx<'_>) -> Result<Snapshot, FetchError> {
    zai::fetch(&ctx.acc.id)
}

fn fetch_openrouter(ctx: &FetchCtx<'_>) -> Result<Snapshot, FetchError> {
    openrouter::fetch(&ctx.acc.id)
}

fn fetch_deepseek(ctx: &FetchCtx<'_>) -> Result<Snapshot, FetchError> {
    deepseek::fetch(&ctx.acc.id)
}

fn fetch_kimi(ctx: &FetchCtx<'_>) -> Result<Snapshot, FetchError> {
    kimi::fetch(&ctx.acc.id, ctx.acc.region.as_deref())
}

fn fetch_custom(ctx: &FetchCtx<'_>) -> Result<Snapshot, FetchError> {
    let cfg = ctx.acc.custom.as_ref().ok_or_else(|| {
        FetchError::other("custom account is missing 'custom' config in config.json")
    })?;
    custom::fetch(&ctx.acc.id, cfg)
}

fn fetch_antigravity(ctx: &FetchCtx<'_>) -> Result<Snapshot, FetchError> {
    let app = ctx
        .app
        .ok_or_else(|| FetchError::offline("Antigravity app is closed"))?;
    match (ctx.acc.email.as_deref(), app) {
        (None, r) => r.clone(),
        (Some(_), Err(e)) => Err(e.clone()),
        (Some(email), Ok(s)) if s.account_key.as_deref() == Some(email) => Ok(s.clone()),
        (Some(_), Ok(_)) => Err(FetchError::offline("not the account open in Antigravity")),
    }
}

/// Canonical display and `espial add` ordering.
pub const REGISTRY: &[ProviderSpec] = &[
    ProviderSpec {
        provider: Provider::Codex,
        id: "codex",
        title: "Codex",
        tag: "Codex",
        aliases: &["codex", "openai", "chatgpt"],
        auth: AuthKind::CliHome,
        busy_interval_secs: 90,
        can_add_cli: true,
        login_store_label: "isolated CODEX_HOME",
        key_prompt: None,
        fetch: fetch_codex,
    },
    ProviderSpec {
        provider: Provider::Antigravity,
        id: "antigravity",
        title: "Antigravity",
        tag: "AG",
        aliases: &["antigravity", "agy", "ag", "google", "gemini"],
        auth: AuthKind::AppLocal,
        busy_interval_secs: 60,
        can_add_cli: false,
        login_store_label: "Antigravity app",
        key_prompt: None,
        fetch: fetch_antigravity,
    },
    ProviderSpec {
        provider: Provider::Claude,
        id: "claude",
        title: "Claude",
        tag: "Claude",
        aliases: &["claude", "anthropic"],
        auth: AuthKind::CliHome,
        busy_interval_secs: 120,
        can_add_cli: true,
        login_store_label: "isolated CLAUDE_CONFIG_DIR",
        key_prompt: None,
        fetch: fetch_claude,
    },
    ProviderSpec {
        provider: Provider::Zai,
        id: "zai",
        title: "Z.ai",
        tag: "GLM",
        aliases: &["zai", "z.ai", "zcode", "glm"],
        auth: AuthKind::Keyring,
        busy_interval_secs: 120,
        can_add_cli: true,
        login_store_label: "GNOME Keyring",
        key_prompt: Some("Paste the Z.ai Coding Plan API key"),
        fetch: fetch_zai,
    },
    ProviderSpec {
        provider: Provider::Openrouter,
        id: "openrouter",
        title: "OpenRouter",
        tag: "OR",
        aliases: &["openrouter", "or"],
        auth: AuthKind::Keyring,
        busy_interval_secs: 120,
        can_add_cli: true,
        login_store_label: "GNOME Keyring",
        key_prompt: Some("Paste the OpenRouter API key (or management key for account balance)"),
        fetch: fetch_openrouter,
    },
    ProviderSpec {
        provider: Provider::Deepseek,
        id: "deepseek",
        title: "DeepSeek",
        tag: "DS",
        aliases: &["deepseek", "ds"],
        auth: AuthKind::Keyring,
        busy_interval_secs: 120,
        can_add_cli: true,
        login_store_label: "GNOME Keyring",
        key_prompt: Some("Paste the DeepSeek API key"),
        fetch: fetch_deepseek,
    },
    ProviderSpec {
        provider: Provider::Kimi,
        id: "kimi",
        title: "Kimi",
        tag: "Kimi",
        aliases: &["kimi", "moonshot"],
        auth: AuthKind::Keyring,
        busy_interval_secs: 120,
        can_add_cli: true,
        login_store_label: "GNOME Keyring",
        key_prompt: Some("Paste the Moonshot / Kimi Open Platform API key"),
        fetch: fetch_kimi,
    },
    ProviderSpec {
        provider: Provider::Custom,
        id: "custom",
        title: "Custom",
        tag: "Custom",
        aliases: &["custom", "http"],
        auth: AuthKind::OptionalKeyring,
        busy_interval_secs: 120,
        can_add_cli: true,
        login_store_label: "GNOME Keyring (optional)",
        key_prompt: Some("Paste the API key for this custom endpoint"),
        fetch: fetch_custom,
    },
];

impl Provider {
    pub fn spec(self) -> &'static ProviderSpec {
        REGISTRY
            .iter()
            .find(|s| s.provider == self)
            .expect("provider missing from REGISTRY")
    }

    pub fn all() -> impl Iterator<Item = Provider> {
        REGISTRY.iter().map(|s| s.provider)
    }

    pub fn all_ids() -> Vec<&'static str> {
        REGISTRY.iter().map(|s| s.id).collect()
    }

    pub fn display_rank(self) -> usize {
        REGISTRY
            .iter()
            .position(|s| s.provider == self)
            .unwrap_or(usize::MAX)
    }

    pub fn parse_id(s: &str) -> Option<Provider> {
        REGISTRY
            .iter()
            .find(|spec| spec.id == s)
            .map(|sp| sp.provider)
    }

    pub fn parse(s: &str) -> Option<Provider> {
        let s = s.trim().to_ascii_lowercase();
        REGISTRY
            .iter()
            .find(|spec| spec.aliases.contains(&s.as_str()))
            .map(|spec| spec.provider)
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
            return REGISTRY
                .get(n.checked_sub(1)?)
                .map(|sp| (sp.provider, None));
        }
        if let Some(p) = Provider::parse(&a) {
            return Some((p, None));
        }
        let is_sep = |c: char| matches!(c, '_' | '-' | ' ' | ':' | '/' | '.');
        for spec in REGISTRY {
            for alias in spec.aliases {
                if let Some(rest) = a.strip_prefix(alias) {
                    if rest.starts_with(is_sep) {
                        let name = rest.trim_start_matches(is_sep).trim();
                        if !name.is_empty() {
                            return Some((spec.provider, Some(name.to_string())));
                        }
                    }
                }
            }
        }
        let mut hits = REGISTRY
            .iter()
            .filter(|spec| spec.aliases.iter().any(|al| al.starts_with(a.as_str())));
        match (hits.next(), hits.next()) {
            (Some(spec), None) => Some((spec.provider, None)),
            _ => None, // nothing, or ambiguous prefix
        }
    }

    pub fn name(self) -> &'static str {
        self.spec().id
    }

    pub fn title(self) -> &'static str {
        self.spec().title
    }

    pub fn auth(self) -> AuthKind {
        self.spec().auth
    }

    pub fn busy_interval_secs(self) -> i64 {
        self.spec().busy_interval_secs
    }

    pub fn uses_keyring(self) -> bool {
        matches!(self.auth(), AuthKind::Keyring | AuthKind::OptionalKeyring)
    }

    pub fn uses_cli_home(self) -> bool {
        self.auth() == AuthKind::CliHome
    }
}

pub fn fetch(
    cfg: &Config,
    acc: &Account,
    app: Option<&Result<Snapshot, FetchError>>,
) -> Result<Snapshot, FetchError> {
    let ctx = FetchCtx { cfg, acc, app };
    (acc.provider.spec().fetch)(&ctx)
}

/// Ask for an API key on the terminal (hidden input) and save it in GNOME Keyring.
pub fn store_keyring_secret(provider: Provider, id: &str, label: &str) -> Result<(), String> {
    let prompt = provider.spec().key_prompt.unwrap_or("Paste the API key");
    println!("{prompt} for '{label}' and press Enter (input stays hidden).");
    keyring::store_prompt(id, &format!("espial: {label}"))
}

/// Look up an API key in GNOME Keyring for an account id.
pub fn lookup_keyring_secret(id: &str) -> Result<String, FetchError> {
    keyring::lookup(id)
        .map_err(FetchError::other)?
        .ok_or_else(|| FetchError::auth("no API key saved (or the keyring is locked)"))
}

/// Scrub an exact secret string from an error/status message before returning it.
pub fn redact_secret(msg: &str, secret: &str) -> String {
    if secret.is_empty() {
        return msg.to_string();
    }
    msg.replace(secret, "[redacted]")
}

/// Perform an authenticated JSON GET with redirects disabled and a 1 MiB response cap.
pub(crate) fn fetch_json_get(
    agent: &ureq::Agent,
    url: &str,
    bearer_key: &str,
    label: &str,
) -> Result<Value, FetchError> {
    let mut resp = agent
        .get(url)
        .header("Authorization", &format!("Bearer {bearer_key}"))
        .header("Accept", "application/json")
        .header("User-Agent", util::USER_AGENT)
        .call()
        .map_err(|e| FetchError::other(redact_secret(&format!("network: {e}"), bearer_key)))?;
    let status = resp.status().as_u16();
    match status {
        200 => util::read_json_bounded(&mut resp, 1024 * 1024).map_err(|e| {
            FetchError::other(redact_secret(
                &format!("unexpected {label} reply: {e}"),
                bearer_key,
            ))
        }),
        300..=399 => Err(FetchError::other(format!(
            "{label} HTTP {status} redirect refused"
        ))),
        401 | 403 => Err(FetchError::auth("API key rejected")),
        402 => Err(FetchError::other(format!(
            "{label}: insufficient balance (HTTP 402)"
        ))),
        429 => Err(FetchError::rate(format!(
            "{label} is rate-limiting quota checks, retrying in 15m"
        ))),
        code => Err(FetchError::other(format!("{label} HTTP {code}"))),
    }
}

/// Build an idiomatic "codex, antigravity, claude, or zai" list from `REGISTRY`.
pub fn format_id_list(conj: &str) -> String {
    let ids = Provider::all_ids();
    match ids.as_slice() {
        [] => String::new(),
        [only] => (*only).to_string(),
        [first, second] => format!("{first} {conj} {second}"),
        [head @ .., last] => format!("{}, {conj} {last}", head.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_ids_and_aliases_are_unique() {
        let mut ids = std::collections::HashSet::new();
        let mut aliases = std::collections::HashSet::new();
        for spec in REGISTRY {
            assert!(ids.insert(spec.id), "duplicate id {}", spec.id);
            assert!(spec.aliases.contains(&spec.id));
            assert_eq!(spec.provider.spec().id, spec.id);
            for al in spec.aliases {
                assert!(aliases.insert(*al), "duplicate alias {al}");
            }
        }
    }

    #[test]
    fn redact_secret_strips_exact_value() {
        assert_eq!(
            redact_secret("bad key abc123xyz here", "abc123xyz"),
            "bad key [redacted] here"
        );
        assert_eq!(redact_secret("unchanged", ""), "unchanged");
    }
}
