//! Check every account in parallel and record the results.

use crate::config::{Account, Config, Provider};
#[cfg(test)]
use crate::state::Window;
use crate::state::{AccountState, ErrKind, FetchError, Snapshot, State};
use crate::{antigravity, claude, codex, util, zai};
use serde_json::json;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

const BACKOFF_SECS: i64 = 15 * 60;
/// An account whose numbers changed this recently counts as in use.
const BUSY_FOR_SECS: i64 = 15 * 60;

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
                .is_none_or(|t| now - t >= wait - 5);
            !backed_off && due
        })
        .collect()
}

/// Poll accounts and save the state. `force` ignores back-off; `only` limits it to one account.
/// Holds a lock for the whole poll, so the daemon and a manual check never overlap.
pub fn poll(cfg: &Config, force: bool, only: Option<&str>) -> Result<State, String> {
    let dir = util::data_dir();
    util::mkdir_private(&dir).map_err(|e| format!("{}: {e}", util::tilde(&dir)))?;
    let lock = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(dir.join("state.lock"))
        .map_err(|e| e.to_string())?;
    if lock.try_lock().is_err() {
        eprintln!("espial: another check is running, waiting for it…");
        lock.lock().map_err(|e| e.to_string())?;
    }

    let mut st = State::load();
    let now = util::now();
    let due = due_accounts(cfg, &st, force, only, now);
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
            }
            Err(err) => {
                e.offline = None;
                e.backoff_until = (err.kind == ErrKind::RateLimited).then_some(now + BACKOFF_SECS);
                e.error = Some(match err.kind {
                    ErrKind::Auth => format!("{}: run `espial login {id}`", err.msg),
                    _ => err.msg,
                });
            }
        }
    }
    st.accounts.retain(|id, _| cfg.find(id).is_some());

    // An Antigravity account the app hasn't shown before: remember it from now on.
    if let Some(Ok(snap)) = &app {
        let known = |email: &str| {
            cfg.accounts
                .iter()
                .any(|a| a.email.as_deref() == Some(email))
        };
        if let Some(email) = snap.account_key.as_deref().filter(|e| !known(e)) {
            let mut fresh = Config::load()?;
            if let Some(id) = fresh.remember_antigravity(email) {
                fresh.save()?;
                let e = st.accounts.entry(id).or_default();
                e.last_ok = Some(snap.clone());
                e.last_ok_at = Some(now);
                e.last_attempt_at = Some(now);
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
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(util::data_dir().join("history.jsonl"))
    {
        let _ = writeln!(f, "{line}");
    }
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
}
