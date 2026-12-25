#!/usr/bin/env python3
"""Check paths and file contents without printing secrets. No network access."""
import argparse
import hashlib
import os
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[1]
# This public upstream key and the five compatibility fixtures are immutable test data.
FIXTURES = {
    "engines/genez-servo/vendor/servo-net/tests/privatekey_for_testing.key":
        "b36bef9d7a6ae162a2de296098f62b070fa8064592d6349101431b4573f021f5",
    "apps/genez-desktop/tests/fixtures/appearance-v3.xgen":
        "c5aa2b48e8d771319d66f5c75b36f92a405d0e42f26d7cf0c83822f5ba1575a7",
    "crates/genez-infrastructure/tests/fixtures/xgen-v7-js.xgen":
        "175fcab7c79b832fadd08a9a8276e88a820a3b1c78a1792d0a5ce6583808c6fb",
    "crates/genez-infrastructure/tests/fixtures/xgen-v3/profiles.xgen":
        "9be9d5efba8466e68f7f618eeac7fdbb08b96ed1b6fe2abc473903db649b0e3e",
    "crates/genez-infrastructure/tests/fixtures/xgen-v3/session-0.xgen":
        "ff00e136fa5ffcafac60e26d0ab1b93cc953e3485f51777a9f1ee513a773878d",
    "crates/genez-infrastructure/tests/fixtures/xgen-v3/session-1.xgen":
        "52c14166092c0569a1108af14fd156f4bd1d9032b232fad9f2e8a50244b97ef2",
}
PRIVATE_DIRS = {".tooling", ".git", ".ssh", ".secrets", ".aws", ".codex", ".agents", "target", "dist"}
PRIVATE_FILES = {"vault.key", "vault.info", ".netrc", ".npmrc", "id_rsa", "id_ed25519", "credentials.toml"}
RISK = re.compile(rb"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----|github_pat_[a-zA-Z0-9_]{64,}"
                  rb"|gh[pousr]_[a-zA-Z0-9]{32,}|(?:AKIA|ASIA)[A-Z0-9]{16}\b"
                  rb"|https?://[A-Za-z0-9._%+-]+:[^/\s@\x00]{1,256}@(?!(?:example\.(?:com|net|org)|[\w.-]+\.test)(?![\w.-]))[^/\s]+")
# The pinned SpiderMonkey archive embeds an upstream CI header path.
HOME_PATH = re.compile(rb"/(?:home|Users)/(?!runner/work/mozjs/mozjs/)[A-Za-z0-9._-]+/|[A-Za-z]:\\Users\\[^\\\s]+\\")
# Examples in the byte-for-byte upstream eframe sources.
EXAMPLES = {
    "vendor/eframe/src/native/file_storage.rs":
        "6449595b4dff381d1f8d5cbd8f48f7e15c5df72bb8105a69b238e9d50d010b5c",
    "vendor/eframe/src/web/web_logger.rs":
        "60371f86eeb340eabb5e3561ee40e4bbb4c4bf62cb9cedd984e85709e098f3d7",
}


def git_files():
    raw = subprocess.check_output(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"], cwd=ROOT)
    files = set()
    for name in filter(None, os.fsdecode(raw).split("\0")):
        path = ROOT / name
        if path.is_symlink() or not path.resolve().is_relative_to(ROOT):
            raise ValueError(f"Unexpected link: {name}")
        if path.is_file():
            files.add(name)
        elif path.exists():
            raise ValueError(f"Unexpected directory or submodule: {name}")
    return files


def check_file(name, data):
    if name in FIXTURES:
        if hashlib.sha256(data).hexdigest() != FIXTURES[name]:
            raise ValueError(f"Unrecognized test data: {name}")
        return
    path = Path(name)
    if (PRIVATE_DIRS.intersection(path.parts) or path.name in PRIVATE_FILES
            or path.suffix.lower() in {".key", ".pem", ".pfx", ".p12", ".gpg", ".xgen", ".log", ".trace"}
            or (path.name.startswith(".env") and path.name != ".env.example")):
        raise ValueError(f"Local file: {name}")
    if RISK.search(data):
        raise ValueError(f"Possible credential: {name}")
    if HOME_PATH.search(data) and hashlib.sha256(data).hexdigest() != EXAMPLES.get(name):
        raise ValueError(f"Home directory path: {name}")


def check_tree():
    files = git_files()
    for name in sorted(files):
        check_file(name, (ROOT / name).read_bytes())
    print(f"Checked {len(files)} source files")


def check_history():
    # Report only the paths. Object contents may contain private data.
    objects = subprocess.check_output(["git", "rev-list", "--objects", "--all"], cwd=ROOT)
    errors = set()
    with subprocess.Popen(["git", "cat-file", "--batch"], cwd=ROOT,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as git:
        for entry in objects.splitlines():
            oid, _, path = entry.partition(b" ")
            git.stdin.write(oid + b"\n")
            git.stdin.flush()
            _, kind, size = git.stdout.readline().split()
            data = git.stdout.read(int(size))
            if git.stdout.read(1) != b"\n":
                raise ValueError("Incomplete object")
            if kind in (b"blob", b"commit", b"tag"):
                try:
                    check_file(os.fsdecode(path) or oid.decode(), data)
                except ValueError as exc:
                    errors.add(str(exc))
        git.stdin.close()
        if git.wait():
            raise ValueError("Unable to read Git history")
    if errors:
        raise ValueError(f"History contains {len(errors)} findings. First: {min(errors)}")
    print("Checked reachable Git objects. Review author and committer addresses separately.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--history", action="store_true", help="also inspect the entire local Git history")
    args = parser.parse_args()
    try:
        check_tree()
        if args.history:
            check_history()
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        raise SystemExit(f"Review required: {error}") from error
