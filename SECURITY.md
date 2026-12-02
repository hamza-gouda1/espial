# Security

Espial reads subscription quota from local CLI tools, local Antigravity RPC, and provider quota endpoints. Account credentials are kept inside isolated directories with `0700`/`0600` permissions or in GNOME Keyring (`service=espial`), and no tokens or emails are written to `history.jsonl` or stdout JSON.

To report a security issue privately, use GitHub's "Report a vulnerability" button on the Security tab, or email Hamza Gouda <hraafat357@gmail.com>. Please do not open a public issue for exploitable vulnerabilities.
