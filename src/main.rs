// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! espial: live quota monitor for every AI subscription account at once.

#![forbid(unsafe_code)]

mod config;
mod display;
mod keyring;
mod mcp;
mod poll;
mod pricing;
mod providers;
mod state;
mod usage;
mod util;

use config::{Account, Config, Provider};
use pricing::PricingTable;
use providers::custom::{self, CustomConfig, CustomExtract};
use providers::{antigravity, claude, codex, AuthKind, REGISTRY};
use serde_json::{json, Value};
use state::{Balance, Snapshot, State};
use std::io::{IsTerminal, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::Duration;
use usage::{GroupBy, ReportPeriod, UsageProvider, UsageReport};

const HELP: &str = "\
espial - live quota monitor for every AI subscription account at once

USAGE
  espial                     show every visible account's quota
  espial -l, --live          check accounts right now (add --only <id> for one)
  espial -a, --all           include hidden accounts
  espial --cached            read cached state without polling
  espial --json              machine-readable output (for a top bar / scripts)

  espial add                 guided: asks which service and a name
  espial add codex      <name> [--label \"Shown name\"] [--device]
  espial add claude     <name> [--label \"Shown name\"]
  espial add zai        <name> [--label \"Shown name\"]
  espial add openrouter <name> [--label \"Shown name\"]
  espial add deepseek   <name> [--label \"Shown name\"]
  espial add kimi       <name> [--label \"Shown name\"] [--region global|cn]
  espial add custom     <name> --url <https://...> [--allow-http-localhost] [--no-auth]
  espial login <id> [--device]
                             sign an account in again (after it expired)
  espial recommend [--provider <id>] [--json]
                             rank usable accounts by remaining quota or balance
  espial report [--today|--week|--month|--since YYYY-MM-DD]
                [--overview | --by day|model|provider] [--format table|json|csv|md]
                [--provider claude|codex|antigravity] [--cached]
                             local token usage & API-equivalent cost estimate
  espial list                accounts and where their logins live
  espial rename <id> \"New label\"
  espial hide <id|service>   hide an account or service (e.g. glm) from display & polling
  espial show <id|service>   show a previously hidden account or service
  espial remove <id>
  espial config [--json | set-interval <secs> | set-pools <all|gemini|both> |
                 set-token-budget <N|off> | set-cost-budget <USD|off>]
  espial doctor [--json]     verify config, permissions, providers, daemon, and extension

  espial daemon [--interval SECS]   keep checking in the foreground (default 300 s)
  espial service [--install]        print or install the systemd user service
  espial mcp [--allow-live] [--live-cooldown SECS] [--no-audit] [--print-config]
                                    run read-only stdio MCP server (or print config)

Every account you add gets its own separate login, so your apps are never
signed out. Codex and Claude logins are made by the official `codex` and
`claude` sign-in and kept in ~/.local/share/espial/accounts/<id>.
Z.ai, OpenRouter, DeepSeek, Kimi, and custom API keys are kept in GNOME Keyring.
The Codex app's own login shows up automatically (read only).

Antigravity accounts come from the Antigravity app: espial remembers every
account the app has been signed in to. The open one is live; the others show
their last numbers, refilled once their reset time passes.
";

/// Why there is no `espial add antigravity`, and what to do instead.
const ANTIGRAVITY_HOW: &str = "\
Antigravity accounts are added through the Antigravity app, not here: Google refuses
quota requests from anything but its own apps (\"This client is no longer supported\").

espial remembers every account the Antigravity app has been signed in to:
  - the account open in the app shows live numbers;
  - the others keep their last numbers, shown as refilled once their reset time passes.

To add one: open Antigravity, sign in to (or switch to) that account, and within
5 minutes it appears in Espial. Switch to an account now and then to refresh it.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("espial: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let first = args.first().map(String::as_str);
    if matches!(first, Some("-h" | "--help" | "help")) {
        print!("{HELP}");
        return Ok(());
    }
    if matches!(first, Some("-V" | "--version" | "version")) {
        println!("espial {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let (cmd, rest) = match first {
        None => ("status", args),
        Some(a) if a.starts_with('-') => ("status", args),
        Some(a) => (a, &args[1..]),
    };
    match cmd {
        "status" => cmd_status(rest),
        "add" => cmd_add(rest),
        "login" => cmd_login(rest),
        "recommend" => cmd_recommend(rest),
        "report" => cmd_report(rest),
        "list" | "ls" => cmd_list(rest),
        "rename" => cmd_rename(rest),
        "hide" => cmd_visibility(rest, true),
        "show" | "unhide" => cmd_visibility(rest, false),
        "remove" | "rm" => cmd_remove(rest),
        "config" => cmd_config(rest),
        "doctor" => cmd_doctor(rest),
        "daemon" => cmd_daemon(rest),
        "service" => cmd_service(rest),
        "mcp" => cmd_mcp(rest),
        other => Err(format!("unknown command '{other}' (see `espial help`)")),
    }
}

struct Args {
    pos: Vec<String>,
    flags: Vec<(String, Option<String>)>,
    help: bool,
}

impl Args {
    fn has(&self, names: &[&str]) -> bool {
        self.flags.iter().any(|(k, _)| names.contains(&k.as_str()))
    }
    fn value(&self, name: &str) -> Option<&str> {
        self.flags
            .iter()
            .rfind(|(k, _)| k == name)
            .and_then(|(_, v)| v.as_deref())
    }
}

/// `valued` flags take a value; `switches` don't. Supports `--` end-of-options and `-h`/`--help`.
fn parse_args(rest: &[String], valued: &[&str], switches: &[&str]) -> Result<Args, String> {
    let mut a = Args {
        pos: Vec::new(),
        flags: Vec::new(),
        help: false,
    };
    let mut it = rest.iter();
    let mut after_sep = false;
    while let Some(x) = it.next() {
        if after_sep {
            a.pos.push(x.clone());
            continue;
        }
        if x == "--" {
            after_sep = true;
            continue;
        }
        if matches!(x.as_str(), "-h" | "--help") {
            a.help = true;
            return Ok(a);
        }
        if let Some((k, v)) = x.split_once('=').filter(|(k, _)| valued.contains(k)) {
            a.flags.push((k.to_string(), Some(v.to_string())));
        } else if valued.contains(&x.as_str()) {
            let v = it.next().ok_or_else(|| format!("{x} needs a value"))?;
            a.flags.push((x.clone(), Some(v.clone())));
        } else if switches.contains(&x.as_str()) {
            a.flags.push((x.clone(), None));
        } else if x.starts_with('-') && x.len() > 1 {
            return Err(format!("unknown option '{x}' (see `espial help`)"));
        } else {
            a.pos.push(x.clone());
        }
    }
    Ok(a)
}

fn parse_subcommand(
    rest: &[String],
    valued: &[&str],
    switches: &[&str],
) -> Result<Option<Args>, String> {
    let a = parse_args(rest, valued, switches)?;
    if a.help {
        print!("{HELP}");
        return Ok(None);
    }
    Ok(Some(a))
}

fn reject_extra_pos(a: &Args) -> Result<(), String> {
    if let Some(extra) = a.pos.first() {
        return Err(format!("unexpected argument '{extra}' (see `espial help`)"));
    }
    Ok(())
}

fn cmd_status(rest: &[String]) -> Result<(), String> {
    let Some(a) = parse_subcommand(
        rest,
        &["--only"],
        &["-l", "--live", "--json", "-a", "--all", "--cached"],
    )?
    else {
        return Ok(());
    };
    reject_extra_pos(&a)?;
    let live = a.has(&["-l", "--live"]);
    let cached = a.has(&["--cached"]);
    if live && cached {
        return Err("cannot combine --cached and --live".into());
    }
    let cfg = if cached {
        Config::load_readonly()?
    } else {
        Config::load()?
    };
    let include_hidden = a.has(&["-a", "--all"]);
    let json = a.has(&["--json"]);
    if let Some(only) = a.value("--only") {
        if cfg.find(only).is_none() {
            return Err(format!("no account '{only}' (see `espial list`)"));
        }
    }
    if cfg.accounts.is_empty() {
        if json {
            display::print_json(&cfg, &State::load(), include_hidden);
        } else {
            println!(
                "No accounts yet. Add one, for example:\n  espial add codex work\n  espial add claude main\n  espial add openrouter main\n  espial add deepseek main"
            );
        }
        return Ok(());
    }
    let mut st = State::load();
    let stale_after = (cfg.interval_secs as i64)
        .saturating_mul(2)
        .saturating_add(60);
    let never_checked = cfg
        .accounts
        .iter()
        .any(|acc| !acc.hidden && !st.accounts.contains_key(&acc.id));
    let stale = st
        .newest_attempt()
        .is_none_or(|t| util::now().saturating_sub(t) > stale_after);
    if !cached && (live || never_checked || stale) {
        st = poll::poll(&cfg, live, a.value("--only"))?;
    }
    if json {
        display::print_json(&cfg, &st, include_hidden);
    } else {
        display::print_table(&cfg, &st, include_hidden);
    }
    Ok(())
}

fn sanitize(name: &str) -> Result<String, String> {
    let s: String = name
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_whitespace() { '-' } else { c })
        .collect();
    let ok = !s.is_empty()
        && s.len() <= 24
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(s)
    } else {
        Err(format!(
            "'{name}' isn't a usable name: use up to 24 letters, digits, - or _"
        ))
    }
}

fn run_interactive(mut cmd: Command, what: &str) -> Result<(), String> {
    let st = cmd.status().map_err(|e| format!("can't run {what}: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("{what} didn't finish ({st})"))
    }
}

/// Sign an account in, into its own folder (Codex/Claude) or the keyring (Z.ai).
fn sign_in(cfg: &Config, acc: &Account, device: bool) -> Result<(), String> {
    if !acc.provider.spec().can_add_cli {
        return Err(ANTIGRAVITY_HOW.into());
    }
    if acc.shared {
        return Err(format!(
            "'{}' is the {} app's own login. Switch accounts in that app; \
             add other accounts with `espial add {} <name>`.",
            acc.id,
            acc.provider.title(),
            acc.provider.name()
        ));
    }
    if acc.provider.uses_keyring() {
        if acc.provider == Provider::Custom && acc.custom.as_ref().is_some_and(|c| c.no_auth) {
            return Ok(());
        }
        return providers::store_keyring_secret(acc.provider, &acc.id, &acc.label);
    }
    let home = acc.home_path().ok_or("this account has no login folder")?;
    util::mkdir_private(&home).map_err(|e| format!("{}: {e}", util::tilde(&home)))?;
    if acc.provider == Provider::Codex {
        println!(
            "Opening the official Codex sign-in for '{}'.\n\
             Sign in with the ChatGPT account you want to see here.\n",
            acc.label
        );
        run_interactive(
            codex::login_command(&codex::bin(cfg), &home, device),
            "codex login",
        )
    } else if acc.provider == Provider::Claude {
        println!(
            "Opening the official Claude sign-in for '{}'.\n\
             Sign in with the Claude account you want to see here.\n",
            acc.label
        );
        run_interactive(
            claude::login_command(&claude::bin(cfg), &home),
            "claude auth login",
        )?;
        if claude::has_login(&home) {
            Ok(())
        } else {
            Err("the sign-in finished, but no login was saved in the account folder".into())
        }
    } else {
        Err(format!(
            "interactive login is not supported for '{}'",
            acc.provider.name()
        ))
    }
}

/// Check one account right away and say what we found.
fn report_one(cfg: &Config, acc: &Account) {
    let st = match poll::poll(cfg, true, Some(&acc.id)) {
        Ok(st) => st,
        Err(e) => return eprintln!("espial: {e}"),
    };
    let Some(s) = st.accounts.get(&acc.id) else {
        return;
    };
    if let Some(e) = &s.error {
        println!("⚠ {}: {e}", acc.label);
        return;
    }
    let Some(snap) = &s.last_ok else { return };
    let mut summary: Vec<String> = snap
        .windows
        .iter()
        .map(|w| format!("{} {:.0}% left", w.name, w.left()))
        .collect();
    if let Some(b) = &snap.balance {
        summary.push(b.formatted());
    }
    println!(
        "✓ {}  {}  plan: {}  {}",
        acc.label,
        snap.email
            .as_deref()
            .map(util::mask_email)
            .unwrap_or_default(),
        snap.plan.as_deref().unwrap_or("?"),
        summary.join(" · ")
    );
    let twin = cfg.accounts.iter().find(|o| {
        o.id != acc.id
            && o.provider == acc.provider
            && snap.account_key.is_some()
            && st
                .accounts
                .get(&o.id)
                .and_then(|x| x.last_ok.as_ref())
                .and_then(|x| x.account_key.as_ref())
                == snap.account_key.as_ref()
    });
    match twin {
        Some(o) if o.shared => println!(
            "  (this is also the account the {} app is signed in to right now)",
            o.provider.title()
        ),
        Some(o) => println!(
            "  Note: this is the same account as '{}' ({}).",
            o.label, o.id
        ),
        None => {}
    }
}

fn prompt(question: &str) -> Result<String, String> {
    print!("{question}");
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    let mut answer = String::new();
    if std::io::stdin()
        .read_line(&mut answer)
        .map_err(|e| e.to_string())?
        == 0
    {
        println!();
        return Err("cancelled".into());
    }
    Ok(answer.trim().to_string())
}

/// Ask which service until the answer makes sense.
fn ask_service() -> Result<(Provider, Option<String>), String> {
    let list: Vec<String> = REGISTRY
        .iter()
        .enumerate()
        .map(|(i, sp)| format!("{}) {}", i + 1, sp.title))
        .collect();
    println!("  {}\n", list.join("   "));
    let count = REGISTRY.len();
    let names = providers::format_id_list("or");
    loop {
        let answer = prompt("Which service? Type its number or name: ")?;
        if let Some(found) = Provider::understand(&answer) {
            return Ok(found);
        }
        if !answer.is_empty() {
            println!("  '{answer}' isn't one of them. Type 1-{count}, or {names}.");
        }
    }
}

fn strip_provider_prefix(provider: Provider, name: &str) -> &str {
    let prefix_dash = format!("{}-", provider.name());
    let prefix_under = format!("{}_", provider.name());
    name.strip_prefix(&prefix_dash)
        .or_else(|| name.strip_prefix(&prefix_under))
        .filter(|s| !s.is_empty())
        .unwrap_or(name)
}

/// Ask for the account's short name until it is usable and not taken.
fn ask_name(
    cfg: &Config,
    provider: Provider,
    mut suggested: Option<String>,
) -> Result<String, String> {
    loop {
        let raw = match suggested.take() {
            Some(n) => n,
            None => prompt(&format!(
                "A short name for this {} account (e.g. main, work, b): ",
                provider.title()
            ))?,
        };
        if raw.is_empty() {
            continue;
        }
        let name = match sanitize(&raw) {
            Ok(n) => n,
            Err(e) => {
                println!("  {e}");
                continue;
            }
        };
        let clean = strip_provider_prefix(provider, &name);
        let id = format!("{}-{clean}", provider.name());
        if cfg.find(&id).is_some() {
            println!("  You already have '{id}'. Pick another name (or run `espial login {id}` to sign it in again).");
            continue;
        }
        return Ok(clean.to_string());
    }
}

fn cmd_add(rest: &[String]) -> Result<(), String> {
    let Some(a) = parse_subcommand(
        rest,
        &["--label", "--region", "--url"],
        &["--device", "--allow-http-localhost", "--no-auth"],
    )?
    else {
        return Ok(());
    };
    // In a terminal, whatever is missing is asked for (the top-bar "Add an account…" opens this).
    let tty = std::io::stdin().is_terminal();
    let guided = tty && a.pos.len() < 2;
    let cfg = Config::load()?;
    let unknown = |p: &str| {
        format!(
            "unknown service '{p}' (use {})",
            providers::format_id_list("or")
        )
    };
    let cli_add_guard = |p: Provider| -> Result<(), String> {
        if !p.spec().can_add_cli {
            Err(ANTIGRAVITY_HOW.into())
        } else {
            Ok(())
        }
    };
    let (provider, name) = match a.pos.as_slice() {
        [p, n] => {
            let prov = Provider::parse(p).ok_or_else(|| unknown(p))?;
            cli_add_guard(prov)?;
            (prov, sanitize(n)?)
        }
        [p] if tty => {
            let (prov, n) = Provider::understand(p).ok_or_else(|| unknown(p))?;
            cli_add_guard(prov)?;
            (prov, ask_name(&cfg, prov, n)?)
        }
        [] if tty => {
            println!("Add an account to espial\n");
            let (prov, n) = ask_service()?;
            cli_add_guard(prov)?;
            if let Some(n) = &n {
                println!("  → {}, account name '{n}'", prov.title());
            }
            (prov, ask_name(&cfg, prov, n)?)
        }
        _ => {
            return Err(format!(
                "usage: espial add <{}> <name> [--label \"Shown name\"]",
                Provider::all_ids().join("|")
            ))
        }
    };
    let clean_name = strip_provider_prefix(provider, &name);
    let id = format!("{}-{clean_name}", provider.name());
    if cfg.find(&id).is_some() {
        return Err(format!(
            "'{id}' already exists. To sign it in again: espial login {id}"
        ));
    }
    let home = if provider.uses_cli_home() {
        Some(util::tilde(&util::data_dir().join("accounts").join(&id)))
    } else {
        None
    };
    let default_label = format!("{} {clean_name}", provider.title());
    let label = match a.value("--label") {
        Some(l) => l.to_string(),
        None if guided => {
            let l = prompt(&format!("Name to show [{default_label}]: "))?;
            if l.is_empty() {
                default_label
            } else {
                l
            }
        }
        None => default_label,
    };
    let region = match a.value("--region") {
        Some(r) => {
            let norm = r.trim().to_ascii_lowercase();
            if norm.is_empty() {
                None
            } else {
                Some(norm)
            }
        }
        None => None,
    };
    let custom_cfg = if provider == Provider::Custom {
        let allow_http = a.has(&["--allow-http-localhost"]);
        let no_auth = a.has(&["--no-auth"]);
        let url = match a.value("--url") {
            Some(u) => u.trim().to_string(),
            None if tty => prompt("Endpoint URL (https://...): ")?,
            None => return Err("custom accounts require --url <https://...>".into()),
        };
        custom::validate_url(&url, allow_http)?;
        let extract = if tty && a.value("--url").is_none() {
            let opt = |q: &str| -> Result<Option<String>, String> {
                let s = prompt(q)?;
                Ok((!s.is_empty()).then_some(s))
            };
            CustomExtract {
                balance: opt("JSON path for balance (optional, e.g. data.balance): ")?,
                used: opt("JSON path for used (optional): ")?,
                limit: opt("JSON path for limit (optional): ")?,
                used_pct: opt("JSON path for used % (optional): ")?,
                plan: opt("JSON path for plan (optional): ")?,
                reset_at: opt("JSON path for reset time (optional): ")?,
                ..Default::default()
            }
        } else {
            CustomExtract::default()
        };
        Some(CustomConfig {
            url,
            no_auth,
            allow_http_localhost: allow_http,
            extract,
            ..Default::default()
        })
    } else {
        None
    };
    let acc = Account {
        id: id.clone(),
        provider,
        label,
        home,
        shared: false,
        email: None,
        hidden: false,
        region,
        custom: custom_cfg,
    };
    sign_in(&cfg, &acc, a.has(&["--device"]))?;
    let updated_cfg = Config::with_lock(|| {
        let mut latest = Config::load_readonly()?;
        if latest.find(&id).is_some() {
            return Err(format!(
                "'{id}' already exists. To sign it in again: espial login {id}"
            ));
        }
        latest.accounts.push(acc.clone());
        latest.save()?;
        Ok(latest)
    })?;
    println!("\nAdded '{}' as {id}. Checking its quota…", acc.label);
    report_one(&updated_cfg, &acc);
    Ok(())
}

fn cmd_recommend(rest: &[String]) -> Result<(), String> {
    let Some(a) = parse_subcommand(rest, &["--provider"], &["--json"])? else {
        return Ok(());
    };
    reject_extra_pos(&a)?;
    let filter_provider = match a.value("--provider") {
        Some(p) => Some(Provider::parse(p).ok_or_else(|| {
            format!(
                "unknown service '{p}' (use {})",
                providers::format_id_list("or")
            )
        })?),
        None => None,
    };
    let cfg = Config::load_readonly()?;
    let st = State::load();
    let now = util::now();
    let views = display::account_views(&cfg, &st, false, now);

    struct Rec<'a> {
        view: &'a display::AccountView<'a>,
        headroom: Option<f64>,
        balance: Option<&'a Balance>,
    }

    let mut items: Vec<Rec<'_>> = views
        .iter()
        .filter(|v| v.usable)
        .filter(|v| filter_provider.is_none_or(|p| v.acc.provider == p))
        .filter_map(|v| {
            let snap = v.snap.as_ref()?;
            let headroom = snap.headroom();
            let balance = snap.balance.as_ref();
            if headroom.is_none()
                && balance.is_none_or(|b| !b.remaining.is_finite() || b.remaining <= 0.0)
            {
                return None;
            }
            Some(Rec {
                view: v,
                headroom,
                balance,
            })
        })
        .collect();

    items.sort_by(|a, b| match (a.headroom, b.headroom) {
        (Some(ha), Some(hb)) => hb
            .total_cmp(&ha)
            .then_with(|| a.view.acc.id.cmp(&b.view.acc.id)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => {
            let ra = a.balance.map(|x| x.remaining).unwrap_or(0.0);
            let rb = b.balance.map(|x| x.remaining).unwrap_or(0.0);
            rb.total_cmp(&ra)
                .then_with(|| a.view.acc.id.cmp(&b.view.acc.id))
        }
    });

    if a.has(&["--json"]) {
        let to_json = |r: &Rec<'_>| {
            let checked_at = r.view.st.and_then(|s| s.last_ok_at);
            json!({
                "id": r.view.acc.id,
                "provider": r.view.acc.provider.name(),
                "label": r.view.acc.label,
                "headroom_pct": r.headroom,
                "balance": r.balance,
                "in_app": r.view.in_app,
                "offline": r.view.offline,
                "estimated_refilled": display::is_estimated_refilled(r.view.offline, r.view.snap.as_ref()),
                "checked_at": checked_at,
                "plan": r.view.snap.as_ref().and_then(Snapshot::plan_ref),
            })
        };
        let out = json!({
            "generated_at": now,
            "recommended": items.first().map(to_json),
            "candidates": items.iter().map(to_json).collect::<Vec<_>>(),
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        return Ok(());
    }

    if items.is_empty() {
        println!("No usable accounts with remaining quota or balance.");
        return Ok(());
    }
    for (idx, r) in items.iter().enumerate() {
        let mark = if idx == 0 { "★" } else { " " };
        let amount = match (r.headroom, r.balance) {
            (Some(h), Some(b)) => format!("{h:.0}% left ({})", b.formatted()),
            (Some(h), None) => format!("{h:.0}% left"),
            (None, Some(b)) => b.formatted(),
            (None, None) => "—".into(),
        };
        let note = display::offline_suffix(
            r.view.offline,
            r.view.snap.as_ref(),
            r.view.st.and_then(|s| s.last_ok_at),
            now,
        );
        println!(
            "{mark} {:<24} {:<11} {amount}{note}",
            r.view.acc.label,
            r.view.acc.provider.name()
        );
    }
    Ok(())
}

fn fmt_u64_commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn fmt_cost_cell(est: Option<f64>) -> String {
    match est {
        Some(v) if v > 0.0 && v < 0.01 => "<$0.01".into(),
        Some(v) => format!("${v:.2}"),
        None => "—".into(),
    }
}

fn fmt_hit_cell(ratio: Option<f64>) -> String {
    match ratio {
        Some(r) => format!("{:.1}%", r * 100.0),
        None => "—".into(),
    }
}

fn pad_left(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n >= w {
        s.to_string()
    } else {
        format!("{}{s}", " ".repeat(w - n))
    }
}

fn pad_right(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n >= w {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(w - n))
    }
}

fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn render_report_table(report: &UsageReport) {
    let heading = match report.group_by {
        GroupBy::Day => "DAY",
        GroupBy::Model => "MODEL",
        GroupBy::Provider => "PROVIDER",
    };
    let kw = report
        .rows
        .iter()
        .map(|r| r.key.chars().count())
        .max()
        .unwrap_or(0)
        .max(heading.len())
        .max(5);

    let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    let dumb = std::env::var_os("TERM").is_some_and(|v| v == "dumb");
    let bold = |s: &str| {
        if std::io::stdout().is_terminal() && !no_color && !dumb {
            format!("\x1b[1m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    };
    let dim = |s: &str| {
        if std::io::stdout().is_terminal() && !no_color && !dumb {
            format!("\x1b[2m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    };

    if !report.cache_present {
        println!(
            "No cached usage data yet (run `espial report` without --cached to scan local logs)."
        );
        return;
    }

    println!(
        "{}",
        bold(&format!(
            "{}  {}  {}  {}  {}  {}  {}  {}",
            pad_right(heading, kw),
            pad_left("INPUT", 12),
            pad_left("OUTPUT", 11),
            pad_left("CACHE READ", 13),
            pad_left("CACHE WRITE", 12),
            pad_left("TOTAL", 13),
            pad_left("CACHE HIT", 9),
            pad_left("EST. API COST", 13),
        ))
    );
    if report.rows.is_empty() {
        println!(
            "{}",
            dim(&format!(
                "No token usage recorded for {} to {}.",
                report.since, report.until
            ))
        );
    } else {
        for r in &report.rows {
            println!(
                "{}  {}  {}  {}  {}  {}  {}  {}",
                pad_right(&r.key, kw),
                pad_left(&fmt_u64_commas(r.counts.input), 12),
                pad_left(&fmt_u64_commas(r.counts.output), 11),
                pad_left(&fmt_u64_commas(r.counts.cache_read), 13),
                pad_left(&fmt_u64_commas(r.counts.cache_write), 12),
                pad_left(&fmt_u64_commas(r.counts.total()), 13),
                pad_left(&fmt_hit_cell(r.counts.cache_hit_ratio()), 9),
                pad_left(&fmt_cost_cell(r.estimated_cost_usd), 13),
            );
        }
        println!(
            "{}",
            bold(&format!(
                "{}  {}  {}  {}  {}  {}  {}  {}",
                pad_right("TOTAL", kw),
                pad_left(&fmt_u64_commas(report.totals.counts.input), 12),
                pad_left(&fmt_u64_commas(report.totals.counts.output), 11),
                pad_left(&fmt_u64_commas(report.totals.counts.cache_read), 13),
                pad_left(&fmt_u64_commas(report.totals.counts.cache_write), 12),
                pad_left(&fmt_u64_commas(report.totals.counts.total()), 13),
                pad_left(&fmt_hit_cell(report.totals.counts.cache_hit_ratio()), 9),
                pad_left(&fmt_cost_cell(report.totals.estimated_cost_usd), 13),
            ))
        );
    }
    println!("\n{}", dim(pricing::COST_DISCLAIMER));
    if report.totals.unpriced_tokens > 0 {
        println!(
            "{}",
            dim(&format!(
                "Note: {} tokens had no built-in list price (excluded from USD total; add overrides in ~/.config/espial/pricing.json).",
                fmt_u64_commas(report.totals.unpriced_tokens)
            ))
        );
    }
}

fn render_report_csv(report: &UsageReport) {
    println!("key,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,total_tokens,requests,cache_hit_pct,estimated_cost_usd,unpriced_tokens,cost_basis");
    let emit = |r: &usage::ReportRow| {
        let hit = usage::round_pct_1(r.counts.cache_hit_ratio())
            .map(|v| format!("{v:.1}"))
            .unwrap_or_default();
        let cost = r
            .estimated_cost_usd
            .map(|v| format!("{v:.4}"))
            .unwrap_or_default();
        println!(
            "{},{},{},{},{},{},{},{hit},{cost},{},{}",
            csv_escape(&r.key),
            r.counts.input,
            r.counts.output,
            r.counts.cache_read,
            r.counts.cache_write,
            r.counts.total(),
            r.counts.requests,
            r.unpriced_tokens,
            pricing::COST_BASIS
        );
    };
    for r in &report.rows {
        emit(r);
    }
    emit(&report.totals);
}

fn render_report_md(report: &UsageReport) {
    let heading = match report.group_by {
        GroupBy::Day => "Day",
        GroupBy::Model => "Model",
        GroupBy::Provider => "Provider",
    };
    println!("| {heading} | Input | Output | Cache Read | Cache Write | Total | Cache Hit | Est. API Cost |");
    println!("| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
    for r in &report.rows {
        println!(
            "| {} | {} | {} | {} | {} | {} | {} | {} |",
            r.key.replace('|', "\\|"),
            fmt_u64_commas(r.counts.input),
            fmt_u64_commas(r.counts.output),
            fmt_u64_commas(r.counts.cache_read),
            fmt_u64_commas(r.counts.cache_write),
            fmt_u64_commas(r.counts.total()),
            fmt_hit_cell(r.counts.cache_hit_ratio()),
            fmt_cost_cell(r.estimated_cost_usd),
        );
    }
    println!(
        "| **Total** | **{}** | **{}** | **{}** | **{}** | **{}** | **{}** | **{}** |",
        fmt_u64_commas(report.totals.counts.input),
        fmt_u64_commas(report.totals.counts.output),
        fmt_u64_commas(report.totals.counts.cache_read),
        fmt_u64_commas(report.totals.counts.cache_write),
        fmt_u64_commas(report.totals.counts.total()),
        fmt_hit_cell(report.totals.counts.cache_hit_ratio()),
        fmt_cost_cell(report.totals.estimated_cost_usd),
    );
    println!("\n*{}*", pricing::COST_DISCLAIMER);
    if report.totals.unpriced_tokens > 0 {
        println!(
            "*Note: {} tokens had no built-in list price (excluded from USD total; add overrides in `~/.config/espial/pricing.json`).*",
            fmt_u64_commas(report.totals.unpriced_tokens)
        );
    }
}

fn fmt_compact_tokens(n: u64) -> String {
    if n < 1_000 {
        return n.to_string();
    }
    if n < 999_950 {
        return format!("{:.1}K", n as f64 / 1_000.0);
    }
    if n < 999_950_000 {
        return format!("{:.1}M", n as f64 / 1_000_000.0);
    }
    format!("{:.1}B", n as f64 / 1_000_000_000.0)
}

fn fmt_delta_summary(comp: &usage::ComparisonSummary) -> String {
    match comp.delta_pct {
        Some(pct) => {
            let sign = if pct > 0.0 { "+" } else { "" };
            format!("{sign}{pct:.1}% {}", comp.label)
        }
        None => "no prior baseline".into(),
    }
}

fn unicode_bar(part: u64, max_val: u64, width: usize) -> String {
    if max_val == 0 || part == 0 {
        return "·".repeat(width.min(1)).to_string() + &" ".repeat(width.saturating_sub(1));
    }
    let ratio = (part as f64 / max_val as f64).clamp(0.0, 1.0);
    let filled = (ratio * width as f64).round().max(1.0) as usize;
    let filled = filled.min(width);
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

fn overview_budgets_json(
    cfg: Option<&Config>,
    cache: Option<&usage::UsageCache>,
    pricing: &PricingTable,
    now: i64,
) -> Option<Value> {
    let cfg = cfg?;
    let tok_budget = cfg.daily_token_budget.filter(|&v| v > 0);
    let cost_budget = cfg
        .daily_cost_budget_usd
        .filter(|v| v.is_finite() && *v > 0.0);
    if tok_budget.is_none() && cost_budget.is_none() {
        return None;
    }
    let today_report = cache.map(|c| {
        usage::build_report(
            Some(c),
            pricing,
            ReportPeriod::Today,
            GroupBy::Day,
            None,
            now,
        )
    });
    let today_tokens = today_report
        .as_ref()
        .map(|r| r.totals.counts.total())
        .unwrap_or(0);
    let today_cost = today_report
        .as_ref()
        .and_then(|r| r.totals.estimated_cost_usd);
    Some(json!({
        "daily_token_budget": tok_budget,
        "daily_cost_budget_usd": cost_budget,
        "today_tokens": today_tokens,
        "today_cost_usd": today_cost,
    }))
}

fn render_overview_table(overview: &usage::UsageOverview, budgets: Option<&Value>) {
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    let dumb = std::env::var_os("TERM").is_some_and(|v| v == "dumb");
    let tty = std::io::stdout().is_terminal() && !no_color && !dumb;
    let paint = |code: &str, s: &str| {
        if tty {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    };

    if !overview.cache_present {
        println!(
            "No cached usage data yet (run `espial report --overview` without --cached to scan local logs)."
        );
        return;
    }

    let filter_note = overview
        .provider_filter
        .map(|p| format!(" · {}", p.name()))
        .unwrap_or_default();
    let title = format!(
        "USAGE OVERVIEW ({} to {}{filter_note})",
        overview.since, overview.until
    );
    println!("{}", paint("1", &title));

    let tot = &overview.totals.counts;
    let total_tok = tot.total();
    let hit = fmt_hit_cell(tot.cache_hit_ratio());
    let cost_text = match (
        overview.totals.estimated_cost_usd,
        overview.totals.unpriced_tokens,
    ) {
        (Some(c), 0) => format!("~{}", fmt_cost_cell(Some(c))),
        (Some(c), _) => format!("~{} (partial)", fmt_cost_cell(Some(c))),
        (None, u) if u > 0 => "unpriced".into(),
        _ => "—".into(),
    };
    println!(
        "  {} tok ({})  ·  {} calls  ·  {} cache hit  ·  {} API est.",
        paint("1", &fmt_compact_tokens(total_tok)),
        fmt_delta_summary(&overview.comparison),
        fmt_u64_commas(tot.requests),
        hit,
        cost_text
    );

    if total_tok == 0 {
        println!(
            "\n{}",
            paint(
                "2",
                &format!(
                    "No token usage recorded for {} to {}.",
                    overview.since, overview.until
                )
            )
        );
        return;
    }

    let sav_note = match overview.cache_savings.estimated_saved_usd {
        Some(s) if s > 0.0 => format!(" (~{} saved on priced models)", fmt_cost_cell(Some(s))),
        _ => String::new(),
    };
    println!(
        "  {}  cache read {}  ·  input {}  ·  cache write {}  ·  output {}{sav_note}",
        paint("2", "Mix:"),
        fmt_compact_tokens(tot.cache_read),
        fmt_compact_tokens(tot.input),
        fmt_compact_tokens(tot.cache_write),
        fmt_compact_tokens(tot.output),
    );

    let peak_note = overview
        .stats
        .peak_day
        .as_ref()
        .map(|pk| {
            format!(
                " · peak {} ({})",
                pk.date,
                fmt_compact_tokens(pk.total_tokens)
            )
        })
        .unwrap_or_default();
    println!(
        "  {} {}/{} active days · avg {}/day · avg {}/call{peak_note}",
        paint("2", "Pace:"),
        overview.stats.active_days,
        overview.stats.period_days,
        fmt_compact_tokens(overview.stats.avg_tokens_per_active_day),
        fmt_compact_tokens(overview.stats.avg_tokens_per_request),
    );

    if let Some(b) = budgets {
        println!("\n{}", paint("1", "DAILY BUDGETS"));
        if let Some(lim) = b["daily_token_budget"].as_u64().filter(|&v| v > 0) {
            let used = b["today_tokens"].as_u64().unwrap_or(0);
            let pct = (used as f64 / lim as f64) * 100.0;
            let bar = unicode_bar(used.min(lim), lim, 18);
            let color = if pct >= 100.0 {
                "31"
            } else if pct >= 80.0 {
                "33"
            } else {
                "32"
            };
            println!(
                "  Tokens   {}  {}/{} ({:.0}%)",
                paint(color, &bar),
                fmt_compact_tokens(used),
                fmt_compact_tokens(lim),
                pct
            );
        }
        if let Some(lim) = b["daily_cost_budget_usd"]
            .as_f64()
            .filter(|v| v.is_finite() && *v > 0.0)
        {
            let used = b["today_cost_usd"].as_f64().unwrap_or(0.0);
            let pct = (used / lim) * 100.0;
            let bar = unicode_bar(
                (used.min(lim) * 100.0).round() as u64,
                (lim * 100.0).round() as u64,
                18,
            );
            let color = if pct >= 100.0 {
                "31"
            } else if pct >= 80.0 {
                "33"
            } else {
                "32"
            };
            println!(
                "  API est. {}  ~${:.2}/${:.2} ({:.0}%)",
                paint(color, &bar),
                used,
                lim,
                pct
            );
        }
    }

    let chart_rows: &[usage::OverviewRow] = if overview.period_kind == "today" {
        &overview.recent_7d
    } else {
        &overview.daily
    };
    let chart_title = if overview.period_kind == "today" {
        "RECENT 7 DAYS"
    } else {
        "DAILY ACTIVITY"
    };
    let max_day = chart_rows
        .iter()
        .map(|r| r.counts.total())
        .max()
        .unwrap_or(0);
    let peak_date = overview.stats.peak_day.as_ref().map(|p| p.date.as_str());
    println!("\n{}", paint("1", chart_title));
    for r in chart_rows {
        let rt = r.counts.total();
        let bar = unicode_bar(rt, max_day, 20);
        let tag = if r.key == overview.until {
            " today"
        } else if peak_date == Some(r.key.as_str()) && rt > 0 {
            " peak"
        } else {
            ""
        };
        let color = if r.key == overview.until {
            "36"
        } else if peak_date == Some(r.key.as_str()) && rt > 0 {
            "33"
        } else {
            "32"
        };
        println!(
            "  {}  {}  {}  {}  {}{}",
            r.key,
            paint(color, &bar),
            pad_left(&fmt_compact_tokens(rt), 7),
            pad_left(&fmt_hit_cell(r.counts.cache_hit_ratio()), 6),
            pad_left(&fmt_cost_cell(r.estimated_cost_usd), 8),
            paint("2", tag)
        );
    }

    if !overview.providers.is_empty() {
        println!("\n{}", paint("1", "BY PROVIDER"));
        let max_p = overview
            .providers
            .iter()
            .map(|r| r.counts.total())
            .max()
            .unwrap_or(0);
        for r in &overview.providers {
            let cost = if r.estimated_cost_usd.is_some() {
                fmt_cost_cell(r.estimated_cost_usd)
            } else {
                "unpriced".into()
            };
            println!(
                "  {}  {}  {}  {}  {}  {}",
                pad_right(&r.key, 12),
                paint("34", &unicode_bar(r.counts.total(), max_p, 16)),
                pad_left(&format!("{:.1}%", r.share_pct), 5),
                pad_left(&fmt_compact_tokens(r.counts.total()), 7),
                pad_left(&fmt_hit_cell(r.counts.cache_hit_ratio()), 6),
                pad_left(&cost, 8),
            );
        }
    }

    if !overview.models.is_empty() {
        println!("\n{}", paint("1", "TOP MODELS"));
        let shown = &overview.models[..overview.models.len().min(8)];
        let mw = shown
            .iter()
            .map(|r| r.key.chars().count())
            .max()
            .unwrap_or(10)
            .clamp(10, 28);
        let max_m = shown.iter().map(|r| r.counts.total()).max().unwrap_or(0);
        for r in shown {
            let name = if r.key.chars().count() > mw {
                format!(
                    "{}…",
                    r.key.chars().take(mw.saturating_sub(1)).collect::<String>()
                )
            } else {
                r.key.clone()
            };
            let cost = if r.estimated_cost_usd.is_some() {
                fmt_cost_cell(r.estimated_cost_usd)
            } else {
                "unpriced".into()
            };
            println!(
                "  {}  {}  {}  {}  {}  {}",
                pad_right(&name, mw),
                paint("35", &unicode_bar(r.counts.total(), max_m, 14)),
                pad_left(&format!("{:.1}%", r.share_pct), 5),
                pad_left(&fmt_compact_tokens(r.counts.total()), 7),
                pad_left(&fmt_hit_cell(r.counts.cache_hit_ratio()), 6),
                pad_left(&cost, 8),
            );
        }
        if overview.models.len() > shown.len() {
            println!(
                "  {}",
                paint(
                    "2",
                    &format!(
                        "+{} more models (use --format json for full list)",
                        overview.models.len() - shown.len()
                    )
                )
            );
        }
    }

    println!("\n{}", paint("2", pricing::COST_DISCLAIMER));
    if !overview.unpriced_models.is_empty() {
        let preview = overview
            .unpriced_models
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let more = if overview.unpriced_models.len() > 5 {
            format!(" (+{} more)", overview.unpriced_models.len() - 5)
        } else {
            String::new()
        };
        println!(
            "{}",
            paint(
                "2",
                &format!(
                    "Unpriced models ({} tok): {preview}{more}. Add optional overrides in ~/.config/espial/pricing.json.",
                    fmt_u64_commas(overview.totals.unpriced_tokens)
                )
            )
        );
    }
}

fn render_overview_md(overview: &usage::UsageOverview) {
    let filter = overview
        .provider_filter
        .map(|p| format!(" ({})", p.name()))
        .unwrap_or_default();
    println!(
        "## Usage Overview: {} to {}{filter}\n",
        overview.since, overview.until
    );
    if !overview.cache_present {
        println!("No cached usage data yet.");
        return;
    }
    let tot = &overview.totals.counts;
    let cost_s = overview
        .totals
        .estimated_cost_usd
        .map(|v| format!("~${v:.2}"))
        .unwrap_or_else(|| "unpriced".into());
    println!(
        "- **Total tokens:** {} ({})",
        fmt_u64_commas(tot.total()),
        fmt_delta_summary(&overview.comparison)
    );
    println!("- **API calls:** {}", fmt_u64_commas(tot.requests));
    println!(
        "- **Cache hit:** {} ({} read, {} write)",
        fmt_hit_cell(tot.cache_hit_ratio()),
        fmt_u64_commas(tot.cache_read),
        fmt_u64_commas(tot.cache_write)
    );
    if let Some(saved) = overview
        .cache_savings
        .estimated_saved_usd
        .filter(|&v| v > 0.0)
    {
        println!("- **Est. cache savings (priced models):** ~${saved:.2}");
    }
    println!("- **Est. API cost:** {cost_s}");
    println!(
        "- **Active days:** {}/{} · **Avg/day:** {} · **Avg/call:** {}\n",
        overview.stats.active_days,
        overview.stats.period_days,
        fmt_compact_tokens(overview.stats.avg_tokens_per_active_day),
        fmt_compact_tokens(overview.stats.avg_tokens_per_request)
    );

    println!("### By Provider\n");
    println!("| Provider | Share | Tokens | Cache Hit | Est. API Cost |");
    println!("| :--- | ---: | ---: | ---: | ---: |");
    for r in &overview.providers {
        println!(
            "| {} | {:.1}% | {} | {} | {} |",
            r.key,
            r.share_pct,
            fmt_u64_commas(r.counts.total()),
            fmt_hit_cell(r.counts.cache_hit_ratio()),
            r.estimated_cost_usd
                .map(|_| fmt_cost_cell(r.estimated_cost_usd))
                .unwrap_or_else(|| "unpriced".into()),
        );
    }

    println!("\n### Top Models\n");
    println!("| Model | Share | Tokens | Cache Hit | Est. API Cost |");
    println!("| :--- | ---: | ---: | ---: | ---: |");
    for r in overview.models.iter().take(10) {
        println!(
            "| {} | {:.1}% | {} | {} | {} |",
            r.key.replace('|', "\\|"),
            r.share_pct,
            fmt_u64_commas(r.counts.total()),
            fmt_hit_cell(r.counts.cache_hit_ratio()),
            r.estimated_cost_usd
                .map(|_| fmt_cost_cell(r.estimated_cost_usd))
                .unwrap_or_else(|| "unpriced".into()),
        );
    }

    println!("\n*{}*", pricing::COST_DISCLAIMER);
    if !overview.unpriced_models.is_empty() {
        println!(
            "*Unpriced models (excluded from USD total): {}.*",
            overview.unpriced_models.join(", ")
        );
    }
}

fn cmd_report(rest: &[String]) -> Result<(), String> {
    let Some(a) = parse_subcommand(
        rest,
        &["--since", "--by", "--format", "--provider"],
        &["--today", "--week", "--month", "--cached", "--overview"],
    )?
    else {
        return Ok(());
    };
    reject_extra_pos(&a)?;

    let is_overview = a.has(&["--overview"]);
    if is_overview && a.value("--by").is_some() {
        return Err("cannot combine --overview and --by".into());
    }

    let mut period_flags = 0usize;
    let mut period = ReportPeriod::Week;
    if a.has(&["--today"]) {
        period_flags += 1;
        period = ReportPeriod::Today;
    }
    if a.has(&["--week"]) {
        period_flags += 1;
        period = ReportPeriod::Week;
    }
    if a.has(&["--month"]) {
        period_flags += 1;
        period = ReportPeriod::Month;
    }
    if let Some(since_str) = a.value("--since") {
        period_flags += 1;
        let ts = util::parse_date_ymd(since_str)
            .ok_or_else(|| format!("bad --since '{since_str}': expected YYYY-MM-DD"))?;
        period = ReportPeriod::Since(ts);
    }
    if period_flags > 1 {
        return Err("choose only one of --today, --week, --month, or --since".into());
    }

    let group_by = match a.value("--by") {
        Some(v) => GroupBy::parse(v)
            .ok_or_else(|| format!("bad --by '{v}': use day, model, or provider"))?,
        None => GroupBy::Day,
    };
    let format = match a.value("--format") {
        Some(v) => match v.trim().to_ascii_lowercase().as_str() {
            "table" => "table",
            "json" => "json",
            "csv" => "csv",
            "md" | "markdown" => "md",
            _ => return Err(format!("bad --format '{v}': use table, json, csv, or md")),
        },
        None => "table",
    };
    if is_overview && format == "csv" {
        return Err("--overview supports table, json, or md format".into());
    }
    let provider_filter =
        match a.value("--provider") {
            Some(v) => Some(UsageProvider::parse(v).ok_or_else(|| {
                format!("bad --provider '{v}': use claude, codex, or antigravity")
            })?),
            None => None,
        };

    let pricing = PricingTable::load_strict()?;
    let now = util::now();
    if let ReportPeriod::Since(ts) = period {
        if ts > util::start_of_utc_day(now) {
            return Err("bad --since: date cannot be in the future".into());
        }
    }
    let cache = if a.has(&["--cached"]) {
        usage::load_cache_readonly(&usage::cache_path())
    } else {
        Some(usage::refresh_default(now)?)
    };

    if is_overview {
        let overview =
            usage::build_overview(cache.as_ref(), &pricing, period, provider_filter, now);
        let cfg_opt = Config::load_readonly().ok();
        let budgets = overview_budgets_json(cfg_opt.as_ref(), cache.as_ref(), &pricing, now);
        match format {
            "json" => {
                let mut v = usage::overview_to_json(&overview, None, |s| s.to_string());
                if overview.cache_present {
                    if let (Some(obj), Some(b)) = (v.as_object_mut(), budgets) {
                        obj.insert("budgets".into(), b);
                    }
                }
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            }
            "md" => render_overview_md(&overview),
            _ => render_overview_table(&overview, budgets.as_ref()),
        }
        return Ok(());
    }

    let report = usage::build_report(
        cache.as_ref(),
        &pricing,
        period,
        group_by,
        provider_filter,
        now,
    );

    match format {
        "json" => {
            let v = usage::report_to_json(&report, None, |s| s.to_string());
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
        }
        "csv" => render_report_csv(&report),
        "md" => render_report_md(&report),
        _ => render_report_table(&report),
    }
    Ok(())
}

fn cmd_login(rest: &[String]) -> Result<(), String> {
    let Some(a) = parse_subcommand(rest, &[], &["--device"])? else {
        return Ok(());
    };
    let [id] = a.pos.as_slice() else {
        return Err("usage: espial login <id>".into());
    };
    let cfg = Config::load()?;
    let acc = cfg
        .find(id)
        .ok_or_else(|| format!("no account '{id}' (see `espial list`)"))?
        .clone();
    sign_in(&cfg, &acc, a.has(&["--device"]))?;
    report_one(&cfg, &acc);
    Ok(())
}

fn cmd_list(rest: &[String]) -> Result<(), String> {
    let Some(a) = parse_subcommand(rest, &[], &[])? else {
        return Ok(());
    };
    reject_extra_pos(&a)?;
    let cfg = Config::load_readonly()?;
    if cfg.accounts.is_empty() {
        println!("No accounts yet (see `espial help`).");
    } else {
        display::print_list(&cfg, &State::load());
    }
    Ok(())
}

fn cmd_rename(rest: &[String]) -> Result<(), String> {
    let Some(a) = parse_subcommand(rest, &[], &[])? else {
        return Ok(());
    };
    let [id, label] = a.pos.as_slice() else {
        return Err("usage: espial rename <id> \"New label\"".into());
    };
    Config::with_lock(|| {
        let mut cfg = Config::load_readonly()?;
        let acc = cfg
            .find_mut(id)
            .ok_or_else(|| format!("no account '{id}'"))?;
        acc.label = label.clone();
        cfg.save()
    })?;
    println!("Renamed {id} to '{label}'.");
    Ok(())
}

fn cmd_visibility(rest: &[String], hidden: bool) -> Result<(), String> {
    let Some(a) = parse_subcommand(rest, &[], &[])? else {
        return Ok(());
    };
    let [target] = a.pos.as_slice() else {
        let verb = if hidden { "hide" } else { "show" };
        return Err(format!("usage: espial {verb} <id|service>"));
    };
    let labels = Config::with_lock(|| {
        let mut cfg = Config::load_readonly()?;
        let labels = cfg.set_hidden_matching(target, hidden)?;
        cfg.save()?;
        Ok(labels)
    })?;
    let verb = if hidden { "Hidden" } else { "Shown" };
    println!("{verb}: {}", labels.join(", "));
    Ok(())
}

fn cmd_config(rest: &[String]) -> Result<(), String> {
    let Some(a) = parse_subcommand(rest, &[], &["--json"])? else {
        return Ok(());
    };
    match a.pos.as_slice() {
        [] => {
            let cfg = Config::load_readonly()?;
            if a.has(&["--json"]) {
                let out = serde_json::json!({
                    "interval_secs": cfg.interval_secs,
                    "antigravity_pools": cfg.antigravity_pools,
                    "daily_token_budget": cfg.daily_token_budget,
                    "daily_cost_budget_usd": cfg.daily_cost_budget_usd,
                });
                println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
            } else {
                let pools = if cfg.antigravity_pools.is_empty() {
                    "all".to_string()
                } else {
                    cfg.antigravity_pools.join(", ")
                };
                let tok_b = cfg
                    .daily_token_budget
                    .map(fmt_compact_tokens)
                    .unwrap_or_else(|| "off".into());
                let cost_b = cfg
                    .daily_cost_budget_usd
                    .map(|v| format!("${v:.2}"))
                    .unwrap_or_else(|| "off".into());
                println!("interval_secs: {}", cfg.interval_secs);
                println!("antigravity_pools: {pools}");
                println!("daily_token_budget: {tok_b}");
                println!("daily_cost_budget_usd: {cost_b}");
            }
            Ok(())
        }
        [k, v] if k == "set-interval" => {
            let secs: u64 = v.parse().map_err(|_| format!("bad interval '{v}'"))?;
            let saved = Config::with_lock(|| {
                let mut cfg = Config::load_readonly()?;
                cfg.interval_secs = secs.max(60);
                cfg.save()?;
                Ok(cfg.interval_secs)
            })?;
            println!("interval_secs = {saved}");
            Ok(())
        }
        [k, v] if k == "set-pools" => {
            let next_pools = match v.trim().to_ascii_lowercase().as_str() {
                "all" | "empty" => Vec::new(),
                "gemini" => vec!["Gemini".into()],
                "both" => vec!["Gemini".into(), "Claude/GPT".into()],
                _ => v
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect(),
            };
            let saved = Config::with_lock(|| {
                let mut cfg = Config::load_readonly()?;
                cfg.antigravity_pools = next_pools;
                cfg.save()?;
                Ok(cfg.antigravity_pools)
            })?;
            println!("antigravity_pools = {saved:?}");
            Ok(())
        }
        [k, v] if k == "set-token-budget" => {
            let parsed = config::parse_token_budget(v)?;
            let saved = Config::with_lock(|| {
                let mut cfg = Config::load_readonly()?;
                cfg.daily_token_budget = parsed;
                cfg.save()?;
                Ok(cfg.daily_token_budget)
            })?;
            match saved {
                Some(n) => println!("daily_token_budget = {} ({n})", fmt_compact_tokens(n)),
                None => println!("daily_token_budget = off"),
            }
            Ok(())
        }
        [k, v] if k == "set-cost-budget" => {
            let parsed = config::parse_cost_budget_usd(v)?;
            let saved = Config::with_lock(|| {
                let mut cfg = Config::load_readonly()?;
                cfg.daily_cost_budget_usd = parsed;
                cfg.save()?;
                Ok(cfg.daily_cost_budget_usd)
            })?;
            match saved {
                Some(usd) => println!("daily_cost_budget_usd = ${usd:.2}"),
                None => println!("daily_cost_budget_usd = off"),
            }
            Ok(())
        }
        _ => Err(
            "usage: espial config [--json | set-interval <secs> | set-pools <all|gemini|both> | set-token-budget <N|off> | set-cost-budget <USD|off>]"
                .into(),
        ),
    }
}

fn cmd_remove(rest: &[String]) -> Result<(), String> {
    let Some(a) = parse_subcommand(rest, &[], &[])? else {
        return Ok(());
    };
    let [id] = a.pos.as_slice() else {
        return Err("usage: espial remove <id>".into());
    };
    let acc = Config::with_lock(|| {
        let mut cfg = Config::load_readonly()?;
        let pos = cfg
            .accounts
            .iter()
            .position(|x| &x.id == id)
            .ok_or_else(|| format!("no account '{id}'"))?;
        let acc = cfg.accounts.remove(pos);
        if acc.provider == Provider::Antigravity {
            if let Some(e) = &acc.email {
                if !cfg.antigravity_forgotten.contains(e) {
                    cfg.antigravity_forgotten.push(e.clone());
                }
            }
        }
        cfg.save()?;
        Ok(acc)
    })?;
    if acc.provider.uses_keyring() {
        keyring::clear(&acc.id);
        println!("Removed '{}' and its saved API key.", acc.label);
    } else if acc.provider.auth() == AuthKind::AppLocal && acc.email.is_some() {
        // Also drops a Google sign-in saved by an older espial, if there is one.
        keyring::clear(&acc.id);
        println!(
            "Removed '{}'. espial won't remember it again, even when the app shows it.",
            acc.label
        );
    } else if acc.shared {
        println!(
            "Removed '{}' from the list. The {} app's own login is untouched.",
            acc.label,
            acc.provider.title()
        );
    } else {
        println!(
            "Removed '{}'. Its login is still in {}; delete that folder to discard it.",
            acc.label,
            acc.home.as_deref().unwrap_or("?")
        );
    }
    Ok(())
}

fn mode_bits(p: &Path) -> Option<u32> {
    std::fs::metadata(p)
        .ok()
        .map(|m| m.permissions().mode() & 0o777)
}

fn resolved_bin_path() -> String {
    let installed = util::home().join(".local/bin/espial");
    if installed.is_file() {
        installed.display().to_string()
    } else {
        std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "espial".to_string())
    }
}

fn check_systemd_active() -> Option<String> {
    let out = Command::new("systemctl")
        .args(["--user", "is-active", "espial.service"])
        .output()
        .ok()?;
    let st = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if st.is_empty() {
        None
    } else {
        Some(st)
    }
}

fn collect_doctor_checks() -> (bool, Vec<Value>) {
    let mut checks: Vec<Value> = Vec::new();
    let mut push = |name: &str, status: &str, detail: String| {
        checks.push(json!({
            "name": name,
            "status": status,
            "detail": detail,
        }));
    };

    // 1. Config
    let cfg_path = Config::path();
    let cfg = match Config::load_readonly() {
        Ok(c) => {
            let visible = c.accounts.iter().filter(|a| !a.hidden).count();
            let hidden = c.accounts.len().saturating_sub(visible);
            if !cfg_path.exists() {
                push(
                    "config",
                    "warn",
                    format!("{} not created yet (0 accounts)", util::tilde(&cfg_path)),
                );
            } else if let Some(m) = mode_bits(&cfg_path).filter(|&m| m != 0o600) {
                push(
                    "config",
                    "warn",
                    format!(
                        "{} mode is {:04o} (expected 0600); {visible} visible, {hidden} hidden",
                        util::tilde(&cfg_path),
                        m
                    ),
                );
            } else {
                push(
                    "config",
                    "pass",
                    format!(
                        "{} valid (0600); {visible} visible, {hidden} hidden",
                        util::tilde(&cfg_path)
                    ),
                );
            }
            Some(c)
        }
        Err(e) => {
            push("config", "fail", format!("unreadable config: {e}"));
            None
        }
    };

    // 2. State
    let state_path = State::path();
    match State::try_load() {
        Ok(Some(st)) => {
            let age = st
                .newest_attempt()
                .map(util::fmt_ago)
                .unwrap_or_else(|| "never polled".into());
            if let Some(m) = mode_bits(&state_path).filter(|&m| m != 0o600) {
                push(
                    "state",
                    "warn",
                    format!(
                        "{} mode is {:04o} (expected 0600); last attempt {age}",
                        util::tilde(&state_path),
                        m
                    ),
                );
            } else {
                push(
                    "state",
                    "pass",
                    format!(
                        "{} valid (0600); {} cached, last attempt {age}",
                        util::tilde(&state_path),
                        st.accounts.len()
                    ),
                );
            }
        }
        Ok(None) => push(
            "state",
            "warn",
            format!(
                "{} not created yet (run `espial -l` or start daemon)",
                util::tilde(&state_path)
            ),
        ),
        Err(e) => push("state", "fail", format!("corrupt state: {e}")),
    }

    // 3. Directory permissions
    let priv_dirs = [
        util::config_dir(),
        util::data_dir(),
        util::data_dir().join("accounts"),
    ];
    let mut loose_dirs = Vec::new();
    let mut checked_dirs = 0usize;
    for d in &priv_dirs {
        if d.exists() {
            checked_dirs += 1;
            if let Some(m) = mode_bits(d).filter(|&m| m != 0o700) {
                loose_dirs.push(format!("{} ({:04o})", util::tilde(d), m));
            }
        }
    }
    if loose_dirs.is_empty() {
        push(
            "permissions",
            "pass",
            if checked_dirs == 0 {
                "no espial state directories created yet".into()
            } else {
                format!(
                    "{checked_dirs} private director{} verified (0700)",
                    if checked_dirs == 1 { "y" } else { "ies" }
                )
            },
        );
    } else {
        push(
            "permissions",
            "warn",
            format!("expected 0700 on: {}", loose_dirs.join(", ")),
        );
    }

    // 4. Provider CLIs / dependencies
    let has_prov = |p: Provider| {
        cfg.as_ref()
            .is_some_and(|c| c.accounts.iter().any(|a| !a.hidden && a.provider == p))
    };
    let codex_bin = cfg.as_ref().map(codex::bin).unwrap_or_else(|| {
        util::which("codex").unwrap_or_else(|| "/usr/lib/chatgpt/resources/codex".into())
    });
    let codex_ok = codex_bin.is_file();
    push(
        "codex",
        if codex_ok {
            "pass"
        } else if has_prov(Provider::Codex) {
            "fail"
        } else {
            "warn"
        },
        if codex_ok {
            format!("found {}", util::tilde(&codex_bin))
        } else {
            "codex CLI not found".into()
        },
    );

    let claude_bin = cfg
        .as_ref()
        .map(claude::bin)
        .unwrap_or_else(|| util::which("claude").unwrap_or_else(|| "/usr/bin/claude".into()));
    let claude_ok = claude_bin.is_file();
    push(
        "claude",
        if claude_ok {
            "pass"
        } else if has_prov(Provider::Claude) {
            "fail"
        } else {
            "warn"
        },
        if claude_ok {
            format!("found {}", util::tilde(&claude_bin))
        } else {
            "claude CLI not found".into()
        },
    );

    let has_keyring_prov = cfg.as_ref().is_some_and(|c| {
        c.accounts.iter().any(|a| {
            !a.hidden
                && (a.provider.auth() == AuthKind::Keyring
                    || (a.provider.auth() == AuthKind::OptionalKeyring
                        && !a.custom.as_ref().is_some_and(|cc| cc.no_auth)))
        })
    });
    let secret_ok = util::which("secret-tool").is_some();
    push(
        "keyring",
        if secret_ok {
            "pass"
        } else if has_keyring_prov {
            "fail"
        } else {
            "warn"
        },
        if secret_ok {
            "secret-tool available for API keys".into()
        } else {
            "secret-tool not found (needed for keyring-stored API keys)".into()
        },
    );

    let ag_up = antigravity::daemon_running();
    push(
        "antigravity",
        if ag_up { "pass" } else { "warn" },
        if ag_up {
            "local Antigravity language-server daemon detected".into()
        } else {
            "Antigravity app is not currently running".into()
        },
    );

    if let Some(c) = cfg.as_ref() {
        let mut custom_issues = Vec::new();
        let mut custom_count = 0usize;
        for a in c
            .accounts
            .iter()
            .filter(|a| !a.hidden && a.provider == Provider::Custom)
        {
            custom_count += 1;
            match &a.custom {
                None => custom_issues.push(format!("{}: missing custom config", a.id)),
                Some(cc) => {
                    if let Err(e) = custom::validate_config(cc) {
                        custom_issues.push(format!("{}: {e}", a.id));
                    }
                }
            }
        }
        if custom_count > 0 {
            if custom_issues.is_empty() {
                push(
                    "custom",
                    "pass",
                    format!("{custom_count} custom endpoint(s) validated"),
                );
            } else {
                push("custom", "fail", custom_issues.join("; "));
            }
        }
    }

    // 5. Systemd user service
    let unit_path = util::config_home().join("systemd/user/espial.service");
    let expected_unit = render_service_unit(&resolved_bin_path());
    if !unit_path.exists() {
        push(
            "systemd",
            "warn",
            format!(
                "{} not installed (run `espial service --install`)",
                util::tilde(&unit_path)
            ),
        );
    } else {
        let synced = std::fs::read_to_string(&unit_path)
            .map(|c| c == expected_unit)
            .unwrap_or(false);
        let active = check_systemd_active().unwrap_or_else(|| "unknown".into());
        let status = if synced && active == "active" {
            "pass"
        } else {
            "warn"
        };
        push(
            "systemd",
            status,
            format!(
                "{} (unit {}; service {active})",
                util::tilde(&unit_path),
                if synced {
                    "current"
                } else {
                    "outdated — run `espial service --install`"
                }
            ),
        );
    }

    // 6. GNOME Shell extension
    let ext_dir = util::data_dir()
        .parent()
        .map(|p| p.join("gnome-shell/extensions/espial@hamza-gouda"))
        .unwrap_or_else(|| {
            util::home().join(".local/share/gnome-shell/extensions/espial@hamza-gouda")
        });
    let meta_ok = ext_dir.join("metadata.json").is_file();
    let schema_ok = ext_dir.join("schemas/gschemas.compiled").is_file();
    if meta_ok && schema_ok {
        push(
            "gnome_extension",
            "pass",
            format!("installed at {}", util::tilde(&ext_dir)),
        );
    } else if meta_ok {
        push(
            "gnome_extension",
            "warn",
            format!(
                "missing schemas/gschemas.compiled in {}",
                util::tilde(&ext_dir)
            ),
        );
    } else {
        push(
            "gnome_extension",
            "warn",
            format!("not installed at {}", util::tilde(&ext_dir)),
        );
    }

    // 7. MCP server readiness
    push(
        "mcp",
        "pass",
        format!(
            "stdio server ready at {} (cache-only by default)",
            resolved_bin_path()
        ),
    );

    let has_fail = checks.iter().any(|c| c["status"] == "fail");
    (!has_fail, checks)
}

fn cmd_doctor(rest: &[String]) -> Result<(), String> {
    let Some(a) = parse_subcommand(rest, &[], &["--json"])? else {
        return Ok(());
    };
    reject_extra_pos(&a)?;
    let (ok, checks) = collect_doctor_checks();
    if a.has(&["--json"]) {
        let out = json!({
            "ok": ok,
            "version": env!("CARGO_PKG_VERSION"),
            "checks": checks,
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    } else {
        for c in &checks {
            let icon = match c["status"].as_str() {
                Some("pass") => "✓",
                Some("warn") => "!",
                _ => "✗",
            };
            println!(
                "{icon} {:<16} {}",
                c["name"].as_str().unwrap_or(""),
                c["detail"].as_str().unwrap_or("")
            );
        }
    }
    if ok {
        Ok(())
    } else {
        Err("one or more diagnostic checks failed".into())
    }
}

fn cmd_daemon(rest: &[String]) -> Result<(), String> {
    let Some(a) = parse_subcommand(rest, &["--interval"], &[])? else {
        return Ok(());
    };
    reject_extra_pos(&a)?;
    let flag = match a.value("--interval") {
        Some(v) => Some(
            v.parse::<u64>()
                .map_err(|_| format!("bad --interval '{v}'"))?,
        ),
        None => None,
    };
    eprintln!("espial daemon started");
    // Wake every 30 s; each account is checked when it's due (sooner while it's in use).
    let mut last_errors = String::new();
    let mut last_daemon_err = String::new();
    loop {
        usage::refresh_default_if_stale(60, util::now());
        match Config::load() {
            Ok(mut cfg) => {
                if let Some(secs) = flag {
                    cfg.interval_secs = secs.max(60);
                }
                if cfg.accounts.iter().any(|a| !a.hidden) {
                    match poll::poll(&cfg, false, None) {
                        Ok(st) => {
                            last_daemon_err.clear();
                            let errors: Vec<String> = st
                                .accounts
                                .iter()
                                .filter(|(id, _)| cfg.find(id).is_some_and(|a| !a.hidden))
                                .filter_map(|(id, s)| {
                                    s.error.as_ref().map(|e| format!("{id}: {e}"))
                                })
                                .collect();
                            let joined = errors.join("; ");
                            if joined != last_errors && !joined.is_empty() {
                                eprintln!("{joined}");
                            }
                            last_errors = joined;
                        }
                        Err(e) => {
                            if e != last_daemon_err {
                                eprintln!("poll failed: {e}");
                                last_daemon_err = e;
                            }
                        }
                    }
                } else {
                    last_daemon_err.clear();
                }
            }
            Err(e) => {
                if e != last_daemon_err {
                    eprintln!("{e}");
                    last_daemon_err = e;
                }
            }
        }
        std::thread::sleep(Duration::from_secs(30));
    }
}

fn render_service_unit(exec_start: &str) -> String {
    format!(
        "[Unit]\n\
         Description=espial - live quota monitor for all AI subscription accounts\n\
         After=network-online.target\n\
         Wants=network-online.target\n\
         \n\
         [Service]\n\
         ExecStart={exec_start} daemon\n\
         Restart=on-failure\n\
         RestartSec=60\n\
         TimeoutStopSec=10\n\
         KillMode=control-group\n\
         Nice=10\n\
         UMask=0077\n\
         NoNewPrivileges=yes\n\
         LockPersonality=yes\n\
         RestrictRealtime=yes\n\
         RestrictSUIDSGID=yes\n\
         RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK\n\
         SystemCallArchitectures=native\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
    )
}

fn cmd_service(rest: &[String]) -> Result<(), String> {
    let Some(a) = parse_subcommand(rest, &[], &["--install"])? else {
        return Ok(());
    };
    reject_extra_pos(&a)?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exec_start = if exe == util::home().join(".local/bin/espial") {
        "%h/.local/bin/espial".to_string()
    } else {
        exe.display().to_string()
    };
    let unit = render_service_unit(&exec_start);
    if !a.has(&["--install"]) {
        print!("{unit}");
        println!("\n# Install it with: espial service --install");
        return Ok(());
    }
    let path = util::config_home().join("systemd/user/espial.service");
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, unit).map_err(|e| format!("{}: {e}", util::tilde(&path)))?;
    println!(
        "Wrote {}.\nStart it now and at every login with:\n  systemctl --user daemon-reload && systemctl --user enable --now espial",
        util::tilde(&path)
    );
    Ok(())
}

fn cmd_mcp(rest: &[String]) -> Result<(), String> {
    let Some(a) = parse_subcommand(
        rest,
        &["--live-cooldown"],
        &["--allow-live", "--no-audit", "--print-config"],
    )?
    else {
        return Ok(());
    };
    reject_extra_pos(&a)?;
    let cooldown = match a.value("--live-cooldown") {
        Some(v) => {
            let secs = v
                .parse::<u64>()
                .map_err(|_| format!("bad --live-cooldown '{v}'"))?;
            if secs < mcp::MIN_LIVE_COOLDOWN_SECS {
                return Err(format!(
                    "--live-cooldown must be at least {} seconds",
                    mcp::MIN_LIVE_COOLDOWN_SECS
                ));
            }
            secs
        }
        None => mcp::DEFAULT_LIVE_COOLDOWN_SECS,
    };
    if a.has(&["--print-config"]) {
        mcp::print_config();
        return Ok(());
    }
    mcp::serve(mcp::Options {
        allow_live: a.has(&["--allow-live"]),
        live_cooldown_secs: cooldown,
        audit_log: !a.has(&["--no-audit"]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(test)]
    fn parse_only_args(rest: &[&str], valued: &[&str], switches: &[&str]) -> Result<Args, String> {
        let v: Vec<String> = rest.iter().map(|s| s.to_string()).collect();
        parse_args(&v, valued, switches)
    }

    #[test]
    fn service_unit_matches_shipped_file() {
        assert_eq!(
            render_service_unit("%h/.local/bin/espial"),
            include_str!("../systemd/espial.service")
        );
    }

    #[test]
    fn parse_args_supports_separator_help_and_last_flag() {
        let a = parse_only_args(
            &["--only", "first", "--only=second", "--", "-dash-label"],
            &["--only"],
            &["--json"],
        )
        .unwrap();
        assert!(!a.help);
        assert_eq!(a.value("--only"), Some("second"));
        assert_eq!(a.pos, vec!["-dash-label".to_string()]);

        let h = parse_only_args(&["--help"], &[], &[]).unwrap();
        assert!(h.help);

        assert!(parse_only_args(&["--bogus"], &[], &[]).is_err());
    }

    #[test]
    fn sanitize_and_prefix_stripping() {
        assert_eq!(sanitize("My Work_1").unwrap(), "my-work_1");
        assert!(sanitize("../etc").is_err());
        assert!(sanitize("").is_err());
        assert_eq!(strip_provider_prefix(Provider::Codex, "codex-work"), "work");
        assert_eq!(strip_provider_prefix(Provider::Codex, "codex"), "codex");
    }

    #[test]
    fn doctor_checks_have_expected_schema() {
        let (_ok, checks) = collect_doctor_checks();
        assert!(checks.iter().any(|c| c["name"] == "config"));
        assert!(checks
            .iter()
            .any(|c| c["name"] == "mcp" && c["status"] == "pass"));
        for c in &checks {
            assert!(matches!(
                c["status"].as_str(),
                Some("pass" | "warn" | "fail")
            ));
            assert!(c["detail"].as_str().is_some_and(|s| !s.is_empty()));
        }
    }
}
