# Espial

[![check](https://github.com/hamza-gouda1/espial/actions/workflows/check.yml/badge.svg)](https://github.com/hamza-gouda1/espial/actions/workflows/check.yml)
![GNOME 45–49](https://img.shields.io/badge/GNOME-45--49-8E2A44)
![Rust](https://img.shields.io/badge/CLI%20%26%20Daemon-Rust-C9AE86)
![License](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)

> *Espial* — from Chaucer, Shakespeare (*Hamlet*: *"lawful espials"*), and Francis Bacon: quiet, attentive watchkeeping without interfering.

Live quota monitor for every AI subscription account at once — **Codex**, **Antigravity**, **Claude**, and **Z.ai (GLM)** — without signing out of any app. Pairs a single-binary **Rust CLI & systemd daemon** (`espial`) with a theme-adaptive **GNOME Shell top-bar extension** and native **GTK 4 / Libadwaita preferences**.

```
ACCOUNT                     PLAN    5H LEFT         WEEK LEFT       5H RESET  STATUS
● Codex A                   plus    ██████░░  83%   █████░░░  61%   2h 14m    updated 1m ago
Codex B                     plus    ░░░░░░░░   4%!  ███░░░░░  40%   37m       updated 1m ago
● Antigravity Work          pro     ████░░░░  51%   ███░░░░░  41%   4h 20m    updated 1m ago
Antigravity Personal        pro     ████████ 100%   ██████░░  72%   —         not the account open in Antigravity, last seen 3h 00m ago
Claude Main                 pro     ████████ 100%   ░░░░░░░░   0%!  —         ⛔ limit reached
● = the account that app is signed in to right now
1 account hidden (run 'espial --all' to show, or 'espial show <id>')
```

| Dark Theme | Expanded Details | Quick Settings | Light Theme |
|---|---|---|---|
| ![Espial dark menu](screenshots/espial-dark.png) | ![Espial dark expanded](screenshots/espial-dark-expanded.png) | ![Espial quick settings](screenshots/espial-dark-settings.png) | ![Espial light menu](screenshots/espial-light.png) |

## How it works

Quota lives on each provider's server and is tied to a login, so every added account gets **its own separate login** owned by `espial`. Your desktop apps and CLIs keep their own logins untouched, so nothing can sign the other out.

| Provider | Sign-in | Quota source |
|---|---|---|
| **Codex** | Official `codex login` with isolated `CODEX_HOME` | Official CLI `codex app-server`, `account/rateLimits/read` (the CLI renews its own login) |
| **Claude** | Official `claude auth login` with isolated `CLAUDE_CONFIG_DIR` | `api.anthropic.com/api/oauth/usage`; `espial` renews OAuth tokens under a file lock |
| **Z.ai (GLM)** | Coding Plan API key saved in GNOME Keyring | `api.z.ai/api/monitor/usage/quota/limit` |
| **Antigravity** | None — uses the account open in the Antigravity app | Local language-server RPC (`RetrieveUserQuotaSummary`, `GetUserStatus`) |

> The Codex and Claude endpoints are not public APIs and may change upstream.

### Antigravity & multi-account tracking

Google refuses quota requests from third-party clients, so `espial` only queries the running Antigravity app locally. Because the app displays one account at a time, `espial` remembers every account you switch to:

- The open account shows **live** numbers (`Active`).
- Previous accounts keep their **last-seen** numbers and automatically show windows as refilled once their `resetTime` passes (including `5h` windows paused by an exhausted weekly limit once the weekly reset passes).
- `espial remove <id>` forgets an account permanently so it will not be re-added when seen again.

Antigravity exposes two pools (**Gemini** and **Claude/GPT**). Only **Gemini** is shown by default; toggle both in Preferences (`espial config set-pools both`) or set `"antigravity_pools": ["Gemini", "Claude/GPT"]` in `~/.config/espial/config.json`.

### Free resets and credits

| Provider | What's shown | Source |
|---|---|---|
| **Codex** | Free limit resets (count, expiry) and credit balance | `rateLimitResetCredits` / `credits` in `account/rateLimits/read` |
| **Antigravity** | Banked quota resets (count, expiry, claimable status, pool) | `bankedResets` in `RetrieveUserQuotaSummary` |
| **Z.ai** | Free 5-hour / weekly reset packs (count, soonest expiry) | `api.z.ai/api/biz/customer-package-reset/list` |
| **Claude** | Extra usage when enabled (spent / monthly limit) | `extra_usage` in `/api/oauth/usage` |

## GNOME Shell Extension (GNOME 45–49)

- **Top bar:** Shows each visible service's roomiest account (`5h/week%`, `min%`, compact `dots`, or `icon`-only), usable free resets (`↺N`), and sign-in alerts (`⚠N`). Rate-limited `0%` accounts display `0%` cleanly rather than a false error icon; transient network glitches fall back to muted cached numbers.
- **Popup menu:** Fixed header (`Espial`, last updated time, manual check `⟳`, inline Quick Settings `⚙`), recommended switch & expiring reset banners, grouped provider cards with dual `5-hour` and `Weekly` meters, even-pace markers, and expandable burn-rate forecasts (`"At this pace, empty today 16:40"`).
- **Visibility & Preferences:** Hide or show individual accounts or whole services (e.g., `espial hide glm`) from the inline Settings panel, the native GTK 4 / Libadwaita Preferences window, or the CLI. Hidden accounts are omitted from the top bar, menu, alerts, and background polling without deleting credentials.
- **Instant updates:** Reads cached state via `espial --json --cached --all` and watches `~/.config/espial` and `~/.local/share/espial` with `Gio.FileMonitor`.

## Installation

Requirements: Rust toolchain (`cargo`), `glib-compile-schemas` (`libglib2.0-bin`), and `secret-tool` (`libsecret-tools`, if using Z.ai keys).

```bash
git clone https://github.com/hamza-gouda1/espial.git
cd espial
./install.sh
```

`./install.sh` builds the release binary into `~/.local/bin/espial`, compiles and installs the GNOME Shell extension to `~/.local/share/gnome-shell/extensions/espial@hamza-gouda`, and installs/enables the `espial.service` systemd user daemon. On Wayland, log out and back in once so GNOME Shell loads the extension.

To remove later (pass `--purge` to also delete `~/.config/espial` and `~/.local/share/espial`):

```bash
./uninstall.sh
```

## CLI Reference

```text
espial                         show every visible account (live check if stale)
espial -l, --live              check visible accounts right now (--only <id> for one)
espial -a, --all               include hidden accounts
espial --cached                read cached state without polling
espial --json                  machine-readable JSON for top bars or scripts

espial add                     guided setup (service + name)
espial add codex  <name> [--label "Shown name"] [--device]
espial add claude <name> [--label "Shown name"]
espial add zai    <name> [--label "Shown name"]
espial login <id>              sign in again after an expired session
espial list                    list accounts, state, and login storage
espial rename <id> "Label"     rename an account
espial hide <id|service>       hide an account or service (e.g. glm)
espial show <id|service>       show a hidden account or service
espial remove <id>             remove an account
espial config [--json | set-interval <secs> | set-pools <all|gemini|both>]

espial daemon [--interval 300] run background polling loop
espial service [--install]     print or install systemd user unit
```

## Files & Privacy

- `~/.config/espial/config.json` — account list, visibility flags, and settings (mode `0600`)
- `~/.local/share/espial/accounts/<id>/` — isolated Codex/Claude login directories (mode `0700`)
- `~/.local/share/espial/state.json` & `history.jsonl` — latest snapshots and usage change history (mode `0600`, numbers only — no emails or tokens)
- Z.ai API keys — stored in GNOME Keyring (`service=espial`, `account=<id>`)

## Development & Testing

```bash
./dev/check.sh
```

Runs `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --all-targets` (24 unit tests), ES module syntax checks, extension logic unit tests (`node tests/test_logic.mjs`), `glib-compile-schemas --strict --dry-run`, and `shellcheck`.

## License

[GPL-3.0-or-later](LICENSE)
