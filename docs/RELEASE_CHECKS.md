# Release checks

Record for `v0.5.0` (`2026-12-30`), verified on Ubuntu 24.04 (`x86_64`) with GNOME Shell 46.0 (Wayland). Run `./dev/check.sh` for current results on `main`.

## Verified

- **Full local & CI gate (`./dev/check.sh`):**
  - `cargo fmt --all -- --check` passes.
  - `cargo clippy --locked --all-targets -- -D warnings` passes with zero warnings.
  - `cargo test --locked --all-targets` passes all **107 unit tests** (provider parsers, local HTTP mock adapters, token usage aggregation/dedup/privacy/symlink safety, pricing & cache savings, config/budget locking, expired-window projection, offline/refilled switch wording, adaptive polling/backoff/compaction, util helpers, `systemd/espial.service` unit sync, `doctor` diagnostics, and MCP handshake/rate-limiter/bounded-framing/sanitization/history/`get_usage_report` checks) plus **10 subprocess integration tests** (**5** in `tests/cli_integration.rs` and **5** in `tests/mcp_stdio.rs`).
  - ES module syntax check passes on `extension.js`, `logic.js`, `prefs.js`, and `tests/test_logic.mjs`.
  - `node tests/test_logic.mjs` passes all extension logic assertions (formatting, severity thresholds, pool & best-account selection, even-pace and forecast math, offline/refilled copy, usage Markdown/budget parsing, and the WCAG 1.4.11 light bar-fill contrast guard).
  - `glib-compile-schemas --strict --dry-run` validates the GSettings schema.
  - `tests/test_install.sh` passes end-to-end in an isolated `$HOME` with stubbed `systemctl`, `gnome-extensions`, and `secret-tool`: degraded-session fallback (`systemctl --user show-environment`), custom `CARGO_TARGET_DIR`, fresh `--no-build` install, idempotent reinstall, `uninstall.sh` preserving user data & keyring, and `uninstall.sh --purge` removing all user data and keyring items.
  - `tests/test_release_archive.py` passes **4 unit tests** covering `Cargo.toml`/`Cargo.lock`/`metadata.json`/`CHANGELOG.md`/tag version-sync checks, normalized Unix permissions, `--ego` extension zips without `gschemas.compiled`, and byte-for-byte reproducible `.tar.gz` / `.zip` archives plus `sha256sum -c SHA256SUMS`.
  - `shellcheck -S warning` passes across `install.sh`, `uninstall.sh`, `dev/check.sh`, `dev/shelltest/run.sh`, and `tests/test_install.sh` (enforced in CI).
- **Release build & MSRV:** `RUSTFLAGS="--remap-path-prefix=..." cargo build --release --locked` produces a ~2.51 MiB (~2.6 MB) stripped `x86_64` `espial` binary (`2,631,488` bytes); GitHub Actions additionally verifies Rust MSRV `1.89.0` (`msrv` job).
- **Security & provenance:** GitHub Actions runs SHA-pinned CodeQL (`rust`, `javascript-typescript`, and `python`), and the release workflow verifies `refs/tags/${tag}`, builds with `--remap-path-prefix` + `--ego`, generates SLSA build provenance attestations (`actions/attest-build-provenance@v4`) alongside `SHA256SUMS`, and uploads assets via the GitHub CLI (`gh release`).
- **Headless GNOME Shell UI QA:** Verified cleanly under headless GNOME Shell 46.0 (`dev/shelltest/run.sh`) with zero `JS ERROR` or `JS WARNING` lines (`screenshots/` renders dark/light/expanded/settings states).

## Not covered

- **MCP live-client interoperability:** `espial mcp` is verified against the JSON-RPC 2.0 / MCP specification via unit tests and piped subprocess integration tests (`tests/mcp_stdio.rs`), not inside live third-party desktop clients (Claude Code, Cursor, Codex, or Antigravity).
- **GNOME Shell 45, 47, 48, and 49:** Declared in `metadata.json` based on GNOME Shell 45+ ESM extension APIs, but only GNOME Shell 46.0 has been runtime-tested directly.
- **Live upstream provider endpoints:** Automated tests verify provider payload parsers against captured fixtures and do not contact live Codex, Anthropic, Z.ai, or Antigravity services in CI. Because Codex and Claude quota endpoints are not public APIs, upstream changes can break live fetching until updated.
- **Non-`x86_64` binary builds:** The prebuilt release tarball targets `x86_64-linux-gnu` built on Ubuntu 24.04; other architectures (such as `aarch64`) or older `glibc` distributions should build from the verified source archive (`./install.sh`).
