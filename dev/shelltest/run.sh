#!/bin/bash
# Copyright (C) Hamza Gouda
# SPDX-License-Identifier: GPL-3.0-or-later
# Screenshot the Espial extension in a hidden GNOME Shell (no window, own settings database),
# so the real desktop is never touched. Usage: dev/shelltest/run.sh OUT_DIR [FAKE_BIN_DIR] [EXPAND_REGEX]
#   FAKE_BIN_DIR: a folder with a fake `espial` that prints sample JSON (else the real data is used)
set -u
here="$(cd "$(dirname "$0")" && pwd)"
out="$(mkdir -p "${1:?output folder}" && cd "$1" && pwd)"
fake="${2:-}"
expand="${3:-}"
data="$out/data"
db_name="espialtest_$$"
trap 'rm -f "$HOME/.config/dconf/${db_name}"' EXIT
rm -rf "${data:?}"
mkdir -p "$data/gnome-shell/extensions"
cp -r "$here/../../gnome-extension/espial@hamza-gouda" "$here/espial-test@local" "$data/gnome-shell/extensions/"
glib-compile-schemas --strict "$data/gnome-shell/extensions/espial@hamza-gouda/schemas"
# Optional: your shell theme (ESPIAL_TEST_THEME=Bordeaux), through the user-theme extension.
theme="${ESPIAL_TEST_THEME:-}"
scheme="${ESPIAL_TEST_SCHEME:-prefer-dark}"
ut="user-theme@gnome-shell-extensions.gcampax.github.com"
if [ -n "$theme" ] && [ -d "$HOME/.local/share/gnome-shell/extensions/$ut" ]; then
    cp -r "$HOME/.local/share/gnome-shell/extensions/$ut" "$data/gnome-shell/extensions/"
    if [ -d "$HOME/.local/share/glib-2.0/schemas" ]; then
        mkdir -p "$data/glib-2.0/schemas"
        cp -r "$HOME/.local/share/glib-2.0/schemas/." "$data/glib-2.0/schemas/"
    fi
    if [ -d "$HOME/.local/share/themes" ]; then
        ln -s "$HOME/.local/share/themes" "$data/themes" 2>/dev/null || true
    fi
    exts="['espial@hamza-gouda', 'espial-test@local', '$ut']"
else
    exts="['espial@hamza-gouda', 'espial-test@local']"
fi
if [ -z "$fake" ]; then
    ln -s "$HOME/.local/share/espial" "$data/espial" 2>/dev/null || true
else
    mkdir -p "$data/espial"
fi
echo "user-db:${db_name}" > "$out/profile"
rm -f "$out"/*.png
path="$PATH"
[ -n "$fake" ] && path="$(cd "$fake" && pwd):$PATH"
inner='
timeout -k 3 10 gsettings set org.gnome.shell enabled-extensions "$ESPIAL_TEST_EXTS"
[ -n "$ESPIAL_TEST_THEME" ] && timeout -k 3 10 gsettings set org.gnome.shell.extensions.user-theme name "$ESPIAL_TEST_THEME"
timeout -k 3 10 gsettings set org.gnome.desktop.interface color-scheme "$ESPIAL_TEST_SCHEME"
timeout -k 3 10 gsettings set org.gnome.shell disable-user-extensions false
timeout -k 3 10 gsettings set org.gnome.shell welcome-dialog-last-shown-version "999"
timeout -k 5 35 gnome-shell --headless --virtual-monitor 1400x900 --wayland --no-x11 > "$ESPIAL_TEST_OUT/shell.log" 2>&1
'
timeout -k 5 90 dbus-run-session -- env PATH="$path" DCONF_PROFILE="$out/profile" XDG_DATA_HOME="$data" \
    ESPIAL_TEST_OUT="$out" ESPIAL_TEST_EXPAND="$expand" ESPIAL_TEST_SETTINGS="${ESPIAL_TEST_SETTINGS:-}" ESPIAL_TEST_USAGE="${ESPIAL_TEST_USAGE:-}" ESPIAL_TEST_EXTS="$exts" ESPIAL_TEST_THEME="$theme" ESPIAL_TEST_SCHEME="$scheme" bash -c "$inner" > "$out/outer.log" 2>&1
grep -E "ESPIAL-TEST|JS ERROR|JS WARNING|St-WARNING|loading user theme" "$out/shell.log" | cut -c1-600
if grep -qE "JS ERROR|JS WARNING|ESPIAL-TEST ERROR" "$out/shell.log"; then
    exit 1
fi
if grep -E "St-WARNING|Failed to parse" "$out/shell.log" | grep -qiE "espial|stylesheet\.css|css"; then
    echo "ESPIAL-TEST ERROR: St CSS warning detected in shell.log" >&2
    exit 1
fi
if [ -n "$theme" ] && ! grep -q "loading user theme:" "$out/shell.log"; then
    echo "ESPIAL-TEST ERROR: requested theme '$theme' was not loaded" >&2
    exit 1
fi
if ! grep -q "ESPIAL-TEST menu-open: true" "$out/shell.log" || ! grep -q "ESPIAL-TEST done" "$out/shell.log"; then
    echo "ESPIAL-TEST ERROR: missing expected test markers in shell.log" >&2
    exit 1
fi
ls "$out"/*.png 2>/dev/null
