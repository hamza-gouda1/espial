# Contributing

Contributions are welcome. Start with [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for a map of the Rust CLI/daemon, MCP server, and GNOME Shell extension, and follow [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).

## Prerequisites

- Rust `>= 1.89` (`rustfmt`, `clippy`) and a C toolchain (`gcc`) for building `ring`
- `glib-compile-schemas` (`libglib2.0-bin`)
- Node.js (extension ES module checks & unit tests)
- Python `>= 3.12` (reproducible release packager & tests)
- `shellcheck` (required in CI; recommended locally)

Before opening a pull request, run the full local check suite:

```bash
./dev/check.sh
```

This runs Rust formatting/clippy/unit & integration tests (`tests/cli_integration.rs`, `tests/mcp_stdio.rs`), extension JS checks (`tests/test_logic.mjs`), schema validation, isolated install/uninstall tests (`tests/test_install.sh`), release archive tests (`tests/test_release_archive.py`), and `shellcheck`.

## Guidelines

- Keep Rust code formatted with `cargo fmt` and warning-free under `cargo clippy --locked --all-targets -- -D warnings`.
- Include standard SPDX license headers (`Copyright (C) Hamza Gouda` / `SPDX-License-Identifier: GPL-3.0-or-later`) on new source, script, workflow, and template files.
- Add unit or integration tests for any parser, state projection, CLI/MCP, or extension logic changes (`src/`, `tests/`).
- For GNOME Shell extension UI changes, test in a headless shell using `dev/shelltest/run.sh /tmp/espial-shot dev/shelltest/sample "Codex A"` and verify there are no `JS ERROR` or `JS WARNING` lines.
- All contributions are licensed under `GPL-3.0-or-later`.
