# Changelog

All notable changes to **Espial** are documented in this file.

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
