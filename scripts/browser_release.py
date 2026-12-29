#!/usr/bin/env python3
"""Stage trusted local builds and select signed Linux browser releases atomically."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import tempfile
import tomllib

WORKSPACE = Path(__file__).resolve().parents[1]
PACKAGE = tomllib.loads((WORKSPACE / "Cargo.toml").read_text())["workspace"]["package"]
VERSION = PACKAGE["version"]
PROJECT = "genez-explorer"
PROGRAMS = ("genez", "genez-inspect", "genez-servo")
NOTICES = ("LICENSE", "THIRD_PARTY.md")
WEBENGINE = (
    "webengine/access_panel.py", "webengine/main.py", "webengine/microphone.py",
    "webengine/permissions.py", "webengine/policy.py", "webengine/window.py",
)
DESKTOP = WORKSPACE / "apps/genez-desktop"
PAYLOAD = (*PROGRAMS, *WEBENGINE, *NOTICES, "sbom.cdx.json")
MANIFEST_SCHEMA = 4
MANIFEST = "manifest.json"
SIGNATURE = "manifest.sig"


def check(condition, message):
    if not condition:
        raise ValueError(message)


def validate_version(name):
    check(re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9._-]{0,79}", name), "Invalid version")
    return name


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def canonical(data):
    return json.dumps(data, sort_keys=True, separators=(",", ":"), ensure_ascii=True) + "\n"


LOCKS = ("Cargo.lock", "engines/genez-servo/Cargo.lock", "gen-cypher/Cargo.lock")


def production_contract(programs):
    contracts = set()
    for name, path in programs.items():
        identity = subprocess.check_output([path, "--version"], timeout=10, text=True, env={}).split()
        check(identity[:2] == [PROJECT if name == "genez" else name, VERSION],
              f"Unexpected program or version for {name}, expected {VERSION}")
        value = subprocess.check_output([path, "--worker-contract"], timeout=10,
                                        text=True, env={}).strip()
        check(re.fullmatch(r"GZ/[1-9]\d{0,8}/[1-9]\d{0,8}/production", value),
              "Missing production worker contract")
        contracts.add(value)
    check(len(contracts) == 1 and set(programs) == set(PROGRAMS), "Inconsistent worker contracts")
    return contracts.pop()


def sbom():
    # Union of Cargo resolutions, including optional, build and test dependencies.
    components = {}
    for relative in LOCKS:
        lock = WORKSPACE / relative
        for package in tomllib.loads(lock.read_text())["package"]:
            name, version = package["name"], package["version"]
            if name.startswith("genez-"):
                check(version == VERSION, f"{relative}: {name} {version}, expected {VERSION}")
            source = package.get("source", "workspace")
            entry = {"type": "library", "name": name, "version": version,
                     "properties": [{"name": "genez:cargo:source", "value": source}]}
            if "checksum" in package:
                entry["hashes"] = [{"alg": "SHA-256", "content": package["checksum"]}]
            component = components.setdefault((name, version, source), entry)
            component["properties"].append({"name": "genez:cargo:lock", "value": relative})
    application = {"name": PROJECT, "type": "application", "version": VERSION,
                   "licenses": [{"license": {"id": PACKAGE["license"]}}]}
    return {"bomFormat": "CycloneDX", "specVersion": "1.5", "version": 1,
            "metadata": {"component": application},
            "components": [components[k] for k in sorted(components)]}


def signature(directory, key, verify):
    command = ["openssl", "pkeyutl", "-rawin", "-inkey", str(key),
               "-in", str(directory / MANIFEST)]
    if verify:
        command.extend(["-verify", "-pubin", "-sigfile", str(directory / SIGNATURE)])
    else:
        command.extend(["-sign", "-out", str(directory / SIGNATURE)])
    subprocess.run(command, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=15)


def stage(root, version, sources, key):
    """Only locally built binaries are run here. Verification never executes payloads."""
    release = root / "versions" / validate_version(version)
    release.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    check(not release.parent.is_symlink(), "Unexpected symlink")
    check(not release.exists() and not release.is_symlink(), "Version already exists")
    with tempfile.TemporaryDirectory(dir=release.parent, prefix=".stage-") as directory:
        path = Path(directory)
        for name in PROGRAMS:
            target = path / name
            shutil.copyfile(sources[name], target)
            target.chmod(0o500)
        contract = production_contract({name: path / name for name in PROGRAMS})
        (path / "webengine").mkdir(mode=0o700)
        for name in WEBENGINE:
            check(not (DESKTOP / name).is_symlink(), "Unexpected linked module")
            shutil.copyfile(DESKTOP / name, path / name)
        for notice in NOTICES:
            shutil.copyfile(WORKSPACE / notice, path / notice)
        (path / "sbom.cdx.json").write_text(canonical(sbom()))
        manifest = {"schema": MANIFEST_SCHEMA, "version": version, "contract": contract,
                    "sha256": {name: digest(path / name) for name in PAYLOAD},
                    "servo_patch": digest(WORKSPACE / "engines/genez-servo/vendor/genez.patch")}
        (path / MANIFEST).write_text(canonical(manifest))
        signature(path, key, False)
        path.rename(release)
    return release


def verify(root, version, public_key):
    path = root / "versions" / validate_version(version)
    check(not path.is_symlink() and not path.parent.is_symlink(), "Unexpected symlink")
    modules = path / "webengine"
    check(not modules.is_symlink() and modules.is_dir(), "Invalid WebEngine directory")
    files = [f for f in path.iterdir() if f != modules] + list(modules.iterdir())
    check({str(f.relative_to(path)) for f in files} == {*PAYLOAD, MANIFEST, SIGNATURE},
          "Invalid file set")
    for item in files:
        info = item.lstat()
        check(stat.S_ISREG(info.st_mode) and info.st_nlink == 1, "Unexpected file type")
        if item.name in PROGRAMS:
            check(stat.S_IMODE(info.st_mode) == 0o500, "Invalid executable permissions")
    check((path / MANIFEST).stat().st_size <= 8192, "Manifest too large")
    check((path / SIGNATURE).stat().st_size == 64, "Expected Ed25519 signature")
    signature(path, public_key, True)
    manifest = json.loads((path / MANIFEST).read_text())
    check(manifest["version"] == version and manifest["schema"] == MANIFEST_SCHEMA, "Unexpected version")
    check(re.fullmatch(r"GZ/[1-9]\d{0,8}/[1-9]\d{0,8}/production", manifest["contract"]),
          "Invalid production contract")
    check(manifest["sha256"] == {name: digest(path / name) for name in PAYLOAD}, "Digest mismatch")
    return path


def activate(root, version, public_key):
    path = verify(root, version, public_key)
    current = root / "current"
    check(current.is_symlink() or not current.exists(), "Current is not a symlink")
    with tempfile.TemporaryDirectory(dir=root, prefix=".activate-") as directory:
        link = Path(directory) / "new"
        link.symlink_to(path.relative_to(root))
        os.replace(link, current)
    return current


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("stage", "verify", "activate"))
    parser.add_argument("version", type=validate_version)
    parser.add_argument("--root", required=True, type=Path)
    parser.add_argument("--key", required=True, type=Path, help="Ed25519 private key for stage, trusted public key otherwise")
    parser.add_argument("--host-dir", type=Path, default=WORKSPACE / "target/debug")
    parser.add_argument("--servo", type=Path, default=WORKSPACE / ".tooling/servo-target/debug/genez-servo")
    args = parser.parse_args()
    root = args.root.resolve()
    if args.action == "stage":
        sources = {name: args.host_dir / name for name in PROGRAMS}
        sources["genez-servo"] = args.servo
        print(stage(root, args.version, sources, args.key))
    elif args.action == "activate":
        print(activate(root, args.version, args.key))
    else:
        print(verify(root, args.version, args.key))


if __name__ == "__main__":
    try:
        main()
    except (OSError, KeyError, TypeError, ValueError, subprocess.SubprocessError) as error:
        raise SystemExit(f"Release rejected: {error}") from error
