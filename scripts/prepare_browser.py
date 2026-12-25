#!/usr/bin/env python3
"""Prepare a Linux checkout for the locked, offline production build."""
import argparse
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tempfile

from browser_release import WORKSPACE, LOCKS, digest

TARGET = "x86_64-unknown-linux-gnu"
MOZ_VERSION = "153.3.0-1"
MOZ_HASH = "e0e2537112bcbd803d91ccc6b18a88e2c9fd0f2cbd1bd760275a5d5d896fa68b"
MOZ_URL = (f"https://github.com/servo/mozjs/releases/download/mozjs-sys-v{MOZ_VERSION}/"
           f"libmozjs-{TARGET}.tar.gz")
TOOLS = Path(os.environ.get("GENEZ_TOOLING", WORKSPACE / ".tooling")).resolve()
MOZ = Path(os.environ.get("MOZJS_ARCHIVE", TOOLS / f"servo-native-downloads/libmozjs-{MOZ_VERSION}.tar.gz"))


def prepare_archive(path, offline):
    if path.is_file():
        if digest(path) != MOZ_HASH:
            raise ValueError(f"SpiderMonkey SHA-256 mismatch. Move the invalid archive aside: {path}")
        return
    if offline:
        raise ValueError("Missing SpiderMonkey. Run python3 scripts/prepare_browser.py first.")
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=path.parent) as tmp:
        download = Path(tmp) / "mozjs.tar.gz"
        subprocess.run(["curl", "--proto", "=https", "--retry", "3", "-fsSL",
                        "-o", download, MOZ_URL], check=True)
        prepare_archive(download, True)
        os.replace(download, path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true", help="use only previously downloaded files")
    parser.add_argument("--check-archive", action="store_true", help="only verify the cached SpiderMonkey archive")
    args = parser.parse_args()
    os.chdir(WORKSPACE)
    if args.check_archive:
        prepare_archive(MOZ, True)
        return
    if (platform.system(), platform.machine()) != ("Linux", "x86_64"):
        raise ValueError("Expected Linux x86-64. See docs/guide.md")
    sysroot = Path(os.environ.get("GENEZ_SERVO_SYSROOT", TOOLS / "servo-sysroot"))
    os.environ["PATH"] = os.pathsep.join(map(str, [
        sysroot / "usr/lib/llvm-21/bin", TOOLS / "rust/bin", "/usr/lib/llvm-21/bin", os.environ["PATH"]]))
    required = ["cargo", "rustc", "cc", "c++", "clang", "cmake", "make", "pkg-config", "patch", "strip"]
    if not args.offline:
        required.append("curl")
    missing = [name for name in required if not shutil.which(name)]
    if missing:
        raise ValueError(f"Missing tools: {', '.join(missing)}. See docs/guide.md")
    if not (sysroot / "usr/lib/x86_64-linux-gnu/pkgconfig/fontconfig.pc").is_file():
        subprocess.run(["pkg-config", "--print-errors", "--exists", "fontconfig", "freetype2",
                        "egl", "gl", "osmesa", "gstreamer-app-1.0 >= 1.28"], check=True)
    subprocess.run(["rustc", "--version"], check=True)
    prepare_archive(MOZ, args.offline)
    for lock in LOCKS:
        manifest = Path(lock).with_suffix(".toml")
        env = os.environ.copy()
        env.setdefault("CARGO_HOME", str(TOOLS / "cargo-home"))
        if "engines" in manifest.parts and "GENEZ_SERVO_CARGO_HOME" in env:
            env["CARGO_HOME"] = env["GENEZ_SERVO_CARGO_HOME"]
        subprocess.run(["cargo", "fetch", "--manifest-path", manifest, "--locked",
                        "--target", TARGET, *(["--offline"] if args.offline else [])], env=env, check=True)
    native = WORKSPACE / "engines/genez-servo/media-backend/native-mse"
    subprocess.run(["python3", "-B", native / "verify-source.py"], check=True)
    subprocess.run(["sh", native / "build-local.sh", *(["--offline"] if args.offline else [])], check=True)
    print("Ready. Run sh scripts/build-browser.sh")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        raise SystemExit(f"Preparation failed: {error}") from error
