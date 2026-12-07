#!/bin/bash
# Copyright (C) Hamza Gouda
# SPDX-License-Identifier: GPL-3.0-or-later
set -euo pipefail

here="$(cd "$(dirname "$0")/.." && pwd)"
cd "$here"

echo "==> Rust format"
cargo fmt --all -- --check

echo "==> Rust clippy"
cargo clippy --locked --all-targets -- -D warnings

echo "==> Rust tests"
cargo test --locked --all-targets

echo "==> Extension JS syntax"
for f in gnome-extension/espial@hamza-gouda/*.js tests/*.mjs; do
    node --input-type=module --check < "$f"
done

echo "==> Extension unit tests"
node tests/test_logic.mjs

echo "==> GSettings schema"
glib-compile-schemas --strict --dry-run gnome-extension/espial@hamza-gouda/schemas

echo "==> Install/uninstall smoke test"
bash tests/test_install.sh

echo "==> Release archive & version sync tests"
python3 -m py_compile dev/release_archive.py tests/test_release_archive.py
python3 -m unittest tests/test_release_archive.py -v

if command -v shellcheck >/dev/null 2>&1; then
    echo "==> shellcheck"
    shellcheck -S warning install.sh uninstall.sh dev/check.sh dev/shelltest/run.sh tests/test_install.sh
elif [ "${CI:-}" = "true" ]; then
    echo "==> shellcheck is required in CI but not installed" >&2
    exit 1
else
    echo "==> shellcheck not installed (skipped)"
fi

echo "All checks passed."
