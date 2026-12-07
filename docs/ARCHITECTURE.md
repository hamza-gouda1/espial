# Architecture

## System overview

Espial splits background collection from desktop presentation behind a file-locked JSON cache so the GNOME Shell UI never blocks on network calls and the CLI remains fast even when providers are unreachable.

```text
  systemd user daemon (espial.service)  ──or──  manual CLI (espial -l)
                          │
                          ▼
             state.lock + poll::poll()
         (std::thread::scope parallel fetch)
       ┌──────────────┬──────────────┬──────────────┐
       ▼              ▼              ▼              ▼
  codex.rs      antigravity.rs   claude.rs       zai.rs
 (CODEX_HOME     (127.0.0.1      (OAuth +      (GNOME Keyring
  app-server)     local RPC)      file lock)    + HTTPS API)
       └──────────────┴──────────────┴──────────────┘
                          │
                          ▼  atomic 0600 write (tmp + fsync + rename)
         ~/.local/share/espial/{state.json, history.jsonl}
                          │
            Gio.FileMonitor (event-driven)
                          ▼
   espial --json --cached --all  ──▶  GNOME Shell Extension (extension.js + logic.js)
                                 ──▶  GTK 4 / Libadwaita Preferences (prefs.js)
   espial mcp (stdio JSON-RPC)   ──▶  AI Coding Agents (4 read-only tools, 2 resources)
```

## Design constraints

- **Single compact binary:** Release builds (`opt-level = "s"`, LTO, `codegen-units = 1`, `strip = true`, `panic = "abort"`) produce a ~2.1 MiB (~2.2 MB) CLI, MCP server & daemon binary dynamically linking only `libc.so.6` and `libgcc_s.so.1`, with optional runtime helpers for provider CLIs (`codex`, `claude`) and `secret-tool` for Z.ai keys.
- **Minimal dependency surface:** Three direct crates in [`Cargo.toml`](../Cargo.toml) (`serde`, `serde_json`, `ureq` with `rustls` TLS backed by `ring`). There is no async runtime, no OpenSSL system linkage, no external MCP framework crate, and no external datetime crate—RFC 3339 timestamps are parsed using Howard Hinnant's civil-calendar algorithm in [`src/util.rs`](../src/util.rs).
- **Event-driven GNOME Shell integration:** The extension reads cached snapshots via `espial --json --cached --all` and watches `~/.config/espial` and `~/.local/share/espial` through `Gio.FileMonitor`, avoiding background Shell timer polling and frame drops.

## Module map

### Rust CLI, MCP Server & Daemon (`src/`)

| Module | Responsibility |
|---|---|
| [`src/main.rs`](../src/main.rs) | CLI dispatch (with `--` separator & subcommand help), `doctor` diagnostics, guided `add`, `daemon` loop, `service` unit rendering, `mcp` entrypoint, and account visibility/config commands |
| [`src/mcp.rs`](../src/mcp.rs) | Security-hardened stdio MCP server (`get_quota`, `recommend_account`, `get_alerts`, `get_quota_history`, resources, monotonic rate limiter & cooldown, bounded framing, ANSI/OSC/bidi/secret sanitizer, `0600` audit log) |
| [`src/config.rs`](../src/config.rs) | `~/.config/espial/config.json` persistence under `config.lock` (`Config::with_lock` / `Config::load_readonly`), provider aliases, shared Codex detection, and Antigravity account memory |
| [`src/state.rs`](../src/state.rs) | `Window`, `Perk`, `Snapshot`, and `AccountState` models (`State::try_load` with `.corrupt` backup) in `~/.local/share/espial/state.json`; pool headroom projection |
| [`src/poll.rs`](../src/poll.rs) | File-locked `poll()` (`PollOptions`), `std::thread::scope` fan-out, adaptive busy intervals, backoff, and bounded `history.jsonl` delta compaction |
| [`src/display.rs`](../src/display.rs) | Terminal ANSI table (`NO_COLOR`/`TERM=dumb`-aware), expired-window projection (`account_views()` / `projected()`), and `--json` schema consumed by the extension |
| [`src/codex.rs`](../src/codex.rs) | Spawns official `codex app-server` in an isolated `CODEX_HOME` under bounded RPC timeouts and reads `account/rateLimits/read` + credits |
| [`src/antigravity.rs`](../src/antigravity.rs) | Discovers the active UID-verified Antigravity language-server daemon (`~/.gemini/antigravity/daemon/hub_*.json`, PID-checked) and queries `127.0.0.1` RPC with redirects disabled |
| [`src/claude.rs`](../src/claude.rs) | Queries `/api/oauth/usage` with an isolated `CLAUDE_CONFIG_DIR` and renews OAuth tokens under a per-account file lock |
| [`src/zai.rs`](../src/zai.rs) | Queries Z.ai quota and reset-pack APIs using keys fetched from GNOME Keyring |
| [`src/keyring.rs`](../src/keyring.rs) | Bounded-timeout wrapper over `secret-tool` (`service=espial`, `account=<id>`) |
| [`src/util.rs`](../src/util.rs) | XDG paths, `0700` dir helpers, `O_CREAT | O_EXCL` atomic `0600` file writes (`write_private`) with parent fsync, strict finite-number & RFC 3339 parsers, email masking, and `ureq` client |
| [`tests/cli_integration.rs`](../tests/cli_integration.rs) | Subprocess CLI integration tests covering `espial doctor --json`, `--` separator, help, and flag validation |
| [`tests/mcp_stdio.rs`](../tests/mcp_stdio.rs) | Subprocess stdio integration tests verifying JSON-RPC lifecycle, non-mutating cache reads, redaction, `--print-config`, and `0600` audit logging |

### GNOME Shell Extension & Tooling

| Path | Responsibility |
|---|---|
| [`gnome-extension/espial@hamza-gouda/logic.js`](../gnome-extension/espial@hamza-gouda/logic.js) | Pure ES module for duration formatting, severity thresholds, pool selection, panel labels, even-pace markers, and burn-rate forecasts (unit-tested in Node) |
| [`gnome-extension/espial@hamza-gouda/extension.js`](../gnome-extension/espial@hamza-gouda/extension.js) | GNOME Shell 45–49 top-bar indicator, keyboard-accessible popup cards, inline Quick Settings, notifications, and `Gio.FileMonitor` integration |
| [`gnome-extension/espial@hamza-gouda/prefs.js`](../gnome-extension/espial@hamza-gouda/prefs.js) | Native GTK 4 / Libadwaita preferences (`use_markup: false`, `Adw.AlertDialog`, `menu-max-height`, daemon status/restart, MCP config copy, account management) |
| [`gnome-extension/espial@hamza-gouda/stylesheet.css`](../gnome-extension/espial@hamza-gouda/stylesheet.css) | GNOME Shell `St`-compatible styling with `.esp-dark` / `.esp-light` adaptive contrast |
| [`gnome-extension/espial@hamza-gouda/schemas/`](../gnome-extension/espial@hamza-gouda/schemas/org.gnome.shell.extensions.espial.gschema.xml) | GSettings schema (`org.gnome.shell.extensions.espial`) |
| [`dev/shelltest/`](../dev/shelltest/run.sh) | Headless Wayland GNOME Shell screenshot harness using an isolated `dconf` database and fake `espial` binary |
| [`dev/release_archive.py`](../dev/release_archive.py) | Deterministic source tarball, compiled extension zip, binary tarball, and `SHA256SUMS` packager |

## Concurrency, locking & adaptive polling

1. **Exclusive poll lock:** `poll::poll()` acquires `state.lock` before reading or writing `state.json`. If the daemon and a manual `espial -l` run simultaneously, the second waits for the first rather than racing on state or tokens.
2. **Parallel scoped fan-out:** Due accounts are fetched concurrently inside `std::thread::scope`. Antigravity's local language server serves one account at a time, so `antigravity::fetch_app` is called once per poll, matched to the matching account by email (`account_key`), and any previously unseen account is automatically added via `Config::remember_antigravity`.
3. **Adaptive intervals:** When an account's usage, blocked state, or perks changed within the last 15 minutes (`BUSY_FOR_SECS = 900`), `poll::interval` shortens its cadence to `60s` (Antigravity local RPC), `90s` (Codex local CLI), or `120s` (Claude/Z.ai HTTPS), bounded by the configured base interval (default `300s`).
4. **Rate-limit backoff & visibility filtering:** HTTP/provider rate limits trigger a 15-minute backoff (`BACKOFF_SECS = 900`). Hidden accounts (`hidden = true`) are skipped unless explicitly requested with `--only <id>`.
5. **Noise-free history:** `really_changed()` compares rounded usage percentages (`(used_pct * 2.0).round()`), `blocked`, and `perks` so sliding unused reset timestamps never spam `history.jsonl` or extend busy polling.

## Credential isolation & privacy boundaries

- **Isolated provider homes:** Codex (`CODEX_HOME`) and Claude (`CLAUDE_CONFIG_DIR`) logins live under `~/.local/share/espial/accounts/<id>/` (`0700`). Espial strips ambient `CLAUDE_CODE_OAUTH_TOKEN`, `ANTHROPIC_API_KEY`, and `ANTHROPIC_AUTH_TOKEN` when spawning `claude auth login` so existing shell credentials never hijack an account login.
- **Read-only shared logins:** Accounts marked `shared = true` (such as an existing `~/.codex` desktop login) are never refreshed or modified by Espial.
- **Keyring secrets:** Z.ai API keys are stored in GNOME Keyring via `secret-tool` (`service=espial`, `account=<id>`) and never written to `config.json` or `state.json`.
- **Atomic private writes & sanitized outputs:** `util::write_private` writes to a sibling temporary file with mode `0600`, calls `sync_all()`, and atomically renames over the target. `history.jsonl` and `--json` stdout omit emails and tokens; display paths mask email addresses via `util::mask_email`.
- **Hardened systemd unit:** `systemd/espial.service` (kept in sync with `espial service` by a Rust unit test) runs at `Nice=10` with `NoNewPrivileges=yes`.

## UI separation & testing strategy

- **Pure JS logic:** Formatting, pool selection, even-pace math, and burn-rate projections live in [`logic.js`](../gnome-extension/espial@hamza-gouda/logic.js) with zero `gi://` or Shell imports, allowing [`tests/test_logic.mjs`](../tests/test_logic.mjs) to run under plain `node`.
- **Headless Wayland Shell QA:** [`dev/shelltest/run.sh`](../dev/shelltest/run.sh) boots `gnome-shell --headless --virtual-monitor 1400x900 --wayland --no-x11` against a disposable `dconf` profile and sample JSON generator, verifying UI changes and capturing screenshots without touching the host desktop.
