## What changed

## Verification
- [ ] `./dev/check.sh` passes locally (Rust fmt, clippy, unit tests, JS syntax & logic tests, GSettings schema, install smoke test, release archive tests, shellcheck)
- [ ] Added or updated unit tests for parser, polling, state projection, or extension logic changes
- [ ] No credentials, tokens, or personal emails included in fixtures, screenshots, or logs
- [ ] For GNOME Shell UI changes: verified in headless shell (`dev/shelltest/run.sh /tmp/espial-shot dev/shelltest/sample "Codex A"`) with zero `JS ERROR` / `JS WARNING` lines and attached updated screenshots
