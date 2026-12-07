// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! Check every account in parallel and record the results.

use crate::config::{Account, Config, Provider};
#[cfg(test)]
use crate::state::Window;
use crate::state::{AccountState, ErrKind, FetchError, Snapshot, State};
use crate::{antigravity, claude, codex, util, zai};
use serde_json::json;
use std::fs::{OpenOptions, Permissions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

const RATE_BACKOFF_SECS: i64 = 15 * 60;
const AUTH_BACKOFF_SECS: i64 = 15 * 60;
const OTHER_BACKOFF_SECS: i64 = 5 * 60;
/// An account whose numbers changed this recently counts as in use.
const BUSY_FOR_SECS: i64 = 15 * 60;
const HISTORY_COMPACT_TRIGGER_BYTES: u64 = 8 * 1024 * 1024;
const HISTORY_COMPACT_KEEP_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default)]
pub struct PollOptions<'a> {
    pub force: bool,
    pub only: Option<&'a str>,
    pub non_blocking_lock: bool,
    pub quiet_lock_wait: bool,
    pub allow_config_mutation: bool,
}

/// How long to wait before checking an account again: the normal interval, or sooner while
/// its numbers are moving (local sources more often than web APIs).
pub fn interval(a: &Account, s: Option<&AccountState>, base: i64, now: i64) -> i64 {
    let busy = s
        .and_then(|x| x.last_change_at)
        .is_some_and(|t| now - t < BUSY_FOR_SECS);
    if !busy {
        return base;
    }
    let fast = match a.provider {
        Provider::Antigravity => 60, // the app's local server
        Provider::Codex => 90,       // the official CLI, on this machine
        Provider::Claude | Provider::Zai => 120,
    };
    fast.min(base)
}

/// `app` is what the Antigravity app showed in this poll (it is asked once, for every
/// Antigravity account).
pub fn fetch(
    cfg: &Config,
    a: &Account,
    app: Option<&Result<Snapshot, FetchError>>,
) -> Result<Snapshot, FetchError> {
    let home = || {
        a.home_path()
            .ok_or_else(|| FetchError::other("no login folder set"))
    };
    match a.provider {
        Provider::Codex => codex::fetch(&codex::bin(cfg), &home()?),
        Provider::Claude => claude::fetch(&home()?, !a.shared),
        Provider::Zai => zai::fetch(&a.id),
        Provider::Antigravity => {
            let app = app.ok_or_else(|| FetchError::offline("Antigravity app is closed"))?;
            match (a.email.as_deref(), app) {
                (None, r) => r.clone(),
                (Some(_), Err(e)) => Err(e.clone()),
                (Some(email), Ok(s)) if s.account_key.as_deref() == Some(email) => Ok(s.clone()),
                (Some(_), Ok(_)) => Err(FetchError::offline("not the account open in Antigravity")),
            }
        }
    }
}

/// Accounts eligible to be checked right now. Hidden accounts are skipped during normal
/// polling, but still checked when targeted explicitly with `only`.
fn due_accounts<'a>(
    cfg: &'a Config,
    st: &State,
    force: bool,
    only: Option<&str>,
    now: i64,
) -> Vec<&'a Account> {
    cfg.accounts
        .iter()
        .filter(|a| match only {
            Some(id) => a.id == id,
            None => !a.hidden,
        })
        .filter(|a| {
            if force {
                return true;
            }
            let s = st.accounts.get(&a.id);
            let backed_off = s
                .and_then(|s| s.backoff_until)
                .is_some_and(|until| until > now);
            let wait = interval(a, s, cfg.interval_secs as i64, now);
            let due = s
                .and_then(|s| s.last_attempt_at)
                .is_none_or(|t| now < t || now - t >= wait - 5);
            !backed_off && due
        })
        .collect()
}

/// Poll accounts and save the state. `force` ignores back-off; `only` limits it to one account.
/// Holds a lock for the whole poll, so the daemon and a manual check never overlap.
pub fn poll(cfg: &Config, force: bool, only: Option<&str>) -> Result<State, String> {
    poll_with_options(
        cfg,
        PollOptions {
            force,
            only,
            non_blocking_lock: false,
            quiet_lock_wait: false,
            allow_config_mutation: true,
        },
    )
}

pub fn poll_with_options(cfg: &Config, opts: PollOptions<'_>) -> Result<State, String> {
    let dir = util::data_dir();
    util::mkdir_private(&dir).map_err(|e| format!("{}: {e}", util::tilde(&dir)))?;
    let lock = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .open(dir.join("state.lock"))
        .map_err(|e| e.to_string())?;
    if lock.try_lock().is_err() {
        if opts.non_blocking_lock {
            return Err("another quota check is in progress".into());
        }
        if !opts.quiet_lock_wait {
            eprintln!("espial: another check is running, waiting for it…");
        }
        lock.lock().map_err(|e| e.to_string())?;
    }

    let mut st = match State::try_load() {
        Ok(Some(s)) => s,
        Ok(None) => State::default(),
        Err(e) => {
            let state_path = State::path();
            let corrupt_path = dir.join("state.json.corrupt");
            if let Ok(raw) = std::fs::read(&state_path) {
                let _ = util::write_private(&corrupt_path, &raw);
            }
            eprintln!("espial: {e}; backed up corrupt state and starting fresh");
            State::default()
        }
    };
    let now = util::now();
    let due = due_accounts(cfg, &st, opts.force, opts.only, now);
    if due.is_empty() {
        return Ok(st); // nothing due: no work, no write
    }

    // The Antigravity app shows one account at a time: ask it once, for all of them.
    let app = due
        .iter()
        .any(|a| a.provider == Provider::Antigravity)
        .then(|| antigravity::fetch_app(&cfg.antigravity_pools));
    let app_ref = app.as_ref();

    let results: Vec<(String, Result<Snapshot, FetchError>)> = std::thread::scope(|s| {
        let handles: Vec<_> = due
            .iter()
            .map(|&a| (a.id.clone(), s.spawn(move || fetch(cfg, a, app_ref))))
            .collect();
        handles
            .into_iter()
            .map(|(id, h)| {
                (
                    id,
                    h.join()
                        .unwrap_or_else(|_| Err(FetchError::other("internal error"))),
                )
            })
            .collect()
    });

    for (id, r) in results {
        let e = st.accounts.entry(id.clone()).or_default();
        e.last_attempt_at = Some(now);
        match r {
            Ok(mut snap) => {
                fill_window_lengths(&mut snap);
                if e.last_ok
                    .as_ref()
                    .is_none_or(|old| really_changed(old, &snap))
                {
                    append_history(&id, now, &snap);
                    if e.last_ok.is_some() {
                        e.last_change_at = Some(now);
                    }
                }
                e.last_ok = Some(snap);
                e.last_ok_at = Some(now);
                e.error = None;
                e.offline = None;
                e.backoff_until = None;
            }
            Err(err) if err.kind == ErrKind::Offline => {
                e.offline = Some(err.msg);
                e.error = None;
                e.backoff_until = None;
            }
            Err(err) => {
                e.offline = None;
                let backoff = match err.kind {
                    ErrKind::RateLimited => RATE_BACKOFF_SECS,
                    ErrKind::Auth => AUTH_BACKOFF_SECS,
                    ErrKind::Other => OTHER_BACKOFF_SECS,
                    ErrKind::Offline => 0,
                };
                e.backoff_until = (backoff > 0).then_some(now + backoff);
                e.error = Some(match err.kind {
                    ErrKind::Auth => format!("{}: run `espial login {id}`", err.msg),
                    _ => err.msg,
                });
            }
        }
    }
    st.accounts.retain(|id, _| cfg.find(id).is_some());

    // An Antigravity account the app hasn't shown before: remember it from now on.
    if opts.allow_config_mutation {
        if let Some(Ok(snap)) = &app {
            let known = |email: &str| {
                cfg.accounts
                    .iter()
                    .any(|a| a.email.as_deref() == Some(email))
            };
            if let Some(email) = snap.account_key.as_deref().filter(|e| !known(e)) {
                let remembered = Config::with_lock(|| {
                    let mut fresh = Config::load_readonly()?;
                    let id = fresh.remember_antigravity(email);
                    if id.is_some() {
                        fresh.save()?;
                    }
                    Ok(id)
                })?;
                if let Some(id) = remembered {
                    let mut new_snap = snap.clone();
                    fill_window_lengths(&mut new_snap);
                    let e = st.accounts.entry(id).or_default();
                    e.last_ok = Some(new_snap);
                    e.last_ok_at = Some(now);
                    e.last_attempt_at = Some(now);
                }
            }
        }
    }
    st.save()?;
    Ok(st)
}

/// Usage moved, a limit was hit or lifted, or free resets changed. Reset times alone don't
/// count: an unused rolling window's reset time slides forward on every check.
fn really_changed(old: &Snapshot, new: &Snapshot) -> bool {
    let used = |s: &Snapshot| -> Vec<(Option<String>, String, i64)> {
        let mut v: Vec<_> = s
            .windows
            .iter()
            .map(|w| {
                (
                    w.group.clone(),
                    w.name.clone(),
                    (w.used_pct * 2.0).round() as i64,
                )
            })
            .collect();
        v.sort();
        v
    };
    used(old) != used(new) || old.blocked != new.blocked || old.perks != new.perks
}

/// The 5-hour and weekly windows have known lengths; the GUI needs them for its forecasts.
fn fill_window_lengths(snap: &mut Snapshot) {
    for w in &mut snap.windows {
        if w.window_mins.is_none() {
            w.window_mins = match w.name.as_str() {
                "5h" => Some(300),
                "week" => Some(10080),
                _ => None,
            };
        }
    }
}

/// One line per change, for charts later. Holds numbers only, no emails or tokens.
fn append_history(id: &str, ts: i64, snap: &Snapshot) {
    let windows: Vec<_> = snap
        .windows
        .iter()
        .map(|w| json!({"group": w.group, "name": w.name, "used_pct": w.used_pct, "resets_at": w.resets_at}))
        .collect();
    let line =
        json!({"ts": ts, "id": id, "plan": snap.plan, "blocked": snap.blocked, "windows": windows});
    let path = util::data_dir().join("history.jsonl");
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&path)
    {
        let _ = std::fs::set_permissions(&path, Permissions::from_mode(0o600));
        let _ = writeln!(f, "{line}");
        drop(f);
        compact_jsonl(
            &path,
            HISTORY_COMPACT_TRIGGER_BYTES,
            HISTORY_COMPACT_KEEP_BYTES,
        );
    }
}

fn compact_jsonl(path: &Path, trigger_bytes: u64, keep_bytes: u64) {
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    let len = meta.len();
    if len <= trigger_bytes {
        return;
    }
    let Ok(mut f) = OpenOptions::new().read(true).open(path) else {
        return;
    };
    let start = len.saturating_sub(keep_bytes);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return;
    }
    let mut buf = Vec::new();
    if f.take(keep_bytes).read_to_end(&mut buf).is_err() {
        return;
    }
    let trimmed = if start > 0 {
        match buf.iter().position(|&b| b == b'\n') {
            Some(pos) => &buf[pos + 1..],
            None => return,
        }
    } else {
        &buf
    };
    let _ = util::write_private(path, trimmed);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ag(email: Option<&str>) -> Account {
        Account {
            id: "a".into(),
            provider: Provider::Antigravity,
            label: "a".into(),
            home: None,
            shared: true,
            email: email.map(str::to_string),
            hidden: false,
        }
    }

    #[test]
    fn app_answer_goes_to_the_right_account() {
        let cfg = Config::default();
        let snap = Snapshot {
            account_key: Some("one@x.com".into()),
            ..Default::default()
        };
        let app: Result<Snapshot, FetchError> = Ok(snap.clone());
        assert!(fetch(&cfg, &ag(None), Some(&app)).is_ok()); // the app's current login
        assert_eq!(
            fetch(&cfg, &ag(Some("one@x.com")), Some(&app)).unwrap(),
            snap
        );
        let other = fetch(&cfg, &ag(Some("two@x.com")), Some(&app)).unwrap_err();
        assert_eq!(other.kind, ErrKind::Offline);
        let closed: Result<Snapshot, FetchError> =
            Err(FetchError::offline("Antigravity app is closed"));
        assert_eq!(
            fetch(&cfg, &ag(Some("one@x.com")), Some(&closed))
                .unwrap_err()
                .kind,
            ErrKind::Offline
        );
    }

    #[test]
    fn busy_accounts_are_checked_sooner() {
        let now = 10_000;
        let st = |changed: Option<i64>| AccountState {
            last_change_at: changed,
            ..Default::default()
        };
        let a = ag(None);
        assert_eq!(interval(&a, None, 300, now), 300);
        assert_eq!(interval(&a, Some(&st(Some(now - 60))), 300, now), 60);
        assert_eq!(interval(&a, Some(&st(Some(now - 3600))), 300, now), 300);
        let mut c = ag(None);
        c.provider = Provider::Claude;
        assert_eq!(interval(&c, Some(&st(Some(now - 60))), 300, now), 120);
        assert_eq!(interval(&c, Some(&st(Some(now - 60))), 60, now), 60);
    }

    #[test]
    fn sliding_reset_times_are_not_a_change() {
        let w = |used: f64, resets: i64| Window {
            name: "5h".into(),
            used_pct: used,
            resets_at: Some(resets),
            ..Default::default()
        };
        let a = Snapshot {
            windows: vec![w(0.0, 1000)],
            ..Default::default()
        };
        let b = Snapshot {
            windows: vec![w(0.0, 1060)],
            ..Default::default()
        };
        let c = Snapshot {
            windows: vec![w(3.0, 1060)],
            ..Default::default()
        };
        assert!(!really_changed(&a, &b));
        assert!(really_changed(&b, &c));
    }

    #[test]
    fn hidden_accounts_skipped_unless_explicitly_targeted() {
        let mut cfg = Config::default();
        let mut hidden_zai = ag(None);
        hidden_zai.id = "zai-main".into();
        hidden_zai.provider = Provider::Zai;
        hidden_zai.shared = false;
        hidden_zai.hidden = true;
        let mut visible_claude = ag(None);
        visible_claude.id = "claude-main".into();
        visible_claude.provider = Provider::Claude;
        visible_claude.shared = false;
        cfg.accounts.push(hidden_zai);
        cfg.accounts.push(visible_claude);

        let st = State::default();
        let all_due = due_accounts(&cfg, &st, true, None, 10_000);
        assert_eq!(
            all_due.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            vec!["claude-main"]
        );

        let targeted = due_accounts(&cfg, &st, true, Some("zai-main"), 10_000);
        assert_eq!(
            targeted.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            vec!["zai-main"]
        );
    }

    #[test]
    fn due_accounts_respects_backoff_and_backward_clock_jump() {
        let mut cfg = Config::default();
        let mut acc = ag(None);
        acc.id = "claude-main".into();
        acc.provider = Provider::Claude;
        cfg.accounts.push(acc);

        let mut st = State::default();
        st.accounts.insert(
            "claude-main".into(),
            AccountState {
                last_attempt_at: Some(10_000),
                backoff_until: Some(10_900),
                ..Default::default()
            },
        );
        // Within backoff window -> skipped unless forced.
        assert!(due_accounts(&cfg, &st, false, None, 10_500).is_empty());
        assert_eq!(due_accounts(&cfg, &st, true, None, 10_500).len(), 1);

        // Backward clock jump with no active backoff -> still due rather than stalling.
        st.accounts.get_mut("claude-main").unwrap().backoff_until = None;
        assert_eq!(due_accounts(&cfg, &st, false, None, 9_000).len(), 1);
    }

    #[test]
    fn compact_jsonl_retains_complete_recent_lines() {
        let dir = std::env::temp_dir().join(format!("espial-compact-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.jsonl");
        let lines: String = (0..40).map(|i| format!("{{\"seq\":{i}}}\n")).collect();
        std::fs::write(&path, &lines).unwrap();
        compact_jsonl(&path, 120, 80);
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.len() <= 80);
        assert!(after
            .lines()
            .all(|l| l.starts_with("{\"seq\":") && l.ends_with('}')));
        assert!(after.contains("{\"seq\":39}"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
