# Security Policy

## Supported versions

| Version | Supported |
|---|---|
| `0.2.x` / `main` | Yes |
| `< 0.2.0` | No |

## Threat model & credential isolation

Espial reads subscription quota from local CLI tools, local Antigravity RPC (`127.0.0.1` only), and provider quota endpoints. Account credentials are kept inside isolated directories with `0700`/`0600` permissions or in GNOME Keyring (`service=espial`). `history.jsonl` and stdout JSON (`espial --json`) never record OAuth tokens or API keys.

For the MCP server's read-only guarantees, rate limiting, and ANSI/secret/PII sanitization details, see [docs/AGENT_API.md](docs/AGENT_API.md#security--threat-model).

## Verifying release artifacts

Official release archives include `SHA256SUMS` and SLSA build provenance attestations:

```bash
sha256sum -c SHA256SUMS
gh attestation verify espial-0.2.0-x86_64-linux-gnu.tar.gz --repo hamza-gouda1/espial
```

## Reporting a vulnerability

To report a security issue privately, use GitHub's [Report a vulnerability](https://github.com/hamza-gouda1/espial/security/advisories/new) form on the Security tab, or email Hamza Gouda <hraafat357@gmail.com>. Please do not open a public issue for exploitable vulnerabilities.
