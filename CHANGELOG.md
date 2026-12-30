# Changelog

All notable changes to **Espial** are documented in this file.

## [0.5.0] - 2026-12-30

### Added
- **Local Token Usage Analytics (`src/usage.rs`, `src/pricing.rs`, `espial report --overview`)**: Reads local agent logs (read-only narrow structs, `<dev>:<ino>` dedup, zero prompt/email/credential caching) with UTC daily buckets, period deltas, signed net cache savings, per-provider/model breakdowns, honest API-equivalent list-price disclaimers, and unpriced-model tracking.
- **Opt-In Daily Budgets (`src/config.rs`, CLI & GNOME Preferences)**: Added optional `daily_token_budget` and `daily_cost_budget_usd` fields in `config.json` (backward-compatible with existing configs and `state.json`).
- **GNOME `Usage` Analytics View & Top-Bar Readout (`extension.js`, `logic.js`, `prefs.js`, `stylesheet.css`)**: Added an interactive `Usage` popover view (`Today`, `7d`, `30d` histogram, provider/model filters, daily budget progress), opt-in top-bar token readout, and refreshed dark/light/settings/Usage screenshots.
- **MCP `get_usage_report` Parity (`src/mcp.rs`)**: Added cache-only read-only `get_usage_report` tool with strict JSON Schema allowlisting (`additionalProperties: false`), date/enum/limit validation, and full ANSI/bidi/zero-width/secret/PII sanitization.

### Changed
- **Warm Analog Taste v2.1 Tokens & Offline Switch UX (`extension.js`, `logic.js`, `display.rs`, `stylesheet.css`)**: Clarified offline and refilled `RECOMMENDED SWITCH` wording and active-account urgency indicators across CLI and GNOME, and updated dark/light tokens with WCAG 1.4.11 contrast guards.

### Fixed
- **Light-Mode Bar Fill Contrast (`stylesheet.css`, `tests/test_logic.mjs`)**: Raised `.esp-light .esp-bar-fill` alpha from `0.48` to `0.52` (`3.27:1` vs. track interior, `4.08:1` vs. card) and added an automated CSS contrast guard.
- **Scan Counter & Concurrent Rescan Guard (`extension.js`)**: Hardened `_usageScanCount` against overlapping rescans and ensured clean teardown in `destroy()`.

## [0.4.0] - 2026-12-20

### Added
- **Table-Driven Provider Registry (`src/providers/`)**: Moved provider adapters into `src/providers/` behind a central `REGISTRY` (`ProviderSpec`, `AuthKind`) eliminating scattered provider matches across CLI, polling, display, and MCP modules while keeping existing `config.json` and `state.json` files backward-compatible.
- **OpenRouter Adapter (`openrouter`)**: Tracks per-key limits, reset intervals, and daily/weekly/monthly spend via `GET https://openrouter.ai/api/v1/key`, plus best-effort account-wide USD balance via `GET https://openrouter.ai/api/v1/credits` when a management key is supplied.
- **DeepSeek Adapter (`deepseek`)**: Tracks multi-currency prepaid string balances (`USD`, `CNY`, etc.) and granted/topped-up breakdowns via `GET https://api.deepseek.com/user/balance`.
- **Kimi / Moonshot Adapter (`kimi`)**: Tracks Open Platform prepaid balances via `GET https://api.moonshot.ai/v1/users/me/balance` (`USD` default) or `api.moonshot.cn` (`CNY` with `--region cn`).
- **Declarative Custom HTTP Provider (`custom`)**: Configurable HTTPS endpoint (or explicit opt-in `http://127.0.0.1` / `localhost` / `[::1]`) supporting `GET`/`POST`, optional GNOME Keyring auth header/scheme, static headers, dot/index JSON extractors, zero redirects, bounded timeout (`15s` default, `30s` max), and `1 MiB` response cap.
- **Monetary Balance Support & `espial recommend`**: Added optional `Balance` model on `Snapshot`, `$X.XX left` balance rendering across CLI table/JSON/history/alerts, and `espial recommend [--provider <id>] [--json]`.
- **Dynamic Extension & MCP Parity**: Updated `logic.js`, `extension.js`, and `prefs.js` to resolve provider metadata dynamically from CLI JSON (`providers`) and render balance-only and single-budget providers cleanly without background timer polling. Updated all four read-only MCP tools to accept all eight provider ids and emit optional `balance` payloads.
- **Provider Documentation & Tests**: Added `docs/PROVIDERS.md` documenting all eight supported providers and six evaluated/excluded services, 26 deterministic local-TCP mock-HTTP tests (`src/providers/tests_http.rs`), and expanded CLI, MCP stdio, and extension unit tests.

### Security & Hardening
- **Crate-Level `#![forbid(unsafe_code)]`**: Enabled in `src/main.rs` alongside zero `unsafe` blocks and unchanged direct dependencies (`serde`, `serde_json`, `ureq`).
- **Redirect & Secret-Redaction Hardening**: Switched key-authenticated adapters (`zai`, `openrouter`, `deepseek`, `kimi`, `custom`) to `max_redirects(0)` with `1 MiB` body caps and exact secret scrubbing on error paths (including Kimi and Z.ai JSON error envelopes); expanded `custom` header validation (`proxy-authorization`, `content-type`) and `espial doctor` validation (`custom::validate_config`).
- **Expanded MCP Secret Redaction**: Added `ghs_`, `ghu_`, `github_pat_`, and `xai-` token prefix scrubbing.

## [0.3.1] - 2026-12-07

### Fixed
- **GNOME Shell Popup Menu Initialization (`extension.js`)**: Seed `_renderMenu()` during indicator startup and render the first loaded snapshot even while the menu is closed so GNOME Shell's `PopupMenu.open()` does not exit early on an empty menu.
- **Headless Shell Test Harness (`dev/shelltest/`)**: Assert `ESPIAL-TEST menu-open: true` and non-empty menu text in `dev/shelltest/run.sh` so unopenable menus fail CI/QA checks.

## [0.3.0] - 2026-12-07

### Added
- **`espial doctor [--json]`**: Local diagnostic check suite covering `config.json` / `state.json` permissions, provider CLI availability, systemd user daemon state, and GNOME Shell extension installation.
- **Preferences Daemon & MCP Controls (`prefs.js`)**: Added `systemd --user` status/restart controls, one-click MCP JSON config copy button (`espial mcp --print-config`), `menu-max-height` spin row, and missing-binary setup guidance.
- **CLI & Packaging Tests**: Added `tests/cli_integration.rs`, expanded `tests/mcp_stdio.rs` and `tests/test_install.sh`, and added `--ego` extension bundle support (omitting `gschemas.compiled`) in `dev/release_archive.py`.

### Security & Hardening
- **Private I/O, Locking & Provider Safety**: Hardened `write_private` (`O_CREAT | O_EXCL` + parent directory `fsync`), `0700` espial-owned directory validation, exclusive `config.lock` coordination, corrupt `state.json` backup recovery (`.corrupt`), bounded `codex` / `secret-tool` timeouts, Antigravity UID/`max_redirects(0)` checks, strict finite-number & ISO-8601 validation, and `history.jsonl` size compaction.
- **MCP Hardening**: Switched `espial mcp` to non-locking `Config::load_readonly()` and non-mutating `--allow-live` polling, enforced monotonic clock rate limiting and cooldowns, gated `structuredContent` on protocol `2025-06-18`, emitted pure JSON on `--print-config`, and expanded sanitization against OSC/bidi/zero-width sequences and JSON-escaped secret fields.
- **Extension & Preferences Safety**: Disabled Pango markup parsing (`use_markup: false`) across Adwaita rows/toasts/dialogs, added revert-loop guards and subprocess cleanup on window close, added GNOME 45–49 menu/header compatibility guards, and added `Adw.AlertDialog` fallback.
- **CI, SLSA & Installers**: Enforced `--locked` builds, added Rust MSRV (`1.89`) and Python CodeQL coverage, SHA-pinned GitHub Actions with `persist-credentials: false`, bound release checkouts to `refs/tags/...` with `--remap-path-prefix`, and fixed degraded-session detection and staged extension installation in `install.sh` / `uninstall.sh`.

## [0.2.0] - 2026-12-02

### Added
- **Built-in Stdio MCP Server (`espial mcp`)**: Zero-dependency JSON-RPC 2.0 Model Context Protocol server directly inside the `espial` binary (`src/mcp.rs`), exposing 4 read-only tools (`get_quota`, `recommend_account`, `get_alerts`, `get_quota_history`) and 2 resources (`espial://quota/current`, `espial://alerts`) with `readOnlyHint: true` annotations and `espial mcp --print-config` client setup snippets.
- **MCP Security Controls**: Cache-only by default (opt-in `--allow-live` with enforced `>= 30s` cooldown and rate-limit backoff preservation), bounded 64 KiB stdin request framing, bounded 2 MiB `history.jsonl` tail reads, strict JSON Schema parameter allowlisting (`additionalProperties: false`), per-session 60 calls/min rate limiting, ANSI/email/bearer/JWT/home-path output sanitization, and best-effort `0600` `mcp-audit.jsonl` logging (`--no-audit` to disable).
- **Agent API Docs & Subprocess Protocol Tests**: Added [`docs/AGENT_API.md`](docs/AGENT_API.md), MCP unit tests in `src/mcp.rs`, and end-to-end piped subprocess tests in `tests/mcp_stdio.rs`.

## [0.1.0] - 2026-12-02

### Added
- **Rust CLI & Daemon (`espial`)**: Multi-account quota monitoring for Codex, Antigravity, Claude, and Z.ai (GLM) with isolated login storage, adaptive busy-account polling intervals, history logging, and `--json` / `--cached` / `--all` / `--only` output modes.
- **Account Visibility & Config Commands**: `espial hide <id|service>`, `espial show <id|service>`, and `espial config` (`set-interval`, `set-pools`) to omit accounts from display, alerts, and background polling without deleting credentials.
- **GNOME Shell Extension (`espial@hamza-gouda`)**: Theme-adaptive dark/light popup menu with dual `5-hour` and `Weekly` meters, even-pace markers, burn-rate forecasts, inline Quick Settings (`⚙`), `Gio.FileMonitor` live updates, and top-bar styles (`5h/Wk`, `Min %`, `Dots`, `Icon`).
- **GTK 4 / Libadwaita Preferences (`prefs.js`)**: Native preferences window for account visibility, renaming, removal, Antigravity pool selection, polling interval, and notification toggles.
- **Packaging & QA**: Portable `systemd/espial.service`, `install.sh` / `uninstall.sh`, unit tests for Rust and extension logic (`tests/test_logic.mjs`), headless GNOME Shell screenshot harness (`dev/shelltest/`), and GitHub Actions CI.
