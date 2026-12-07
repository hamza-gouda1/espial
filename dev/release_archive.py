#!/usr/bin/env python3
# Copyright (C) Hamza Gouda
# SPDX-License-Identifier: GPL-3.0-or-later
"""Build reproducible tagged release archives, GNOME Shell extension bundle, and SHA256SUMS."""

from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import json
import re
import shutil
import subprocess
import tarfile
import tempfile
import tomllib
import zipfile
from pathlib import Path

EXT_UUID = "espial@hamza-gouda"
EXT_REL_DIR = Path("gnome-extension") / EXT_UUID
FIXED_ZIP_DATE = (2026, 1, 1, 0, 0, 0)
BINARY_ARCHIVE_DOCS = ("LICENSE", "README.md", "CHANGELOG.md", "systemd/espial.service")


def verify_version_sync(repo: Path, tag: str | None = None) -> str:
    """Verify Cargo.toml matches Cargo.lock, metadata.json, CHANGELOG.md, and optional tag."""
    cargo_path = repo / "Cargo.toml"
    lock_path = repo / "Cargo.lock"
    meta_path = repo / EXT_REL_DIR / "metadata.json"
    changelog_path = repo / "CHANGELOG.md"
    cargo_data = tomllib.loads(cargo_path.read_text(encoding="utf-8"))
    version = cargo_data["package"]["version"]

    lock_data = tomllib.loads(lock_path.read_text(encoding="utf-8"))
    lock_versions = [
        pkg.get("version")
        for pkg in lock_data.get("package", [])
        if pkg.get("name") == cargo_data["package"]["name"]
    ]
    if lock_versions != [version]:
        raise ValueError(
            f"Cargo.lock version {lock_versions!r} does not match Cargo.toml version {version!r}"
        )

    meta_data = json.loads(meta_path.read_text(encoding="utf-8"))
    meta_version = meta_data.get("version-name")
    if meta_version != version:
        raise ValueError(
            f"metadata.json version-name {meta_version!r} does not match Cargo.toml version {version!r}"
        )

    changelog_text = changelog_path.read_text(encoding="utf-8")
    pattern = rf"^## \[{re.escape(version)}\]"
    if not re.search(pattern, changelog_text, flags=re.MULTILINE):
        raise ValueError(f"CHANGELOG.md does not contain a heading for [{version}]")

    if tag is not None:
        if not re.fullmatch(r"v\d+\.\d+\.\d+", tag):
            raise ValueError(f"Tag {tag!r} must match vMAJOR.MINOR.PATCH")
        expected = f"v{version}"
        if tag != expected:
            raise ValueError(f"Tag {tag!r} does not match Cargo.toml version {expected!r}")

    return version


def _git_show_bytes(repo: Path, ref: str, rel_path: str) -> bytes:
    res = subprocess.run(
        ["git", "show", f"{ref}:{rel_path}"],
        cwd=repo,
        check=True,
        capture_output=True,
    )
    return res.stdout


def build_source_archive(repo: Path, ref: str, version: str, output: Path) -> Path:
    """Create a deterministic gzipped source archive from git ref."""
    output.mkdir(parents=True, exist_ok=True)
    archive = output / f"espial-{version}.tar.gz"
    with tempfile.TemporaryFile() as raw_tar:
        subprocess.run(
            ["git", "archive", "--format=tar", f"--prefix=espial-{version}/", ref],
            cwd=repo,
            check=True,
            stdout=raw_tar,
        )
        raw_tar.seek(0)
        with archive.open("wb") as dst:
            with gzip.GzipFile(
                filename="",
                fileobj=dst,
                mode="wb",
                mtime=0,
                compresslevel=9,
            ) as gz:
                shutil.copyfileobj(raw_tar, gz)
    return archive


def build_extension_zip(
    repo: Path,
    ref: str,
    version: str,
    output: Path,
    *,
    ego: bool = False,
) -> Path:
    """Create a deterministic GNOME Shell extension zip (with compiled schemas unless ego=True)."""
    output.mkdir(parents=True, exist_ok=True)
    suffix = "ego.zip" if ego else "shell-extension.zip"
    archive = output / f"{EXT_UUID}-{version}.{suffix}"
    with tempfile.TemporaryDirectory() as tmpdir:
        tmp = Path(tmpdir)
        tar_bytes = subprocess.run(
            ["git", "archive", "--format=tar", ref, str(EXT_REL_DIR)],
            cwd=repo,
            check=True,
            capture_output=True,
        ).stdout
        with tarfile.open(fileobj=io.BytesIO(tar_bytes), mode="r:") as tf:
            tf.extractall(tmp, filter="data")

        ext_root = tmp / EXT_REL_DIR
        compile_cmd = ["glib-compile-schemas", "--strict"]
        if ego:
            compile_cmd.append("--dry-run")
        compile_cmd.append(str(ext_root / "schemas"))
        subprocess.run(compile_cmd, check=True)

        files = sorted(
            p
            for p in ext_root.rglob("*")
            if p.is_file() and not (ego and p.name == "gschemas.compiled")
        )
        with zipfile.ZipFile(
            archive,
            mode="w",
            compression=zipfile.ZIP_DEFLATED,
            compresslevel=9,
        ) as zf:
            for file_path in files:
                rel = file_path.relative_to(ext_root).as_posix()
                info = zipfile.ZipInfo(filename=rel, date_time=FIXED_ZIP_DATE)
                info.compress_type = zipfile.ZIP_DEFLATED
                info.create_system = 3
                mode = 0o755 if (file_path.stat().st_mode & 0o111) else 0o644
                info.external_attr = (0o100000 | mode) << 16
                zf.writestr(info, file_path.read_bytes())

    return archive


def _add_tar_bytes(
    tf: tarfile.TarFile,
    arcname: str,
    data: bytes,
    mode: int,
) -> None:
    info = tarfile.TarInfo(name=arcname)
    info.size = len(data)
    info.mode = mode
    info.mtime = 0
    info.uid = 0
    info.gid = 0
    info.uname = ""
    info.gname = ""
    info.type = tarfile.REGTYPE
    tf.addfile(info, io.BytesIO(data))


def build_binary_archive(
    repo: Path,
    ref: str,
    version: str,
    binary: Path,
    arch: str,
    output: Path,
) -> Path:
    """Create a deterministic gzipped tarball containing the release binary and companion files."""
    if not binary.is_file():
        raise FileNotFoundError(f"Release binary not found at {binary}")
    output.mkdir(parents=True, exist_ok=True)
    prefix = f"espial-{version}-{arch}"
    archive = output / f"{prefix}.tar.gz"

    entries: list[tuple[str, bytes, int]] = [
        (f"{prefix}/espial", binary.read_bytes(), 0o755),
    ]
    for rel_path in BINARY_ARCHIVE_DOCS:
        entries.append((f"{prefix}/{rel_path}", _git_show_bytes(repo, ref, rel_path), 0o644))
    entries.sort(key=lambda item: item[0])

    raw_buf = io.BytesIO()
    with tarfile.open(fileobj=raw_buf, mode="w", format=tarfile.USTAR_FORMAT) as tf:
        for arcname, data, mode in entries:
            _add_tar_bytes(tf, arcname, data, mode)

    raw_buf.seek(0)
    with archive.open("wb") as dst:
        with gzip.GzipFile(
            filename="",
            fileobj=dst,
            mode="wb",
            mtime=0,
            compresslevel=9,
        ) as gz:
            shutil.copyfileobj(raw_buf, gz)

    return archive


def write_checksums(output: Path, artifacts: list[Path]) -> Path:
    """Write SHA256SUMS for the provided artifact files sorted by filename."""
    lines: list[str] = []
    for artifact in sorted(artifacts, key=lambda p: p.name):
        with artifact.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        lines.append(f"{digest}  {artifact.name}\n")
    sums_path = output / "SHA256SUMS"
    sums_path.write_text("".join(lines), encoding="utf-8")
    return sums_path


def _clean_output(output: Path) -> None:
    if not output.exists():
        return
    for pattern in ("*.tar.gz", "*.zip"):
        for stale in output.glob(pattern):
            stale.unlink()
    sums = output / "SHA256SUMS"
    if sums.exists():
        sums.unlink()


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", help="Existing release tag (vMAJOR.MINOR.PATCH)")
    parser.add_argument("--binary", type=Path, help="Path to built espial release binary")
    parser.add_argument("--arch", default="x86_64-linux-gnu", help="Target arch label for binary archive")
    parser.add_argument("--out", type=Path, default=Path("dist"), help="Output directory")
    parser.add_argument(
        "--ego",
        action="store_true",
        help="Also build an extensions.gnome.org zip without schemas/gschemas.compiled",
    )
    parser.add_argument(
        "--check-sync",
        action="store_true",
        help="Verify Cargo.toml, Cargo.lock, metadata.json, and CHANGELOG.md versions match (and --tag if given), then exit",
    )
    args = parser.parse_args(argv)

    repo = Path(__file__).resolve().parent.parent
    if args.check_sync:
        version = verify_version_sync(repo, args.tag)
        print(f"Version sync OK: {version}")
        return

    if not args.tag:
        parser.error("--tag is required unless --check-sync is passed")

    version = verify_version_sync(repo, args.tag)
    ref = f"refs/tags/{args.tag}"
    subprocess.run(
        ["git", "rev-parse", "--verify", f"{ref}^{{commit}}"],
        cwd=repo,
        check=True,
        stdout=subprocess.DEVNULL,
    )

    output = args.out if args.out.is_absolute() else (repo / args.out)
    output.mkdir(parents=True, exist_ok=True)
    _clean_output(output)

    artifacts = [
        build_source_archive(repo, ref, version, output),
        build_extension_zip(repo, ref, version, output),
    ]
    if args.ego:
        artifacts.append(build_extension_zip(repo, ref, version, output, ego=True))
    if args.binary is not None:
        bin_path = args.binary if args.binary.is_absolute() else (repo / args.binary)
        artifacts.append(build_binary_archive(repo, ref, version, bin_path, args.arch, output))

    sums_path = write_checksums(output, artifacts)
    for artifact in sorted(artifacts, key=lambda p: p.name):
        with artifact.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        print(f"{digest}  {artifact}")
    print(f"Wrote {sums_path}")


if __name__ == "__main__":
    main()
