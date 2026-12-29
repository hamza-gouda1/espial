// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! Terminal table, account list and JSON output (the JSON feeds the top-bar GUI).

use crate::config::{Account, Config, Provider};
use crate::pricing::PricingTable;
use crate::providers::{AuthKind, REGISTRY};
use crate::state::{AccountState, Perk, PerkKind, Snapshot, State, Window};
use crate::usage;
use crate::util;
use serde_json::{json, Value};
use std::io::IsTerminal;

pub struct AccountView<'a> {
    pub acc: &'a Account,
    pub st: Option<&'a AccountState>,
    /// This account is also the one its app is signed in to right now.
    pub in_app: bool,
    /// The last numbers, with windows whose reset time has passed shown as refilled when
    /// they are not live (an Antigravity account that isn't open in the app).
    pub snap: Option<Snapshot>,
    pub offline: bool,
    pub usable: bool,
}

struct Row<'a> {
    acc: &'a Account,
    st: Option<&'a AccountState>,
    /// This account is also the one its app is signed in to right now.
    in_app: bool,
    /// The last numbers, with windows whose reset time has passed shown as refilled when
    /// they are not live (an Antigravity account that isn't open in the app).
    snap: Option<Snapshot>,
}

impl Row<'_> {
    fn snap(&self) -> Option<&Snapshot> {
        self.snap.as_ref()
    }
    fn offline(&self) -> bool {
        self.st.is_some_and(|s| s.offline.is_some())
    }
    fn usable(&self) -> bool {
        self.st.is_some_and(|s| s.error.is_none())
            && self.snap().is_some_and(|s| s.blocked.is_none())
    }
}

/// Numbers from earlier: any window whose reset time has passed has refilled since.
fn projected(s: &Snapshot, stale: bool, now: i64) -> Snapshot {
    let mut s = s.clone();
    if stale {
        let mut refilled_week_groups: Vec<Option<String>> = Vec::new();
        for w in &mut s.windows {
            if w.resets_at.is_some_and(|t| t <= now) {
                if w.name == "week" && !refilled_week_groups.contains(&w.group) {
                    refilled_week_groups.push(w.group.clone());
                }
                w.used_pct = 0.0;
                w.resets_at = None;
                w.detail = Some("estimated refilled since last check".into());
            }
        }
        for w in &mut s.windows {
            if refilled_week_groups.contains(&w.group)
                && w.resets_at.is_none()
                && w.detail.as_deref().is_some_and(|d| d.contains("paused"))
            {
                w.used_pct = 0.0;
                w.detail = Some("estimated refilled since last check".into());
            }
        }
        if s.windows.iter().all(|w| w.used_pct < 100.0) {
            s.blocked = None;
        }
    }
    s
}

/// Accounts in display order: by service, then as configured. An app's current login is
/// hidden when that account has its own row (which then gets the "in app" mark), and the
/// Antigravity app's login once espial remembers Antigravity accounts by email.
fn all_rows_at<'a>(cfg: &'a Config, st: &'a State, now: i64) -> Vec<Row<'a>> {
    let state = |a: &Account| st.accounts.get(&a.id);
    let key_of = |a: &Account| {
        a.email
            .clone()
            .or_else(|| {
                state(a)
                    .and_then(|s| s.last_ok.as_ref())
                    .and_then(|s| s.account_key.clone())
            })
            .map(|k| (a.provider, k.to_lowercase()))
    };
    let live_app: Vec<(Provider, String)> = cfg
        .accounts
        .iter()
        .filter(|a| a.is_app_source())
        .filter(|a| state(a).is_some_and(|s| s.offline.is_none() && s.error.is_none()))
        .filter_map(key_of)
        .collect();
    let own: Vec<(Provider, String)> = cfg
        .accounts
        .iter()
        .filter(|a| !a.is_app_source())
        .filter_map(key_of)
        .collect();
    let remembers_antigravity = cfg
        .accounts
        .iter()
        .any(|a| a.provider == Provider::Antigravity && a.email.is_some());

    let mut out: Vec<Row<'a>> = cfg
        .accounts
        .iter()
        .filter_map(|a| {
            let k = key_of(a);
            if a.is_app_source()
                && (k.as_ref().is_some_and(|k| own.contains(k))
                    || (a.provider == Provider::Antigravity && remembers_antigravity))
            {
                return None;
            }
            let s = state(a);
            let stale = s.is_some_and(|x| x.offline.is_some());
            let is_live_source =
                a.is_app_source() && s.is_some_and(|x| x.offline.is_none() && x.error.is_none());
            Some(Row {
                acc: a,
                st: s,
                in_app: is_live_source
                    || (!a.is_app_source() && k.as_ref().is_some_and(|k| live_app.contains(k))),
                snap: s
                    .and_then(|x| x.last_ok.as_ref())
                    .map(|x| projected(x, stale, now)),
            })
        })
        .collect();
    out.sort_by_key(|r| r.acc.provider.display_rank());
    out
}

fn rows<'a>(cfg: &'a Config, st: &'a State, include_hidden: bool) -> Vec<Row<'a>> {
    let mut out = all_rows_at(cfg, st, util::now());
    if !include_hidden {
        out.retain(|r| !r.acc.hidden);
    }
    out
}

pub fn account_views<'a>(
    cfg: &'a Config,
    st: &'a State,
    include_hidden: bool,
    now: i64,
) -> Vec<AccountView<'a>> {
    all_rows_at(cfg, st, now)
        .into_iter()
        .filter(|r| include_hidden || !r.acc.hidden)
        .map(|r| {
            let offline = r.offline();
            let usable = r.usable();
            AccountView {
                acc: r.acc,
                st: r.st,
                in_app: r.in_app,
                snap: r.snap,
                offline,
                usable,
            }
        })
        .collect()
}

pub fn hidden_count(cfg: &Config, st: &State) -> usize {
    all_rows_at(cfg, st, util::now())
        .iter()
        .filter(|r| r.acc.hidden)
        .count()
}

struct Paint(bool);

impl Paint {
    fn new() -> Self {
        let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
        let dumb_term = std::env::var_os("TERM").is_some_and(|v| v == "dumb");
        Paint(std::io::stdout().is_terminal() && !no_color && !dumb_term)
    }
    fn c(&self, code: &str, s: &str) -> String {
        if self.0 {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }
}

/// Same thresholds as the GUI: 40%+ fine, 15-39% getting low, under 15% critical.
fn level(left: f64) -> &'static str {
    if left >= 40.0 {
        "32"
    } else if left >= 15.0 {
        "33"
    } else {
        "31"
    }
}

fn pad(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n >= w {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(w - n))
    }
}

fn truncate(s: &str, w: usize) -> String {
    if w == 0 {
        return String::new();
    }
    if s.chars().count() <= w {
        s.to_string()
    } else {
        s.chars().take(w.saturating_sub(1)).chain(['…']).collect()
    }
}

const CELL: usize = 14;

fn cell(w: Option<&Window>, p: &Paint) -> String {
    match w {
        Some(w) => {
            let left = w.left();
            let filled = ((left / 100.0) * 8.0).round() as usize;
            let mark = if left < 15.0 { "!" } else { " " };
            let text = format!(
                "{}{} {:>3.0}%{mark}",
                "█".repeat(filled),
                "░".repeat(8 - filled),
                left
            );
            p.c(level(left), &pad(&text, CELL))
        }
        None => p.c("2", &pad("—", CELL)),
    }
}

pub fn is_estimated_refilled(offline: bool, snap: Option<&Snapshot>) -> bool {
    let Some(s) = snap else {
        return false;
    };
    offline
        && s.headroom().is_some_and(|h| h >= 99.5)
        && s.windows.iter().any(|w| {
            w.detail
                .as_deref()
                .is_some_and(|d| d.to_ascii_lowercase().contains("refilled"))
        })
}

pub fn offline_suffix(
    offline: bool,
    snap: Option<&Snapshot>,
    last_ok_at: Option<i64>,
    now: i64,
) -> String {
    if !offline {
        return String::new();
    }
    let age = last_ok_at.map(|t| util::fmt_ago_at(t, now));
    if is_estimated_refilled(offline, snap) {
        match age {
            Some(a) => format!(" · est. refilled (checked {a})"),
            None => " · est. refilled (cached)".into(),
        }
    } else {
        match age {
            Some(a) => format!(" · cached {a}"),
            None => " · cached".into(),
        }
    }
}

fn status(r: &Row, p: &Paint, now: i64) -> String {
    let Some(s) = r.st else {
        return p.c("2", "not checked yet");
    };
    if let Some(e) = &s.error {
        let age = s
            .last_ok_at
            .map(|t| format!(" (numbers from {})", util::fmt_ago_at(t, now)))
            .unwrap_or_default();
        return p.c("31", &format!("⚠ {e}{age}"));
    }
    if let Some(o) = &s.offline {
        let age = s
            .last_ok_at
            .map(|t| format!(" (checked {})", util::fmt_ago_at(t, now)))
            .unwrap_or_default();
        return p.c("2", &format!("{o}{age}"));
    }
    if let Some(b) = s.last_ok.as_ref().and_then(|x| x.blocked.as_ref()) {
        return p.c("31", &format!("⛔ {b}"));
    }
    p.c(
        "2",
        &format!(
            "updated {}",
            s.last_ok_at
                .map(|t| util::fmt_ago_at(t, now))
                .unwrap_or_default()
        ),
    )
}

pub fn perk_text(k: &Perk, now: i64) -> String {
    let mut t = match (k.kind, k.count) {
        (PerkKind::Reset, Some(n)) if n > 1 => format!("{n}× {}", k.label),
        _ => k.label.clone(),
    };
    if let Some(at) = k.expires_at {
        t.push_str(&format!(", expires in {}", util::fmt_dur(at - now)));
    }
    if let Some(n) = &k.note {
        t.push_str(&format!(" ({n})"));
    }
    if k.usable == Some(false) {
        t.push_str(" [not usable yet]");
    }
    t
}

pub fn print_table(cfg: &Config, st: &State, include_hidden: bool) {
    let p = Paint::new();
    let now = util::now();
    let rows = rows(cfg, st, include_hidden);
    let hidden = if include_hidden {
        0
    } else {
        hidden_count(cfg, st)
    };
    if rows.is_empty() && hidden > 0 {
        println!(
            "All accounts are hidden ({hidden} hidden). Run `espial --all` to show them, or `espial show <id|service>`."
        );
        return;
    }
    let name = |r: &Row, g: Option<&str>| {
        let mut base = if r.in_app {
            format!("● {}", r.acc.label)
        } else {
            r.acc.label.clone()
        };
        if include_hidden && r.acc.hidden {
            base.push_str(" [hidden]");
        }
        match g {
            Some(g) => format!("{base} · {g}"),
            None => base,
        }
    };
    let lw = rows
        .iter()
        .flat_map(|r| {
            let groups = r.snap().map(Snapshot::groups).unwrap_or_else(|| vec![None]);
            groups
                .into_iter()
                .map(|g| name(r, g).chars().count())
                .collect::<Vec<_>>()
        })
        .max()
        .unwrap_or(0)
        .max(7);

    println!(
        "{}",
        p.c(
            "1",
            &format!(
                "{}  {}  {}  {}  {}  STATUS",
                pad("ACCOUNT", lw),
                pad("PLAN", 6),
                pad("5H LEFT", CELL),
                pad("WEEK LEFT", CELL),
                pad("5H RESET", 8)
            )
        )
    );

    let bal_cell = |b: &crate::state::Balance, blocked: bool, p: &Paint| {
        let color = if blocked || !b.remaining.is_finite() || b.remaining <= 0.0 {
            "31"
        } else {
            "32"
        };
        p.c(color, &pad(&b.formatted(), CELL))
    };

    for r in &rows {
        let snap = r.snap();
        let plan = snap
            .and_then(|s| s.plan.clone())
            .unwrap_or_else(|| "—".into());
        let groups = snap
            .map(Snapshot::groups)
            .filter(|g| !g.is_empty())
            .unwrap_or_else(|| vec![None]);
        let has_error = r.st.is_some_and(|s| s.error.is_some());
        for (i, g) in groups.iter().enumerate() {
            let pick = |n: &str| {
                snap.and_then(|s| {
                    s.windows
                        .iter()
                        .find(|w| w.group.as_deref() == *g && w.name == n)
                })
            };
            let (w5, ww) = (pick("5h"), pick("week"));
            let fallback_win = (w5.is_none() && ww.is_none())
                .then(|| snap.and_then(|s| s.windows.iter().find(|w| w.group.as_deref() == *g)))
                .flatten();
            let is_blocked = snap.is_some_and(|s| s.blocked.is_some());
            let (c1, c2) = if w5.is_some() || ww.is_some() {
                (cell(w5, &p), cell(ww, &p))
            } else if let Some(fw) = fallback_win {
                let right = if i == 0 {
                    snap.and_then(|s| s.balance.as_ref())
                        .map(|b| bal_cell(b, is_blocked, &p))
                        .unwrap_or_else(|| cell(None, &p))
                } else {
                    cell(None, &p)
                };
                (cell(Some(fw), &p), right)
            } else if i == 0 {
                let left = snap
                    .and_then(|s| s.balance.as_ref())
                    .map(|b| bal_cell(b, is_blocked, &p))
                    .unwrap_or_else(|| cell(None, &p));
                (left, cell(None, &p))
            } else {
                (cell(None, &p), cell(None, &p))
            };
            let reset = w5
                .or(fallback_win)
                .and_then(|w| w.resets_at)
                .filter(|&t| !(has_error && t <= now))
                .map(|t| util::fmt_dur(t - now))
                .unwrap_or_else(|| "—".into());
            let label = if i == 0 {
                name(r, *g)
            } else {
                format!("  · {}", g.unwrap_or(""))
            };
            println!(
                "{}  {}  {}  {}  {}  {}",
                pad(&label, lw),
                pad(&truncate(if i == 0 { &plan } else { "" }, 6), 6),
                c1,
                c2,
                pad(&reset, 8),
                if i == 0 {
                    status(r, &p, now)
                } else {
                    String::new()
                }
            );
        }
        if let Some(s) = snap {
            let extra: Vec<String> = s
                .windows
                .iter()
                .filter(|w| !w.is_main())
                .map(|w| {
                    let mut t = format!("{} {:.0}% left", w.name, w.left());
                    if let Some(d) = &w.detail {
                        t.push_str(&format!(" ({d})"));
                    }
                    if let Some(at) = w.resets_at {
                        t.push_str(&format!(", resets in {}", util::fmt_dur(at - now)));
                    }
                    t
                })
                .collect();
            if !extra.is_empty() {
                println!(
                    "{}  {}",
                    " ".repeat(lw),
                    p.c("2", &format!("also: {}", extra.join(" · ")))
                );
            }
            for k in &s.perks {
                let icon = if k.kind == PerkKind::Reset {
                    "↺"
                } else {
                    "＄"
                };
                println!(
                    "{}  {}",
                    " ".repeat(lw),
                    p.c("36", &format!("{icon} {}", perk_text(k, now)))
                );
            }
        }
    }

    // Where to work next: only when another account has clearly more room than the one in use.
    let mut tips = Vec::new();
    for prov in Provider::all() {
        let seen: Vec<(&Row, f64)> = rows
            .iter()
            .filter(|r| r.acc.provider == prov && r.usable())
            .filter_map(|r| r.snap().and_then(Snapshot::headroom).map(|h| (r, h)))
            .collect();
        let best = seen.iter().max_by(|a, b| a.1.total_cmp(&b.1));
        let current = seen.iter().find(|(r, _)| r.in_app).or(if seen.len() == 1 {
            seen.first()
        } else {
            None
        });
        if let (Some((b, bl)), Some((c, cl))) = (best, current) {
            if b.acc.id != c.acc.id && *bl >= 15.0 && *bl >= cl + 10.0 {
                let note =
                    offline_suffix(b.offline(), b.snap(), b.st.and_then(|s| s.last_ok_at), now);
                tips.push(format!("{} ({bl:.0}% left{note})", b.acc.label));
            }
        }
    }
    if !tips.is_empty() {
        println!("\n{} {}", p.c("1", "Switch to:"), tips.join(" · "));
    }
    if rows.iter().any(|r| r.in_app) {
        println!(
            "{}",
            p.c("2", "● = the account that app is signed in to right now")
        );
    }
    if hidden > 0 {
        let noun = if hidden == 1 { "account" } else { "accounts" };
        println!(
            "{}",
            p.c(
                "2",
                &format!(
                    "{hidden} {noun} hidden (run 'espial --all' to show, or 'espial show <id>')"
                )
            )
        );
    }
}

pub fn json_value(cfg: &Config, st: &State, include_hidden: bool) -> Value {
    let now = util::now();
    let accounts: Vec<Value> = rows(cfg, st, include_hidden)
        .iter()
        .map(|r| {
            let snap = r.snap();
            let windows: Vec<Value> = snap
                .map(|s| {
                    s.windows
                        .iter()
                        .map(|w| {
                            json!({
                                "group": w.group,
                                "name": w.name,
                                "used_pct": w.used_pct,
                                "left_pct": w.left(),
                                "resets_at": w.resets_at,
                                "window_mins": w.window_mins,
                                "detail": w.detail,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "id": r.acc.id,
                "provider": r.acc.provider.name(),
                "label": r.acc.label,
                "shared": r.acc.shared,
                "hidden": r.acc.hidden,
                "in_app": r.in_app,
                "plan": snap.and_then(|s| s.plan.clone()),
                "blocked": snap.and_then(|s| s.blocked.clone()),
                "headroom": snap.and_then(Snapshot::headroom),
                "balance": snap.and_then(|s| s.balance.clone()),
                "windows": windows,
                "perks": snap.map(|s| s.perks.clone()).unwrap_or_default(),
                "updated_at": r.st.and_then(|s| s.last_ok_at),
                "offline": r.st.and_then(|s| s.offline.clone()),
                "error": r.st.and_then(|s| s.error.clone()),
            })
        })
        .collect();
    let providers_meta: Vec<Value> = REGISTRY
        .iter()
        .map(|s| {
            json!({
                "id": s.id,
                "title": s.title,
                "tag": s.tag,
                "auth": match s.auth {
                    AuthKind::CliHome => "cli",
                    AuthKind::AppLocal => "app",
                    AuthKind::Keyring => "keyring",
                    AuthKind::OptionalKeyring => "optional_keyring",
                },
            })
        })
        .collect();
    let usage_today = usage::load_cache_readonly(&usage::cache_path()).and_then(|cache| {
        let pricing = PricingTable::load_or_default();
        usage::today_summary_from_cache(&cache, &pricing, now)
    });
    json!({
        "generated_at": now,
        "hidden_count": hidden_count(cfg, st),
        "providers": providers_meta,
        "config": {
            "interval_secs": cfg.interval_secs,
            "antigravity_pools": cfg.antigravity_pools,
            "daily_token_budget": cfg.daily_token_budget,
            "daily_cost_budget_usd": cfg.daily_cost_budget_usd,
        },
        "usage_today": usage_today,
        "accounts": accounts,
    })
}

pub fn print_json(cfg: &Config, st: &State, include_hidden: bool) {
    let out = json_value(cfg, st, include_hidden);
    println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
}

pub fn print_list(cfg: &Config, st: &State) {
    let p = Paint::new();
    let idw = cfg
        .accounts
        .iter()
        .map(|a| a.id.chars().count())
        .max()
        .unwrap_or(2)
        .max(2);
    let lw = cfg
        .accounts
        .iter()
        .map(|a| a.label.chars().count())
        .max()
        .unwrap_or(5)
        .max(5);
    println!(
        "{}",
        p.c(
            "1",
            &format!(
                "{}  {}  {}  {}  {}  LOGIN STORED IN",
                pad("ID", idw),
                pad("TYPE", 11),
                pad("STATE", 6),
                pad("LABEL", lw),
                pad("ACCOUNT", 24)
            )
        )
    );
    for a in &cfg.accounts {
        let who = st
            .accounts
            .get(&a.id)
            .and_then(|s| s.last_ok.as_ref())
            .and_then(|s| s.email.as_deref())
            .or(a.email.as_deref())
            .map(util::mask_email)
            .unwrap_or_else(|| "—".into());
        let state_col = if a.hidden {
            p.c("2", &pad("hidden", 6))
        } else {
            pad("shown", 6)
        };
        let place = if a.provider.auth() == AuthKind::AppLocal && a.email.is_some() {
            "remembered from the Antigravity app".to_string()
        } else if a.provider.auth() == AuthKind::AppLocal && a.shared {
            "the account open in the Antigravity app (read while it runs)".to_string()
        } else if a.shared {
            format!(
                "{} (the app's own login, read only)",
                a.home.as_deref().unwrap_or("?")
            )
        } else if a.provider == Provider::Custom && a.custom.as_ref().is_some_and(|c| c.no_auth) {
            "none (no_auth)".to_string()
        } else if a.provider.uses_keyring() {
            match &a.region {
                Some(reg) => format!("{} ({reg})", a.provider.spec().login_store_label),
                None => a.provider.spec().login_store_label.to_string(),
            }
        } else if a.provider.auth() == AuthKind::AppLocal {
            "GNOME Keyring (Google sign-in)".to_string()
        } else {
            a.home.clone().unwrap_or_else(|| "?".into())
        };
        println!(
            "{}  {}  {}  {}  {}  {}",
            pad(&a.id, idw),
            pad(a.provider.name(), 11),
            state_col,
            pad(&a.label, lw),
            pad(&truncate(&who, 24), 24),
            place
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_seen_windows_refill_after_reset() {
        let now = 1_000_000;
        let w = |name: &str, used: f64, resets: Option<i64>| Window {
            name: name.into(),
            used_pct: used,
            resets_at: resets,
            ..Default::default()
        };
        let s = Snapshot {
            windows: vec![
                w("5h", 100.0, Some(now - 60)),
                w("week", 40.0, Some(now + 3600)),
            ],
            blocked: Some("limit reached".into()),
            ..Default::default()
        };
        let p = projected(&s, true, now);
        assert_eq!(p.windows[0].left(), 100.0);
        assert_eq!(p.windows[0].resets_at, None);
        assert_eq!(p.windows[1].left(), 60.0);
        assert!(p.blocked.is_none());
        assert_eq!(p.headroom(), Some(60.0));
        // Live numbers are never changed.
        assert_eq!(projected(&s, false, now), s);
    }

    #[test]
    fn json_handles_empty_hidden_and_live_app_source() {
        let empty = Config::default();
        let st = State::default();
        let v = json_value(&empty, &st, false);
        assert_eq!(v["accounts"].as_array().unwrap().len(), 0);
        assert_eq!(v["hidden_count"], 0);

        let mut cfg = Config::default();
        cfg.accounts.push(Account {
            id: "codex-app".into(),
            provider: Provider::Codex,
            label: "Codex (app login)".into(),
            home: None,
            shared: true,
            email: None,
            hidden: false,
            region: None,
            custom: None,
        });
        cfg.accounts.push(Account {
            id: "zai-main".into(),
            provider: Provider::Zai,
            label: "Zai main".into(),
            home: None,
            shared: false,
            email: None,
            hidden: true,
            region: None,
            custom: None,
        });
        let mut st = State::default();
        st.accounts.insert(
            "codex-app".into(),
            AccountState {
                last_ok: Some(Snapshot::default()),
                last_ok_at: Some(1234),
                ..Default::default()
            },
        );

        let v_default = json_value(&cfg, &st, false);
        assert_eq!(v_default["hidden_count"], 1);
        let accs = v_default["accounts"].as_array().unwrap();
        assert_eq!(accs.len(), 1);
        assert_eq!(accs[0]["id"], "codex-app");
        assert_eq!(accs[0]["in_app"], true);

        let v_all = json_value(&cfg, &st, true);
        let accs_all = v_all["accounts"].as_array().unwrap();
        assert_eq!(accs_all.len(), 2);
        assert_eq!(accs_all[1]["id"], "zai-main");
        assert_eq!(accs_all[1]["hidden"], true);
    }

    #[test]
    fn paused_5h_refills_when_weekly_resets() {
        let now = 1_000_000;
        let s = Snapshot {
            windows: vec![
                Window {
                    name: "5h".into(),
                    used_pct: 100.0,
                    resets_at: None,
                    detail: Some("paused until the weekly limit resets".into()),
                    ..Default::default()
                },
                Window {
                    name: "week".into(),
                    used_pct: 100.0,
                    resets_at: Some(now - 60),
                    ..Default::default()
                },
            ],
            blocked: Some("limit reached".into()),
            ..Default::default()
        };
        let p = projected(&s, true, now);
        assert_eq!(p.windows[0].left(), 100.0);
        assert_eq!(p.windows[1].left(), 100.0);
        assert!(p.blocked.is_none());
        assert_eq!(p.headroom(), Some(100.0));
    }

    #[test]
    fn truncate_zero_safe() {
        assert_eq!(truncate("hello", 0), "");
        assert_eq!(truncate("hello", 1), "…");
    }

    #[test]
    fn offline_suffix_distinguishes_live_refilled_and_partial() {
        let now = 1_000_000;
        let refilled = Snapshot {
            windows: vec![
                Window {
                    name: "5h".into(),
                    used_pct: 0.0,
                    detail: Some("estimated refilled since last check".into()),
                    ..Default::default()
                },
                Window {
                    name: "week".into(),
                    used_pct: 0.0,
                    detail: Some("estimated refilled since last check".into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let partial = Snapshot {
            windows: vec![
                Window {
                    name: "5h".into(),
                    used_pct: 0.0,
                    detail: Some("estimated refilled since last check".into()),
                    ..Default::default()
                },
                Window {
                    name: "week".into(),
                    used_pct: 28.0,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        assert!(!is_estimated_refilled(false, Some(&refilled)));
        assert_eq!(
            offline_suffix(false, Some(&refilled), Some(now - 60), now),
            ""
        );

        assert!(is_estimated_refilled(true, Some(&refilled)));
        assert_eq!(
            offline_suffix(true, Some(&refilled), Some(now - 4 * 86_400), now),
            " · est. refilled (checked 4d 0h ago)"
        );
        assert_eq!(
            offline_suffix(true, Some(&refilled), None, now),
            " · est. refilled (cached)"
        );

        assert!(!is_estimated_refilled(true, Some(&partial)));
        assert_eq!(
            offline_suffix(true, Some(&partial), Some(now - 3 * 3600), now),
            " · cached 3h 00m ago"
        );
        assert_eq!(offline_suffix(true, Some(&partial), None, now), " · cached");
    }
}
