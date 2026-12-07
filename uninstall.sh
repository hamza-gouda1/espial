#!/bin/bash
# Copyright (C) Hamza Gouda
# SPDX-License-Identifier: GPL-3.0-or-later
set -euo pipefail

purge=0
for arg in "$@"; do
    case "$arg" in
        --purge) purge=1 ;;
        -h|--help)
            cat <<'EOF'
Usage: ./uninstall.sh [--purge]

Stops the systemd daemon and removes the espial binary, service unit, and GNOME
Shell extension. User configuration and account logins are preserved unless
--purge is passed.
EOF
            exit 0
            ;;
        *)
            echo "Unknown option: $arg" >&2
            exit 1
            ;;
    esac
done

bin_path="${HOME}/.local/bin/espial"
ext_id="espial@hamza-gouda"
ext_dest="${XDG_DATA_HOME:-${HOME}/.local/share}/gnome-shell/extensions/${ext_id}"
service_path="${XDG_CONFIG_HOME:-${HOME}/.config}/systemd/user/espial.service"
cfg_dir="${XDG_CONFIG_HOME:-${HOME}/.config}/espial"
data_dir="${XDG_DATA_HOME:-${HOME}/.local/share}/espial"

if command -v gnome-extensions >/dev/null 2>&1; then
    gnome-extensions disable "$ext_id" >/dev/null 2>&1 || true
fi

if command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
    systemctl --user disable --now espial.service >/dev/null 2>&1 || true
fi

rm -f "$service_path" "$bin_path"
rm -rf "$ext_dest"

if command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
    systemctl --user daemon-reload || true
fi

if [ "$purge" -eq 1 ]; then
    rm -rf "$cfg_dir" "$data_dir"
    if command -v secret-tool >/dev/null 2>&1; then
        secret-tool clear service espial >/dev/null 2>&1 || true
    fi
    echo "Removed Espial and purged ${cfg_dir} and ${data_dir}."
else
    echo "Removed Espial binary, service, and GNOME extension."
    echo "Preserved user data in ${cfg_dir} and ${data_dir} (pass --purge to delete)."
fi
