#!/usr/bin/env python3
# Copyright (C) Hamza Gouda
# SPDX-License-Identifier: GPL-3.0-or-later
"""Unit tests for dev/release_archive.py version sync and reproducible archive generation."""

from __future__ import annotations

import json
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO_ROOT / "dev"))

import release_archive  # noqa: E402


class ReleaseArchiveTest(unittest.TestCase):
    def test_repo_version_sync(self) -> None:
        version = release_archive.verify_version_sync(REPO_ROOT)
        self.assertRegex(version, r"^\d+\.\d+\.\d+$")

    def test_rejects_mismatched_tag(self) -> None:
        with self.assertRaises(ValueError):
            release_archive.verify_version_sync(REPO_ROOT, "v9.9.9")

    def test_rejects_mismatched_metadata_or_lock(self) -> None:
        with tempfile.TemporaryDirectory() as tmpdir:
            fake_repo = Path(tmpdir)
            for rel in ("Cargo.toml", "Cargo.lock", "CHANGELOG.md"):
                shutil.copy2(REPO_ROOT / rel, fake_repo / rel)
            ext_dir = fake_repo / "gnome-extension" / "espial@hamza-gouda"
            ext_dir.parent.mkdir(parents=True)
            shutil.copytree(REPO_ROOT / "gnome-extension" / "espial@hamza-gouda", ext_dir)

            meta_path = ext_dir / "metadata.json"
            meta = json.loads(meta_path.read_text(encoding="utf-8"))
            orig_meta = meta_path.read_text(encoding="utf-8")
            meta["version-name"] = "0.0.1"
            meta_path.write_text(json.dumps(meta), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "metadata.json"):
                release_archive.verify_version_sync(fake_repo)
            meta_path.write_text(orig_meta, encoding="utf-8")

            lock_path = fake_repo / "Cargo.lock"
            lock_text = lock_path.read_text(encoding="utf-8")
            lock_path.write_text(
                lock_text.replace('name = "espial"\nversion = "', 'name = "espial"\nversion = "99.'),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(ValueError, "Cargo.lock"):
                release_archive.verify_version_sync(fake_repo)

    def test_deterministic_archives_from_temp_tag(self) -> None:
        version = release_archive.verify_version_sync(REPO_ROOT)
        tag = f"v{version}"

        with tempfile.TemporaryDirectory() as tmpdir:
            tmp = Path(tmpdir)
            fake_repo = tmp / "repo"
            fake_repo.mkdir()

            for rel in ("Cargo.toml", "Cargo.lock", "CHANGELOG.md", "LICENSE", "README.md"):
                shutil.copy2(REPO_ROOT / rel, fake_repo / rel)
            (fake_repo / "systemd").mkdir()
            shutil.copy2(REPO_ROOT / "systemd" / "espial.service", fake_repo / "systemd" / "espial.service")
            (fake_repo / "gnome-extension").mkdir()
            shutil.copytree(
                REPO_ROOT / "gnome-extension" / "espial@hamza-gouda",
                fake_repo / "gnome-extension" / "espial@hamza-gouda",
            )

            env = {
                "GIT_AUTHOR_NAME": "Espial Test",
                "GIT_AUTHOR_EMAIL": "test@example.com",
                "GIT_COMMITTER_NAME": "Espial Test",
                "GIT_COMMITTER_EMAIL": "test@example.com",
                "PATH": "/usr/bin:/bin:/usr/local/bin",
            }
            subprocess.run(["git", "init", "-q"], cwd=fake_repo, check=True, env=env)
            subprocess.run(["git", "add", "."], cwd=fake_repo, check=True, env=env)
            subprocess.run(["git", "commit", "-q", "-m", "test snapshot"], cwd=fake_repo, check=True, env=env)
            subprocess.run(["git", "tag", "-a", tag, "-m", f"Espial {tag}"], cwd=fake_repo, check=True, env=env)

            dummy_bin = tmp / "espial"
            dummy_bin.write_bytes(b"#!/bin/sh\necho espial\n")
            dummy_bin.chmod(0o755)

            out1 = tmp / "out1"
            out2 = tmp / "out2"
            ref = f"refs/tags/{tag}"

            for out in (out1, out2):
                artifacts = [
                    release_archive.build_source_archive(fake_repo, ref, version, out),
                    release_archive.build_extension_zip(fake_repo, ref, version, out),
                    release_archive.build_extension_zip(fake_repo, ref, version, out, ego=True),
                    release_archive.build_binary_archive(
                        fake_repo,
                        ref,
                        version,
                        dummy_bin,
                        "x86_64-linux-gnu",
                        out,
                    ),
                ]
                release_archive.write_checksums(out, artifacts)

            src_name = f"espial-{version}.tar.gz"
            ext_name = f"espial@hamza-gouda-{version}.shell-extension.zip"
            ego_name = f"espial@hamza-gouda-{version}.ego.zip"
            bin_name = f"espial-{version}-x86_64-linux-gnu.tar.gz"

            for fname in (src_name, ext_name, ego_name, bin_name, "SHA256SUMS"):
                self.assertEqual((out1 / fname).read_bytes(), (out2 / fname).read_bytes(), fname)

            with zipfile.ZipFile(out1 / ext_name) as zf:
                names = set(zf.namelist())
                for required in (
                    "metadata.json",
                    "extension.js",
                    "logic.js",
                    "prefs.js",
                    "stylesheet.css",
                    "schemas/gschemas.compiled",
                ):
                    self.assertIn(required, names)
                for zi in zf.infolist():
                    self.assertEqual(zi.create_system, 3)
                    self.assertEqual((zi.external_attr >> 16) & 0o777, 0o644)

            with zipfile.ZipFile(out1 / ego_name) as zf:
                ego_names = set(zf.namelist())
                self.assertIn("metadata.json", ego_names)
                self.assertNotIn("schemas/gschemas.compiled", ego_names)

            with tarfile.open(out1 / bin_name, "r:gz") as tf:
                members = {m.name: m for m in tf.getmembers()}
                bin_member = members[f"espial-{version}-x86_64-linux-gnu/espial"]
                self.assertEqual(bin_member.mode & 0o777, 0o755)
                self.assertIn(
                    f"espial-{version}-x86_64-linux-gnu/systemd/espial.service",
                    members,
                )

            subprocess.run(["sha256sum", "-c", "SHA256SUMS"], cwd=out1, check=True, stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    unittest.main()
