#!/bin/bash
# Copyright (C) Hamza Gouda
# SPDX-License-Identifier: GPL-3.0-or-later
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
build=1
for arg in "$@"; do
    case "$arg" in
        --no-build) build=0 ;;
        -h|--help)
            cat <<'EOF'
Usage: ./install.sh [--no-build]

Builds espial, installs the binary (~/.local/bin/espial), compiles and installs
the GNOME Shell extension (~/.local/share/gnome-shell/extensions/espial@hamza-gouda),
and installs/enables the systemd user daemon.
EOF
            exit 0
            ;;
        *)
            echo "Unknown option: $arg" >&2
            exit 1
            ;;
    esac
done

bin_dir="${HOME}/.local/bin"
ext_id="espial@hamza-gouda"
ext_dest="${XDG_DATA_HOME:-${HOME}/.local/share}/gnome-shell/extensions/${ext_id}"
ext_parent="$(dirname "$ext_dest")"
systemd_dir="${XDG_CONFIG_HOME:-${HOME}/.config}/systemd/user"
target_dir="${CARGO_TARGET_DIR:-${here}/target}"
bin_src="${target_dir}/release/espial"

if [ "$build" -eq 1 ]; then
    cargo build --release --locked --manifest-path "${here}/Cargo.toml"
fi

if [ ! -x "$bin_src" ]; then
    echo "Release binary not found at ${bin_src}" >&2
    exit 1
fi

install -d -m 755 "$bin_dir"
install -m 755 "$bin_src" "${bin_dir}/espial"

install -d -m 755 "$ext_parent"
ext_stage="$(mktemp -d "${ext_parent}/.${ext_id}.tmp.XXXXXX")"
trap 'rm -rf "$ext_stage"' EXIT
cp -r "${here}/gnome-extension/${ext_id}/." "$ext_stage/"
glib-compile-schemas --strict "${ext_stage}/schemas"
rm -rf "$ext_dest"
mv "$ext_stage" "$ext_dest"

install -d -m 755 "$systemd_dir"
install -m 644 "${here}/systemd/espial.service" "${systemd_dir}/espial.service"

if command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
    systemctl --user daemon-reload
    systemctl --user enable --now espial.service
    systemctl --user restart espial.service
fi

if command -v gnome-extensions >/dev/null 2>&1; then
    gnome-extensions enable "$ext_id" >/dev/null 2>&1 || true
fi

cat <<EOF
Installed Espial:
  Binary:    ${bin_dir}/espial
  Extension: ${ext_dest}
  Service:   ${systemd_dir}/espial.service

On Wayland, log out and back in if GNOME Shell has not yet loaded the updated extension.
EOF

case ":${PATH:-}:" in
    *":${bin_dir}:"*) ;;
    *) echo "Note: ${bin_dir} is not on PATH; add it to your shell profile to run \`espial\` directly." ;;
esac
