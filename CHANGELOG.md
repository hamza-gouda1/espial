# Changelog

All notable changes to **Espial** are documented in this file.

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
