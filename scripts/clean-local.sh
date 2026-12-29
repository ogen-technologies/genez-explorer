#!/bin/sh
# Remove generated files while retaining the runnable browser and offline tools.
# Do not run while a Cargo build is in progress.
set -eu
GENEZ_WORKSPACE=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
python3 - "$GENEZ_WORKSPACE" "$@" <<'PY'
from pathlib import Path
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile

root = Path(sys.argv[1]).resolve()
if sys.argv[2:] not in ([], ["--tests-only"]):
    raise SystemExit("Usage: sh scripts/clean-local.sh [--tests-only]")

def size():
    return int(subprocess.check_output(
        ["du", "-sx", "--block-size=1", str(root)], text=True
    ).split()[0])

def remove(path):
    # Only generated paths inside this workspace may be removed. Never follow
    # a directory symlink into a tool installation outside the project.
    if not path.is_symlink() and not path.resolve().is_relative_to(root):
        raise RuntimeError(f"Path outside workspace: {path}")
    if path.is_symlink() or path.is_file():
        path.unlink()
    elif path.is_dir():
        shutil.rmtree(path)

before = size()
# Regression tests build their own copies of the host and engine. Keep the
# separate qualification reports, fixtures and historical rendering baselines.
tests = root / ".tooling/qualification-tests"
if not tests.is_symlink():
    for name in ("host", "engine", "live-servo", "parallax"):
        cache = tests / name
        if not cache.is_symlink() and (cache / "CACHEDIR.TAG").is_file():
            remove(cache)

if sys.argv[2:]:
    print(f"Compilation des tests nettoyée · {(before - size()) / 1024**3:.2f} Gio libérés.")
    sys.exit(0)

stamp = root / ".tooling/browser-build.json"
recorded = json.loads(stamp.read_text())["programs"] if stamp.is_file() else {}

for relative, binaries in [
    ("target", {"genez", "genez-inspect"}),
    (".tooling/servo-target", {"genez-servo"}),
]:
    target = root / relative
    if target.is_symlink():
        raise RuntimeError(f"Build directory is a symlink: {target}")
    if not target.exists():
        continue
    for child in target.iterdir():
        # Optimized browser/ and release/ builds are installed in debug/ by
        # build-browser.sh before cleanup; retain only those three launch files.
        if child.name != "debug":
            remove(child)
            continue
        if child.is_symlink():
            raise RuntimeError(f"Build directory is a symlink: {child}")
        for artifact in child.iterdir():
            if artifact.name not in binaries:
                remove(artifact)

for relative in [
    ".tooling/mse-build",
    ".tooling/rust-downloads",
    ".tooling/cargo-home/registry/src",
    ".tooling/cargo-home/registry/index/index.crates.io-1949cf8c6b5b557f/raw",
    ".tooling/__pycache__",
    "scripts/__pycache__",
    "engines/genez-servo/__pycache__",
    "engines/genez-servo/tests/__pycache__",
    ".tooling/cargo-metadata.json",
    ".tooling/cargo-metadata-complete.json",
    ".tooling/page-broker-before-native-hop.rs",
]:
    remove(root / relative)

for archive in (root / ".tooling/servo-native-downloads").glob("*.deb"):
    remove(archive)

strip = shutil.which("strip")
if strip:
    for relative in [
        "target/debug/genez",
        "target/debug/genez-inspect",
        ".tooling/servo-target/debug/genez-servo",
    ]:
        binary = root / relative
        if binary.is_symlink() or not binary.resolve().is_relative_to(root):
            raise RuntimeError(f"Executable outside workspace: {binary}")
        if binary.is_file():
            # Standalone cleanup must not invalidate an installed build's hashes.
            if binary.name in recorded:
                with binary.open("rb") as stream:
                    if hashlib.file_digest(stream, "sha256").hexdigest() == recorded[binary.name]:
                        continue
            # Strip a private copy: an installed browser may still be running.
            # Replacing its directory entry leaves the live process intact.
            fd, temporary = tempfile.mkstemp(prefix=f".{binary.name}-strip-", dir=binary.parent)
            os.close(fd)
            staged = Path(temporary)
            try:
                shutil.copy2(binary, staged)
                subprocess.run([strip, "--strip-unneeded", str(staged)], check=True)
                staged.replace(binary)
            finally:
                staged.unlink(missing_ok=True)

after = size()
print(f"{before / 1024**3:.2f} Gio → {after / 1024**3:.2f} Gio ; "
      f"{(before - after) / 1024**3:.2f} Gio libérés.")
print("Sources, exécutables, bibliothèques natives et outils hors ligne conservés.")
print("Les binaires optimisés installés dans debug/ restent disponibles ; "
      "les répertoires de compilation browser/ et release/ sont supprimés.")
PY
