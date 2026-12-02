#!/bin/bash
# Copyright (C) Hamza Gouda
# SPDX-License-Identifier: GPL-3.0-or-later
set -euo pipefail

here="$(cd "$(dirname "$0")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

repo="$tmp/repo"
mkdir -p "$repo/target/release"
cp "$here/install.sh" "$here/uninstall.sh" "$repo/"
cp -r "$here/gnome-extension" "$here/systemd" "$repo/"
cat > "$repo/target/release/espial" <<'EOF'
#!/bin/sh
echo "espial stub"
EOF
chmod +x "$repo/install.sh" "$repo/uninstall.sh" "$repo/target/release/espial"

fakebin="$tmp/fakebin"
mkdir -p "$fakebin"
calls_log="$tmp/calls.log"
: > "$calls_log"

cat > "$fakebin/systemctl" <<EOF
#!/bin/sh
echo "systemctl \$*" >> "$calls_log"
exit 0
EOF
cat > "$fakebin/gnome-extensions" <<EOF
#!/bin/sh
echo "gnome-extensions \$*" >> "$calls_log"
exit 0
EOF
chmod +x "$fakebin/systemctl" "$fakebin/gnome-extensions"

export HOME="$tmp/home"
export XDG_CONFIG_HOME="$HOME/.config"
export XDG_DATA_HOME="$HOME/.local/share"
export PATH="$fakebin:$PATH"
mkdir -p "$HOME"

# 1. Fresh install (--no-build)
"$repo/install.sh" --no-build >/dev/null
test -x "$HOME/.local/bin/espial"
test -f "$XDG_DATA_HOME/gnome-shell/extensions/espial@hamza-gouda/schemas/gschemas.compiled"
test -f "$XDG_CONFIG_HOME/systemd/user/espial.service"
grep -q '^NoNewPrivileges=yes$' "$XDG_CONFIG_HOME/systemd/user/espial.service"

# 2. Idempotent reinstall
"$repo/install.sh" --no-build >/dev/null
test -x "$HOME/.local/bin/espial"

# 3. Uninstall preserves user data
mkdir -p "$XDG_CONFIG_HOME/espial" "$XDG_DATA_HOME/espial"
echo '{}' > "$XDG_CONFIG_HOME/espial/config.json"
echo '{}' > "$XDG_DATA_HOME/espial/state.json"

"$repo/uninstall.sh" >/dev/null
test ! -e "$HOME/.local/bin/espial"
test ! -e "$XDG_DATA_HOME/gnome-shell/extensions/espial@hamza-gouda"
test ! -e "$XDG_CONFIG_HOME/systemd/user/espial.service"
test -f "$XDG_CONFIG_HOME/espial/config.json"
test -f "$XDG_DATA_HOME/espial/state.json"

# 4. Reinstall and uninstall --purge deletes user data
"$repo/install.sh" --no-build >/dev/null
"$repo/uninstall.sh" --purge >/dev/null
test ! -e "$HOME/.local/bin/espial"
test ! -e "$XDG_DATA_HOME/gnome-shell/extensions/espial@hamza-gouda"
test ! -e "$XDG_CONFIG_HOME/systemd/user/espial.service"
test ! -e "$XDG_CONFIG_HOME/espial"
test ! -e "$XDG_DATA_HOME/espial"

echo "Install/uninstall smoke test passed."
