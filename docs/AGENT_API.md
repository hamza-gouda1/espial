# Agent API (MCP)

Espial exposes a built-in, read-only-by-default **Model Context Protocol (MCP)** server over `stdin`/`stdout` (`espial mcp`) so coding agents and AI assistants can inspect subscription headroom, alerts, burn rates, and account switch recommendations without shell access or credential exposure.

## Client setup

Print a ready-to-paste MCP client configuration snippet (works with Claude Code, Codex, Cursor, Antigravity, and other stdio MCP clients):

```bash
espial mcp --print-config
```

Example configuration (`mcpServers.espial`):

```json
{
  "mcpServers": {
    "espial": {
      "command": "/home/<user>/.local/bin/espial",
      "args": ["mcp"]
    }
  }
}
```

By default `espial mcp` is **strictly cache-only** (it reads `config.json`, `state.json`, and `history.jsonl` updated by `espial.service` or `espial -l`). To allow agents to request cooldown-guarded live refreshes:

```bash
espial mcp --allow-live --live-cooldown 60
```

CLI flags:

| Flag | Default | Description |
|---|---|---|
| `--allow-live` | `false` | Permit `get_quota` with `live: true` (enforces cooldown and `state.lock`) |
| `--live-cooldown <secs>` | `60` | Minimum seconds between live polls (hard floor: `30`) |
| `--no-audit` | `false` | Disable best-effort `0600` audit logging to `mcp-audit.jsonl` |
| `--print-config` | `false` | Print JSON client config snippet and exit |

## Tools

All four tools declare `readOnlyHint: true`, `destructiveHint: false`, and strict `additionalProperties: false` JSON Schemas.

| Tool | Purpose | Parameters (all optional) |
|---|---|---|
| `get_quota` | Current quota snapshots with refill projection, `resets_in_secs`, `age_secs`, and perks | `provider` (`codex`\|`antigravity`\|`claude`\|`zai`), `account_id` (`[A-Za-z0-9._-]{1,64}`), `include_hidden` (`bool`), `live` (`bool`) |
| `recommend_account` | Rank usable visible accounts by remaining headroom and flag `switch_suggested` | `provider`, `min_headroom_pct` (`0.0..=100.0`, default `15`), `include_offline` (`bool`, default `true`) |
| `get_alerts` | Actionable alerts: `auth_expired`, `exhausted`, `low_quota`, `expiring_reset`, `fetch_error`, `stale_cache` | `low_threshold_pct` (`1.0..=50.0`, default `15`), `expiring_within_hours` (`1..=168`, default `24`), `include_hidden` (`bool`) |
| `get_quota_history` | Recent quota deltas, burn rate (`burn_pct_per_hour`), and `estimated_hours_until_empty` | `account_id`, `provider`, `hours` (`1..=168`, default `24`), `limit` (`1..=200`, default `50`) |

## Resources

| URI | MIME Type | Contents |
|---|---|---|
| `espial://quota/current` | `application/json` | Sanitized cached `get_quota` snapshot across visible accounts |
| `espial://alerts` | `application/json` | Current `get_alerts` summary |

## Example JSON-RPC 2.0 session

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"recommend_account","arguments":{"provider":"codex"}}}
{"jsonrpc":"2.0","id":3,"method":"resources/read","params":{"uri":"espial://alerts"}}
```

## Security & threat model

Espial treats MCP clients and tool arguments as untrusted input while protecting local provider credentials and preventing abuse:

1. **Read-only by construction:** No MCP tool or resource can add, remove, hide, rename, login, or modify `config.json`, `state.json`, or keyring items.
2. **Zero credential access in default mode:** In cache-only mode (`espial mcp`), Espial never touches `secret-tool`, `CODEX_HOME`, `CLAUDE_CONFIG_DIR`, or external network sockets.
3. **Live-polling guardrails:** Opt-in `--allow-live` enforces a `>= 30s` server-side cooldown (`source: "cache_cooldown"` if called early) and calls `poll::poll` with `force = false`, respecting `state.lock` and the 15-minute provider rate-limit backoff.
4. **Bounded I/O & rate limiting:** Requests over `65,536` bytes are drained without unbounded buffering and rejected (`-32600`); `history.jsonl` reads are capped at the newest `2 MiB` (`truncated: true`); `tools/call` + `resources/read` are capped at `60` calls per rolling 60-second window (`-32000`).
5. **Strict schema allowlisting:** Unknown fields (`-32602`), invalid `account_id` characters (path traversal/injection prevention), unknown providers, and out-of-range numbers are rejected before any work happens.
6. **Output sanitization:** `email`, `account_key`, and `home` are omitted from MCP responses. All labels, details, and error strings are stripped of ANSI escape sequences and control characters, scrubbed of emails (`[redacted-email]`), bearer tokens / `sk-` keys / JWTs (`[redacted]`), and home/account paths (`~/...` or `[path]`), and bounded in length.
7. **Lifecycle & audit trail:** Requests before `initialize` (other than `ping`) are rejected (`-32002`). Tool/resource invocations append PII-free JSON lines (`ts`, `method`, `target`, `outcome`) to `~/.local/share/espial/mcp-audit.jsonl` (`0600`), unless `--no-audit` is passed.
