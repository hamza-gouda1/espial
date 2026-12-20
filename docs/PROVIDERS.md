# Providers

Espial uses a table-driven provider registry (`src/providers/mod.rs`) covering eight built-in providers: seven verified service adapters plus a declarative `custom` HTTP provider for internal gateways and emerging services.

Only official public APIs or existing local CLI/app state are used. Undocumented internal web endpoints, browser-cookie scrapers, and unstable private RPCs are excluded.

## Supported providers

| ID | Title | Panel Tag | Auth Storage | Quota / Balance Source | Model |
|---|---|---|---|---|---|
| `codex` | Codex | `Codex` | Isolated `CODEX_HOME` | Official CLI `codex app-server` (`account/rateLimits/read`) | `5h` / `week` % + reset credits |
| `antigravity` | Antigravity | `AG` | Running desktop app | Local `127.0.0.1` RPC (`RetrieveUserQuotaSummary`, `GetUserStatus`) | Pools (`5h` / `week` %) + banked resets |
| `claude` | Claude | `Claude` | Isolated `CLAUDE_CONFIG_DIR` | `https://api.anthropic.com/api/oauth/usage` (file-locked OAuth renewal) | `5h` / `week` % + extra usage |
| `zai` | Z.ai | `GLM` | GNOME Keyring | `https://api.z.ai/api/monitor/usage/quota/limit` + reset pack list | `5h` / `week` / `tools/mo` % + reset packs |
| `openrouter` | OpenRouter | `OR` | GNOME Keyring | `GET https://openrouter.ai/api/v1/key` (+ best-effort `/api/v1/credits`) | Key budget % + USD balance / spend breakdown |
| `deepseek` | DeepSeek | `DS` | GNOME Keyring | `GET https://api.deepseek.com/user/balance` | Multi-currency balance (`USD`, `CNY`, etc.) |
| `kimi` | Kimi | `Kimi` | GNOME Keyring | `GET https://api.moonshot.ai/v1/users/me/balance` (`.cn` with `--region cn`) | Prepaid balance (`USD` global / `CNY` China) |
| `custom` | Custom | `Custom` | GNOME Keyring (optional) | User-configured HTTPS (or opt-in localhost HTTP) endpoint | Configurable % window and/or balance |

### Provider notes

- **OpenRouter (`openrouter`)**: Any standard API key works with `GET /api/v1/key` to report per-key spend (`usage_daily`, `usage_weekly`, `usage_monthly`), limits (`limit`, `limit_remaining`, `limit_reset`), and disabled/free-tier flags. Account-wide purchased balance (`GET /api/v1/credits`, returning `total_credits - total_usage`) requires an account-level management key; non-200 or error responses from `/credits` (such as `403` for standard keys) are ignored cleanly.
- **DeepSeek (`deepseek`)**: Returns `is_available` and a `balance_infos` array where numeric values arrive as decimal strings (`total_balance`, `granted_balance`, `topped_up_balance`). Multi-currency responses prefer `USD` as the primary displayed balance and list all currencies in `perks`. HTTP `402` reports insufficient balance.
- **Kimi / Moonshot (`kimi`)**: Region-locked Open Platform balance query. Default uses `api.moonshot.ai` (`USD`); pass `--region cn` (or `"region": "cn"` in `config.json`) for `api.moonshot.cn` (`CNY`). Kimi Code's separate `/coding/v1/usages` route is auxiliary and not formally documented as a public OpenAPI billing endpoint, so it is intentionally excluded.
- **Codex & Claude**: Isolated login homes live under `~/.local/share/espial/accounts/<id>/` (`0700`). Note that the Codex and Claude usage endpoints are not public APIs and may change upstream.
- **Antigravity**: Queries the local UID-verified language-server daemon only (`127.0.0.1`, redirects disabled) and remembers each account switched to inside the app.

## Declarative `custom` HTTP provider

Add an entry via `espial add custom <name> --url <https://...>` (add `--no-auth` if no API key is required, or `--allow-http-localhost` for `http://127.0.0.1`, `http://localhost`, or `http://[::1]`), then customize `custom` in `~/.config/espial/config.json`:

```json
{
  "id": "custom-gateway",
  "provider": "custom",
  "label": "Team Gateway",
  "custom": {
    "url": "https://gateway.example.com/v1/quota",
    "method": "GET",
    "auth_header": "Authorization",
    "auth_scheme": "Bearer",
    "allow_http_localhost": false,
    "timeout_secs": 15,
    "extract": {
      "used": "data.usage.current",
      "limit": "data.usage.limit",
      "remaining": "data.usage.remaining",
      "balance": "data.credits.available",
      "currency": "USD",
      "currency_path": "data.credits.currency",
      "reset_at": "data.usage.reset_at",
      "plan": "data.tier",
      "window_name": "month",
      "window_mins": 43200
    }
  }
}
```

Supported `custom` fields:

- `url`: Required. Must use `https://`, or `http://` only for `127.0.0.1`, `localhost`, or `[::1]` when `allow_http_localhost: true`. Embedded credentials (`user:pass@host`) and unsafe schemes are rejected.
- `method`: `"GET"` (default) or `"POST"` (with optional JSON `body`).
- `auth_header` / `auth_scheme`: Defaults to `"Authorization"` and `"Bearer"`. Set `auth_scheme: ""` to send a raw key header (for example `x-api-key`).
- `secret_id`: Optional GNOME Keyring `account` identifier override (defaults to the account's `id`).
- `no_auth`: Set `true` to skip GNOME Keyring lookup (e.g., unauthenticated local gateways).
- `headers`: Optional static non-secret headers (cannot override `Authorization`, `auth_header`, `Host`, or framing headers; control characters rejected).
- `extract`: Dot-path / array-index JSON paths (for example `data.items[0].remaining` or `limits.0.percentage`) supporting `used`, `limit`, `remaining`, `used_pct`, `balance`, `currency` (literal), `currency_path`, `reset_at` (epoch seconds/ms or RFC 3339), `plan`, `window_name`, and `window_mins`.

Security guarantees for `custom`:

- Zero HTTP redirects (`max_redirects(0)`), preventing `Authorization` or custom auth headers from leaking across hosts.
- Bounded global timeout (default `15s`, capped at `30s`) and `1 MiB` response body cap.
- Strict finite-number validation (`NaN` and `Inf` rejected; percentages clamped to `0..=100`).
- Exact API key scrubbing on all error strings.

## Evaluated and excluded providers

The following services were checked against their official documentation and excluded as built-in adapters because they lack a stable public personal quota or balance endpoint:

| Service | Reason excluded | Alternative |
|---|---|---|
| **GitHub Copilot** (`copilot`) | Official REST endpoints (`users/{user}/settings/billing/ai_credit/usage`, `premium_request/usage`, `orgs/{org}/copilot/billing`) return historical billing usage or seat counts and require a fine-grained PAT (`Plan: read`) or org billing scope—not remaining personal quota/entitlement. `api.github.com/copilot_internal/user` is undocumented and internal. | Hook up a local/internal wrapper with `custom` if desired. |
| **Cursor** (`cursor`) | Individual/Pro plans have no public quota API (only undocumented cookie/RPC endpoints and local Electron `state.vscdb` storage). The official Admin API (`POST https://api.cursor.com/teams/spend`, 20 req/min) is Teams/Enterprise-only and requires an Admin key. | Teams/Enterprise admins can query `/teams/spend` via `custom` (`method: "POST"`, Basic auth). |
| **Gemini CLI / Google AI Studio** (`gemini`) | Google AI Studio / Gemini API exposes no REST billing, credit, or remaining-quota endpoint (project-scoped console UI only). `cloudcode-pa.googleapis.com/v1internal:retrieveUserQuota` used by Gemini CLI is internal/undocumented. The `gemini` alias remains mapped to `antigravity` for backward compatibility. | Track Antigravity's Gemini pool locally through the Antigravity app. |
| **Mistral** (`mistral`) | Self-serve plans have no balance/quota API. `GET https://api.mistral.ai/v1/admin/usage` requires an Enterprise Admin key (`x-api-key`) and reports historical cost/usage only. | Use `custom` with an Enterprise Admin key if historical usage is needed. |
| **xAI** (`xai`) | `GET https://management-api.x.ai/v1/billing/teams/{team_id}/prepaid/balance` requires a separate Management API key and `team_id`, and reports integer cents with an inverted accounting sign convention that should be verified live before shipping a built-in adapter. | Use `custom` only after confirming the sign convention for your team. |
| **Fireworks** (`fireworks`) | Control-plane billing endpoints (`GET /v1/accounts/{account_id}/billing/summary`, `/quotas`) require `{account_id}` and report rated usage costs and spend caps (`monthly-spend-usd`), with no remaining prepaid credit balance endpoint. | Use `custom` to track spend caps or summary costs via an internal proxy. |
