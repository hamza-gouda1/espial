# Release checks

Record for `v0.2.0` (`2026-12-02`), verified on Ubuntu 24.04 (`x86_64`) with GNOME Shell 46.0 (Wayland). Run `./dev/check.sh` for current results on `main`.

## Verified

- **Full local & CI gate (`./dev/check.sh`):**
  - `cargo fmt --all -- --check` passes.
  - `cargo clippy --all-targets -- -D warnings` passes with zero warnings.
  - `cargo test --all-targets` passes all **35 unit tests** (provider parsers, config visibility/aliases, expired-window projection, adaptive polling/backoff, util helpers, `systemd/espial.service` unit sync, and MCP handshake/rate-limiter/bounded-framing/sanitization/history checks) plus **2 subprocess integration tests** (`tests/mcp_stdio.rs`: end-to-end piped stdio JSON-RPC session, zero PII/token leakage, `0600` audit log permissions, and `--print-config` output).
  - ES module syntax check passes on `extension.js`, `logic.js`, `prefs.js`, and `tests/test_logic.mjs`.
  - `node tests/test_logic.mjs` passes all extension logic assertions (formatting, severity thresholds, pool & best-account selection, even-pace and forecast math).
  - `glib-compile-schemas --strict --dry-run` validates the GSettings schema.
  - `tests/test_install.sh` passes end-to-end in an isolated `$HOME` with stubbed `systemctl` and `gnome-extensions`: fresh `--no-build` install, idempotent reinstall, `uninstall.sh` preserving `config.json`/`state.json`, and `uninstall.sh --purge` removing all user data.
  - `tests/test_release_archive.py` passes version-sync checks (`Cargo.toml` vs `CHANGELOG.md` vs tag) and verifies byte-for-byte reproducible `.tar.gz` and `.shell-extension.zip` archives plus `sha256sum -c SHA256SUMS`.
  - `shellcheck -S warning` passes across `install.sh`, `uninstall.sh`, `dev/check.sh`, `dev/shelltest/run.sh`, and `tests/test_install.sh`.
- **Release build:** `cargo build --release --locked` produces a ~2.1 MB stripped `x86_64` `espial` binary (`espial 0.2.0`).
- **Security & provenance:** GitHub Actions runs CodeQL (`rust` and `javascript-typescript`), and the release workflow generates SLSA build provenance attestations (`actions/attest-build-provenance@v2`) alongside `SHA256SUMS`.
- **Headless GNOME Shell UI QA:** [`screenshots/`](../screenshots/) (`espial-dark.png`, `espial-dark-expanded.png`, `espial-dark-settings.png`, `espial-light.png`) were rendered in headless GNOME Shell 46.0 via `dev/shelltest/run.sh` with sample fixture data and zero `JS ERROR` or `JS WARNING` lines (GNOME Shell UI is unchanged since `v0.1.0`).

## Not covered

- **MCP live-client interoperability:** `espial mcp` is verified against the JSON-RPC 2.0 / MCP specification via unit tests and piped subprocess integration tests (`tests/mcp_stdio.rs`), not inside live third-party desktop clients (Claude Code, Cursor, Codex, or Antigravity).
- **GNOME Shell 45, 47, 48, and 49:** Declared in `metadata.json` based on GNOME Shell 45+ ESM extension APIs, but only GNOME Shell 46.0 has been runtime-tested directly.
- **Live upstream provider endpoints:** Automated tests verify provider payload parsers against captured fixtures and do not contact live Codex, Anthropic, Z.ai, or Antigravity services in CI. Because Codex and Claude quota endpoints are not public APIs, upstream changes can break live fetching until updated.
- **Non-`x86_64` binary builds:** The prebuilt release tarball targets `x86_64-linux-gnu` built on Ubuntu 24.04; other architectures (such as `aarch64`) or older `glibc` distributions should build from the verified source archive (`./install.sh`).
