# Changelog

All notable changes to **Espial** are documented in this file.

## [0.1.0] - 2026-12-02

### Added
- **Rust CLI & Daemon (`espial`)**: Multi-account quota monitoring for Codex, Antigravity, Claude, and Z.ai (GLM) with isolated login storage, adaptive busy-account polling intervals, history logging, and `--json` / `--cached` / `--all` / `--only` output modes.
- **Account Visibility & Config Commands**: `espial hide <id|service>`, `espial show <id|service>`, and `espial config` (`set-interval`, `set-pools`) to omit accounts from display, alerts, and background polling without deleting credentials.
- **GNOME Shell Extension (`espial@hamza-gouda`)**: Theme-adaptive dark/light popup menu with dual `5-hour` and `Weekly` meters, even-pace markers, burn-rate forecasts, inline Quick Settings (`⚙`), `Gio.FileMonitor` live updates, and top-bar styles (`5h/Wk`, `Min %`, `Dots`, `Icon`).
- **GTK 4 / Libadwaita Preferences (`prefs.js`)**: Native preferences window for account visibility, renaming, removal, Antigravity pool selection, polling interval, and notification toggles.
- **Packaging & QA**: Portable `systemd/espial.service`, `install.sh` / `uninstall.sh`, unit tests for Rust and extension logic (`tests/test_logic.mjs`), headless GNOME Shell screenshot harness (`dev/shelltest/`), and GitHub Actions CI.
