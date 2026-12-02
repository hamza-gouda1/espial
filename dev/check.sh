#!/bin/bash
# Copyright (C) Hamza Gouda
# SPDX-License-Identifier: GPL-3.0-or-later
set -euo pipefail

here="$(cd "$(dirname "$0")/.." && pwd)"
cd "$here"

echo "==> Rust format"
cargo fmt --all -- --check

echo "==> Rust clippy"
cargo clippy --all-targets -- -D warnings

echo "==> Rust tests"
cargo test --all-targets

echo "==> Extension JS syntax"
for f in gnome-extension/espial@hamza-gouda/*.js tests/*.mjs; do
    node --input-type=module --check < "$f"
done

echo "==> Extension unit tests"
node tests/test_logic.mjs

echo "==> GSettings schema"
glib-compile-schemas --strict --dry-run gnome-extension/espial@hamza-gouda/schemas

if command -v shellcheck >/dev/null 2>&1; then
    echo "==> shellcheck"
    shellcheck -S warning install.sh uninstall.sh dev/check.sh dev/shelltest/run.sh
else
    echo "==> shellcheck not installed (skipped)"
fi

echo "All checks passed."
