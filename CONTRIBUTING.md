# Contributing

Contributions are welcome. Before opening a pull request, run the full local check suite:

```bash
./dev/check.sh
```

## Guidelines

- Keep Rust code formatted with `cargo fmt` and warning-free under `cargo clippy --all-targets -- -D warnings`.
- Add unit tests for any parser, state projection, or extension logic changes (`src/` or `tests/test_logic.mjs`).
- For GNOME Shell extension UI changes, test in a headless shell using `dev/shelltest/run.sh /tmp/espial-shot dev/shelltest/sample "Codex A"` and verify there are no `JS ERROR` or `JS WARNING` lines.
- All contributions are licensed under `GPL-3.0-or-later`.
