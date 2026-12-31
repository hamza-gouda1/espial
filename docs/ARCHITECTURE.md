# Architecture

## System overview

Espial splits background collection from desktop presentation behind a file-locked JSON cache so the GNOME Shell UI never blocks on network calls and the CLI remains fast even when providers are unreachable.

```text
  systemd user daemon (espial.service)  ──or──  manual CLI (espial -l)
                          │
                          ▼
             state.lock + poll::poll()
         (std::thread::scope parallel fetch)
                          │
                          ▼
          src/providers/mod.rs (REGISTRY)
   ┌──────────┬───────────┬──────────┬──────────┐
   ▼          ▼           ▼          ▼          ▼
codex    antigravity   claude     zai / or   deepseek / kimi / custom
(CLI)    (127.0.0.1)   (OAuth)    (Keyring)  (Keyring / declarative HTTP)
   └──────────┴───────────┴──────────┴──────────┘
                          │
                          ▼  atomic 0600 write (tmp + fsync + rename)
         ~/.local/share/espial/{state.json, history.jsonl, usage-cache.json}
                          │
            Gio.FileMonitor (event-driven)
                          ▼
   espial --json --cached --all  ──▶  GNOME Shell Extension (extension.js + logic.js)
                                 ──▶  GTK 4 / Libadwaita Preferences (prefs.js)
   espial report (CLI)           ──▶  Table / JSON / CSV / Markdown usage reports
   espial mcp (stdio JSON-RPC)   ──▶  MCP Clients (5 read-only tools, 2 resources)
```

## Design constraints

- **Single compact binary:** Release builds (`opt-level = "s"`, LTO, `codegen-units = 1`, `strip = true`, `panic = "abort"`) produce a ~2.51 MiB stripped CLI, MCP server & daemon binary dynamically linking only `libc.so.6` and `libgcc_s.so.1`, with `#![forbid(unsafe_code)]` enabled at the crate root.
- **Minimal dependency surface:** Three direct crates in [`Cargo.toml`](../Cargo.toml) (`serde`, `serde_json`, `ureq` with `rustls` TLS backed by `ring`, 53 total packages in `Cargo.lock`). There is no async runtime, no OpenSSL system linkage, no external MCP framework crate, and no external datetime crate—RFC 3339 timestamps are parsed using Howard Hinnant's civil-calendar algorithm in [`src/util.rs`](../src/util.rs).
- **Event-driven GNOME Shell integration:** The extension reads cached snapshots via `espial --json --cached --all` and watches `~/.config/espial` and `~/.local/share/espial` through `Gio.FileMonitor`, avoiding background Shell timer polling and frame drops.

## Module map

### Rust CLI, MCP Server & Daemon (`src/`)

| Module | Responsibility |
|---|---|
| [`src/main.rs`](../src/main.rs) | Crate-level `#![forbid(unsafe_code)]`, CLI dispatch (`status`, `add`, `login`, `recommend`, `report`, `list`, `rename`, `hide`, `show`, `remove`, `config`, `doctor`, `daemon`, `service`, `mcp`), `--` separator, and subcommand help |
| [`src/mcp.rs`](../src/mcp.rs) | Security-hardened stdio MCP server (`get_quota`, `recommend_account`, `get_alerts`, `get_quota_history`, `get_usage_report`, resources, monotonic rate limiter & cooldown, bounded framing, ANSI/OSC/bidi/secret sanitizer, `0600` audit log) |
| [`src/usage.rs`](../src/usage.rs) | Privacy-first local token counter, incremental `dev:ino`-keyed cache (`~/.local/share/espial/usage-cache.json`, `0600`), and `UsageOverview` aggregation (period deltas, daily buckets, provider/model share splits, peak-day stats, cache savings, and `week_total_tokens` in `today_summary_from_cache`): Claude Code & Antigravity verified on disk (additive `CHECKPOINT` calls); Codex CLI from upstream `openai/codex` rollout schema (tested on synthetic fixtures, not verified against live Codex files on this machine) |
| [`src/pricing.rs`](../src/pricing.rs) | Built-in public API list prices per 1M tokens, cache-savings estimation (accounting for `cache_write` surcharges), and optional validated `~/.config/espial/pricing.json` overrides (`api_equivalent_estimate`, never billed cost; internal Antigravity model IDs unpriced unless overridden) |
| [`src/config.rs`](../src/config.rs) | `~/.config/espial/config.json` persistence under `config.lock` (`Config::with_lock` / `Config::load_readonly`), optional `region`, `custom`, `daily_token_budget`, and `daily_cost_budget_usd` fields, shared Codex detection, and Antigravity account memory |
| [`src/state.rs`](../src/state.rs) | `Window`, `Perk`, `Balance`, `Snapshot`, and `AccountState` models (`State::try_load` with `.corrupt` backup) in `~/.local/share/espial/state.json`; pool headroom & budget fallback projection |
| [`src/poll.rs`](../src/poll.rs) | File-locked `poll()` (`PollOptions`), `std::thread::scope` fan-out, adaptive busy intervals, backoff, and bounded `history.jsonl` delta compaction (including balance changes) |
| [`src/display.rs`](../src/display.rs) | Terminal ANSI table (`NO_COLOR`/`TERM=dumb`-aware) with percentage bars and balance readouts, expired-window projection, and `--json` schema (including `providers` metadata and `balance`) |
| [`src/providers/mod.rs`](../src/providers/mod.rs) | Table-driven `REGISTRY` (`Provider`, `ProviderSpec`, `AuthKind`), alias parsing, shared GNOME Keyring helpers, secret redaction, and no-redirect bounded JSON GET helper |
| [`src/providers/codex.rs`](../src/providers/codex.rs) | Spawns official `codex app-server` in an isolated `CODEX_HOME` under bounded RPC timeouts and reads `account/rateLimits/read` + credits |
| [`src/providers/antigravity.rs`](../src/providers/antigravity.rs) | Discovers the active UID-verified Antigravity language-server daemon (`~/.gemini/antigravity/daemon/hub_*.json`, PID-checked) and queries `127.0.0.1` RPC with redirects disabled |
| [`src/providers/claude.rs`](../src/providers/claude.rs) | Queries `/api/oauth/usage` with an isolated `CLAUDE_CONFIG_DIR` and renews OAuth tokens under a per-account file lock |
| [`src/providers/zai.rs`](../src/providers/zai.rs) | Queries Z.ai quota and reset-pack APIs using keys from GNOME Keyring with redirects disabled and error redaction |
| [`src/providers/openrouter.rs`](../src/providers/openrouter.rs) | Queries `GET /api/v1/key` (plus best-effort `GET /api/v1/credits`) for key budget windows, USD balance, and spend breakdowns |
| [`src/providers/deepseek.rs`](../src/providers/deepseek.rs) | Queries `GET /user/balance` and parses multi-currency decimal string balances |
| [`src/providers/kimi.rs`](../src/providers/kimi.rs) | Queries Moonshot/Kimi Open Platform `GET /v1/users/me/balance` (`.ai` USD default, `.cn` CNY with `--region cn`) |
| [`src/providers/custom.rs`](../src/providers/custom.rs) | Declarative HTTPS (or opt-in localhost HTTP) endpoint adapter with zero redirects, timeout cap, `1 MiB` response cap, header validation, and dot/index JSON extractors |
| [`src/providers/tests_http.rs`](../src/providers/tests_http.rs) | Deterministic local-TCP mock-HTTP tests covering 200/401/402/403/429, malformed JSON, `NaN`/`Inf`, oversized bodies, header validation, secret redaction, and redirect refusal |
| [`src/keyring.rs`](../src/keyring.rs) | Bounded-timeout wrapper over `secret-tool` (`service=espial`, `account=<id>`) |
| [`src/util.rs`](../src/util.rs) | XDG paths, `0700` dir helpers, `O_CREAT | O_EXCL` atomic `0600` file writes (`write_private`) with parent fsync, strict finite-number & RFC 3339 parsers, email masking, and `ureq` clients |
| [`tests/cli_integration.rs`](../tests/cli_integration.rs) | Subprocess CLI integration tests covering `doctor --json`, `recommend`, balance rendering, custom URL validation, `--` separator, and flag validation |
| [`tests/mcp_stdio.rs`](../tests/mcp_stdio.rs) | Subprocess stdio integration tests verifying JSON-RPC lifecycle, multi-provider/balance parity, non-mutating cache reads, redaction, `--print-config`, and `0600` audit logging |

### GNOME Shell Extension & Tooling

| Path | Responsibility |
|---|---|
| [`gnome-extension/espial@hamza-gouda/logic.js`](../gnome-extension/espial@hamza-gouda/logic.js) | Pure ES module for dynamic `resolveServices()`, offline/refilled wording, active urgency, balance formatting, duration formatting, severity thresholds, pool selection, panel labels, even-pace markers, burn-rate forecasts, and Usage analytics helpers (unit-tested in Node) |
| [`gnome-extension/espial@hamza-gouda/extension.js`](../gnome-extension/espial@hamza-gouda/extension.js) | GNOME Shell 45–49 top-bar indicator (opt-in compact token readout), keyboard-accessible popup cards (dual meters, single budget meters, balance rows), interactive async `Usage` analytics view (`Today`/`7d`/`30d`, provider chips, stacked composition, charts, `Copy summary`, `Refresh`), inline Quick Settings with daily budgets, notifications, and `Gio.FileMonitor` integration |
| [`gnome-extension/espial@hamza-gouda/prefs.js`](../gnome-extension/espial@hamza-gouda/prefs.js) | Native GTK 4 / Libadwaita preferences using dynamic `resolveServices()` (`use_markup: false`, `Adw.AlertDialog`, `menu-max-height`, daemon status/restart, MCP config copy, account management) |
| [`gnome-extension/espial@hamza-gouda/stylesheet.css`](../gnome-extension/espial@hamza-gouda/stylesheet.css) | GNOME Shell `St`-compatible styling with `.esp-dark` / `.esp-light` adaptive contrast |
| [`gnome-extension/espial@hamza-gouda/schemas/`](../gnome-extension/espial@hamza-gouda/schemas/org.gnome.shell.extensions.espial.gschema.xml) | GSettings schema (`org.gnome.shell.extensions.espial`) |
| [`dev/shelltest/`](../dev/shelltest/run.sh) | Headless Wayland GNOME Shell screenshot harness using an isolated `dconf` database and fake `espial` binary |
| [`dev/release_archive.py`](../dev/release_archive.py) | Deterministic source tarball, compiled extension zip, binary tarball, and `SHA256SUMS` packager |

## Concurrency, locking & adaptive polling

1. **Exclusive poll lock:** `poll::poll()` acquires `state.lock` before reading or writing `state.json`. If the daemon and a manual `espial -l` run simultaneously, the second waits for the first rather than racing on state or tokens.
2. **Parallel scoped fan-out:** Due accounts are fetched concurrently inside `std::thread::scope`. Antigravity's local language server serves one account at a time, so `antigravity::fetch_app` is called once per poll, matched to the matching account by email (`account_key`), and any previously unseen account is automatically added via `Config::remember_antigravity`.
3. **Adaptive intervals:** Each provider declares its `busy_interval_secs` in `REGISTRY`. When an account's usage, balance, blocked state, or perks changed within the last 15 minutes (`BUSY_FOR_SECS = 900`), `poll::interval` shortens its cadence to `60s` (Antigravity local RPC), `90s` (Codex local CLI), or `120s` (HTTPS APIs and custom endpoints), bounded by the configured base interval (default `300s`).
4. **Rate-limit backoff & visibility filtering:** HTTP/provider rate limits trigger a 15-minute backoff (`RATE_BACKOFF_SECS = 900`). Hidden accounts (`hidden = true`) are skipped unless explicitly requested with `--only <id>`.
5. **Noise-free history:** `really_changed()` compares rounded usage percentages (`(used_pct * 2.0).round()`), rounded balances (`(remaining * 100.0).round()`), `blocked`, and `perks` so sliding unused reset timestamps never spam `history.jsonl` or extend busy polling.

## Credential isolation & privacy boundaries

- **Isolated provider homes:** Codex (`CODEX_HOME`) and Claude (`CLAUDE_CONFIG_DIR`) logins live under `~/.local/share/espial/accounts/<id>/` (`0700`). Espial strips ambient `CLAUDE_CODE_OAUTH_TOKEN`, `ANTHROPIC_API_KEY`, and `ANTHROPIC_AUTH_TOKEN` when spawning `claude auth login` so existing shell credentials never hijack an account login.
- **Read-only shared logins:** Accounts marked `shared = true` (such as an existing `~/.codex` desktop login) are never refreshed or modified by Espial.
- **Keyring secrets & redirect safety:** API keys (Z.ai, OpenRouter, DeepSeek, Kimi, and custom endpoints) are stored in GNOME Keyring via `secret-tool` (`service=espial`, `account=<id>`) and never written to `config.json` or `state.json`. Key-authenticated HTTPS adapters and `custom` disable redirects (`max_redirects(0)`), cap response bodies at `1 MiB`, and scrub exact secret values from error messages.
- **Atomic private writes & sanitized outputs:** `util::write_private` writes to a sibling temporary file with mode `0600`, calls `sync_all()`, and atomically renames over the target. `history.jsonl` and `--json` stdout omit emails and tokens; display paths mask email addresses via `util::mask_email`.
- **Privacy-first local token usage cache:** `src/usage.rs` deserializes local JSONL logs through narrow typed structs that read strictly numeric token counts, timestamps, event types, sanitized model names, and FNV-1a-hashed Claude message IDs for multi-block deduplication. Prompt text, chat contents, tool outputs, file paths, project/folder names, and credentials are never stored, cached, logged, or emitted. `usage-cache.json` (`0600`, capped at `16 MiB`) keys entries solely by `<dev>:<ino>`, skips symlinks, tracks incremental byte offsets (resetting on truncation and pruning on rotation), and is read strictly read-only by `espial mcp` and `espial --cached --json`.
  - **Local provider log verification status:** Claude Code (`~/.claude/projects/**/*.jsonl`) and Antigravity (`~/.gemini/antigravity/brain/*/.system_generated/logs/transcript.jsonl` and `~/.gemini/antigravity-cli/brain/.../transcript.jsonl`, where `CHECKPOINT` records are verified distinct compaction calls that add to `PLANNER_RESPONSE` counts) were verified against files on disk. Codex CLI (`~/.codex/sessions/**/*.jsonl` and `archived_sessions/**/*.jsonl`) is implemented from the upstream `openai/codex` rollout schema (`event_msg`/`token_count` using `total_token_usage` deltas and `last_token_usage` dedup + `turn_context` model), tested on synthetic fixtures, and **not verified against live Codex files on this machine**.
- **Hardened systemd unit:** `systemd/espial.service` (kept in sync with `espial service` by a Rust unit test) runs at `Nice=10` with `NoNewPrivileges=yes`.

## UI separation & testing strategy

- **Pure JS logic:** Formatting, dynamic provider resolution, balance formatting, pool selection, even-pace math, and burn-rate projections live in [`logic.js`](../gnome-extension/espial@hamza-gouda/logic.js) with zero `gi://` or Shell imports, allowing [`tests/test_logic.mjs`](../tests/test_logic.mjs) to run under plain `node`.
- **Headless Wayland Shell QA:** [`dev/shelltest/run.sh`](../dev/shelltest/run.sh) boots `gnome-shell --headless --virtual-monitor 1400x900 --wayland --no-x11` against a disposable `dconf` profile and sample JSON generator, verifying UI changes and capturing screenshots without touching the host desktop.
