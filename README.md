<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/espial-hero-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/brand/espial-hero-light.svg">
    <img src="docs/brand/espial-hero-dark.svg" alt="Espial" width="560">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/hamza-gouda1/espial/actions/workflows/check.yml"><img src="https://github.com/hamza-gouda1/espial/actions/workflows/check.yml/badge.svg" alt="check"></a>
  <a href="https://github.com/hamza-gouda1/espial/actions/workflows/codeql.yml"><img src="https://github.com/hamza-gouda1/espial/actions/workflows/codeql.yml/badge.svg" alt="CodeQL"></a>
  <a href="https://github.com/hamza-gouda1/espial/releases/latest"><img src="https://img.shields.io/github/v/release/hamza-gouda1/espial?color=8E2A44&label=release" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/GNOME-45--49-8E2A44" alt="GNOME 45–49">
  <img src="https://img.shields.io/badge/Rust-1.89%2B-C9AE86" alt="MSRV Rust 1.89+">
  <a href="https://mcpservers.org/servers/hamza-gouda1/espial"><img src="https://mcpservers.org/badge.svg" alt="Listed on mcpservers.org" height="20"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue" alt="License: GPL-3.0-or-later"></a>
</p>

> *Espial* — from Chaucer, Shakespeare (*Hamlet*: *"lawful espials"*), and Francis Bacon: quiet, attentive watchkeeping without interfering.

Live quota monitor for every AI subscription and API credit account at once — **Codex**, **Antigravity**, **Claude**, **Z.ai (GLM)**, **OpenRouter**, **DeepSeek**, **Kimi (Moonshot)**, and **custom** HTTP endpoints — without signing out of any app. Pairs a single-binary **Rust CLI & systemd daemon** (`espial`) with a theme-adaptive **GNOME Shell top-bar extension** and native **GTK 4 / Libadwaita preferences**.

```text
ACCOUNT                     PLAN    5H LEFT         WEEK LEFT       5H RESET  STATUS
● Codex A                   plus    ██████░░  83%   █████░░░  61%   2h 14m    updated 1m ago
Codex B                     plus    ░░░░░░░░   4%!  ███░░░░░  40%   37m       updated 1m ago
● Antigravity Work          pro     ████░░░░  51%   ███░░░░░  41%   4h 20m    updated 1m ago
Antigravity Personal        pro     ████████ 100%   ██████░░  72%   —         not the account open in Antigravity, last seen 3h 00m ago
Claude Main                 pro     ████████ 100%   ░░░░░░░░   0%!  —         ⛔ limit reached
● = the account that app is signed in to right now
1 account hidden (run 'espial --all' to show, or 'espial show <id>')
```

| Dark Theme | Expanded Details | Usage Analytics (Dark) |
|---|---|---|
| ![Espial dark menu](screenshots/espial-dark.png) | ![Espial dark expanded](screenshots/espial-dark-expanded.png) | ![Espial usage analytics dark](screenshots/espial-usage-dark.png) |
| Light Theme | Quick Settings | Usage Analytics (Light) |
| ![Espial light menu](screenshots/espial-light.png) | ![Espial quick settings](screenshots/espial-dark-settings.png) | ![Espial usage analytics light](screenshots/espial-usage-light.png) |

## How it works

Quota lives on each provider's server and is tied to a login, so every added account gets **its own separate login** owned by `espial`. Your desktop apps and CLIs keep their own logins untouched, so nothing can sign the other out.

| Provider | Sign-in | Quota / balance source |
|---|---|---|
| **Codex** | Official `codex login` with isolated `CODEX_HOME` | Official CLI `codex app-server`, `account/rateLimits/read` (the CLI renews its own login) |
| **Claude** | Official `claude auth login` with isolated `CLAUDE_CONFIG_DIR` | `api.anthropic.com/api/oauth/usage`; `espial` renews OAuth tokens under a file lock |
| **Z.ai (GLM)** | Coding Plan API key saved in GNOME Keyring | `api.z.ai/api/monitor/usage/quota/limit` |
| **Antigravity** | None — uses the account open in the Antigravity app | Local language-server RPC (`RetrieveUserQuotaSummary`, `GetUserStatus`) |
| **OpenRouter** | API key (or management key) in GNOME Keyring | `openrouter.ai/api/v1/key` (+ best-effort `/api/v1/credits`) |
| **DeepSeek** | API key in GNOME Keyring | `api.deepseek.com/user/balance` (multi-currency balance) |
| **Kimi (Moonshot)** | API key in GNOME Keyring | `api.moonshot.ai/v1/users/me/balance` (`.cn` with `--region cn`) |
| **Custom** | Optional API key in GNOME Keyring | Declarative HTTPS (or opt-in localhost HTTP) endpoint with dot/index JSON extractors |

> See [docs/PROVIDERS.md](docs/PROVIDERS.md) for verified endpoint schemas, `custom` configuration examples, and evaluated providers excluded for lacking stable public quota APIs. The Codex and Claude endpoints are not public APIs and may change upstream.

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

## Architecture & Engineering

```text
espial.service (systemd) ──▶ state.lock + std::thread::scope pollers ──▶ state.json (0600)
                                                                              │
                                                                 Gio.FileMonitor (event-driven)
                                                                              ▼
                                                        GNOME Shell top bar + GTK 4 Preferences
```

- **Minimal Rust footprint:** ~2.51 MiB stripped release binary with `#![forbid(unsafe_code)]` and only 3 direct crates (`serde`, `serde_json`, `ureq` with `rustls` + `ring`, 53 packages in `Cargo.lock`) — no async runtime and no OpenSSL system linkage.
- **Lock-safe concurrent polling:** `poll::poll()` coordinates `espial.service` and manual CLI runs under `state.lock` (paired with `config.lock` for config mutations), fans out provider checks via `std::thread::scope`, and accelerates polling (`60s`–`120s`) only for accounts with recent quota movement (`BUSY_FOR_SECS = 900`).
- **Event-driven Shell UI:** `extension.js` reads cached snapshots via `espial --json --cached --all` and reacts to `Gio.FileMonitor` changes rather than polling; pure display/forecast logic lives in [`logic.js`](gnome-extension/espial@hamza-gouda/logic.js) for direct Node unit testing.
- **Agent-native MCP server (`espial mcp`):** Zero-dependency read-only stdio JSON-RPC 2.0 server with strict input schemas, bounded framing, rate limiting, and secret/PII redaction ([docs/AGENT_API.md](docs/AGENT_API.md)).
- **Defense in depth:** Isolated `0700` account directories, `0600` atomic `fsync` + `rename` writes, GNOME Keyring API-key storage, and `NoNewPrivileges=yes` on the systemd user unit.

Full module map and concurrency notes: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Agent Access (MCP)

Espial includes a built-in stdio MCP server (`espial mcp`) so Claude Code, Codex, Cursor, Antigravity, and other MCP clients can inspect quota headroom without shell access:

```bash
espial mcp --print-config
```

- **5 read-only tools (`readOnlyHint: true`):** `get_quota`, `recommend_account`, `get_alerts`, `get_quota_history` (deltas and burn-rate projections from `history.jsonl`), and `get_usage_report` (cached local token usage and API-equivalent cost breakdowns).
- **2 resources:** `espial://quota/current` and `espial://alerts`.
- **Hardened by default:** Cache-only unless explicitly launched with `--allow-live` (`>= 30s` cooldown + backoff respected), 64 KiB request cap, 60 calls/min rate limit, strict `additionalProperties: false` schema checks, automatic ANSI/email/bearer/JWT/home-path redaction, and `0600` `mcp-audit.jsonl` logging.

Full tool schemas and threat model: [docs/AGENT_API.md](docs/AGENT_API.md).

## GNOME Shell Extension (GNOME 45–49)

- **Top bar:** Shows each visible service's roomiest account (`5h/week%`, `min%`, compact `dots`, or `icon`-only), usable free resets (`↺N`), and sign-in alerts (`⚠N`). Rate-limited `0%` accounts display `0%` cleanly rather than a false error icon; transient network glitches fall back to muted cached numbers.
- **Popup menu:** Fixed header (`Espial`, last updated time, manual check `⟳`, inline Quick Settings `⚙`), recommended switch & expiring reset banners (clearly distinguishing `est. refilled` vs `cached` offline accounts plus active depleting pace urgency), a clickable token usage card opening the interactive **`Usage` analytics view** (`Today`/`7d`/`30d`, provider chips, 2×2 KPIs, composition stacked bar, cache savings, daily bar/histogram charts, provider/model splits, `Copy summary`, and `Refresh`), grouped provider cards with dual `5-hour` and `Weekly` meters, even-pace markers, and expandable burn-rate forecasts (`"At this pace, empty today 16:40"`).
- **Visibility, Budgets & Preferences:** Hide or show individual accounts or whole services (e.g., `espial hide glm`), configure optional daily token or API-equivalent cost budgets (`config.json` / `espial config`), and optionally show today's compact token count in the top bar (off by default). Hidden accounts are omitted from the top bar, menu, alerts, and background polling without deleting credentials.
- **Instant updates:** Reads cached state via `espial --json --cached --all` and watches `~/.config/espial` and `~/.local/share/espial` with `Gio.FileMonitor`.

## Installation

Requirements: `glib-compile-schemas` (`libglib2.0-bin`), `secret-tool` (`libsecret-tools`, if using keyring-stored API keys), plus Rust `>= 1.89` (`cargo`) and a C compiler (`gcc`, needed to compile `ring`) when building from source.

### Option 1: Verified release archives

Download the latest release assets (`espial-0.5.0-x86_64-linux-gnu.tar.gz` or `espial-0.5.0.tar.gz`, optional `espial@hamza-gouda-0.5.0.shell-extension.zip`, and `SHA256SUMS`) from [Releases](https://github.com/hamza-gouda1/espial/releases/latest) and verify integrity before installing:

```bash
sha256sum -c SHA256SUMS
# Optional SLSA build provenance check via GitHub CLI:
gh attestation verify espial-0.5.0-x86_64-linux-gnu.tar.gz --repo hamza-gouda1/espial
```

Then either unpack the source tarball and run `./install.sh`, or install the prebuilt binary + extension bundle:

```bash
tar -xzf espial-0.5.0-x86_64-linux-gnu.tar.gz
install -Dm755 espial-0.5.0-x86_64-linux-gnu/espial ~/.local/bin/espial
gnome-extensions install --force espial@hamza-gouda-0.5.0.shell-extension.zip
gnome-extensions enable espial@hamza-gouda
~/.local/bin/espial service --install
systemctl --user daemon-reload && systemctl --user enable --now espial.service && systemctl --user restart espial.service
```

### Option 2: Build from source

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
espial add codex      <name> [--label "Shown name"] [--device]
espial add claude     <name> [--label "Shown name"]
espial add zai        <name> [--label "Shown name"]
espial add openrouter <name> [--label "Shown name"]
espial add deepseek   <name> [--label "Shown name"]
espial add kimi       <name> [--label "Shown name"] [--region global|cn]
espial add custom     <name> --url <https://...> [--allow-http-localhost] [--no-auth]
espial login <id> [--device]   sign an account in again after an expired session
espial recommend [--provider <id>] [--json]
                               rank usable accounts by remaining quota or balance
espial list                    list accounts, state, and login storage
espial rename <id> "Label"     rename an account
espial hide <id|service>       hide an account or service (e.g. glm)
espial show <id|service>       show a hidden account or service
espial remove <id>             remove an account
espial report [--today|--week|--month|--since YYYY-MM-DD]
              [--overview | --by day|model|provider] [--format table|json|csv|md]
              [--provider claude|codex|antigravity] [--cached]
                               local token usage & API-equivalent cost overview
espial config [--json | set-interval <secs> | set-pools <all|gemini|both> |
               set-token-budget <N|off> | set-cost-budget <USD|off>]
espial doctor [--json]         verify config, permissions, providers, daemon, and extension

espial daemon [--interval 300] run background polling loop
espial service [--install]     print or install systemd user unit
espial mcp [--allow-live] [--live-cooldown 60] [--no-audit] [--print-config]
                               run read-only stdio MCP server (or print config)
```

## Files & Privacy

- `~/.config/espial/config.json` — account list, visibility flags, settings, and Antigravity `account_key` metadata (mode `0600`; no API keys or OAuth tokens)
- `~/.local/share/espial/accounts/<id>/` — isolated Codex/Claude login directories (mode `0700`)
- `~/.local/share/espial/state.json` — latest cached quota snapshots (mode `0600`; omitted emails/tokens in `espial --json` and `espial mcp` responses)
- `~/.local/share/espial/history.jsonl` & `mcp-audit.jsonl` — usage change history and optional MCP audit log (mode `0600`; numeric usage/event records with no raw tokens or emails)
- API keys (Z.ai, OpenRouter, DeepSeek, Kimi, and custom) — stored in GNOME Keyring (`service=espial`, `account=<id>`)

## Development & Testing

```bash
./dev/check.sh
```

Runs `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked --all-targets` (107 unit tests + 5 CLI integration tests + 5 stdio MCP integration tests), ES module syntax checks, extension logic unit tests (`node tests/test_logic.mjs`), `glib-compile-schemas --strict --dry-run`, isolated install/uninstall smoke tests (`tests/test_install.sh`), Python syntax & reproducible release packaging tests (`tests/test_release_archive.py`), and `shellcheck`.

See [docs/RELEASE_CHECKS.md](docs/RELEASE_CHECKS.md), [CHANGELOG.md](CHANGELOG.md), [CONTRIBUTING.md](CONTRIBUTING.md), [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md), and [SECURITY.md](SECURITY.md).

## License

[GPL-3.0-or-later](LICENSE)
