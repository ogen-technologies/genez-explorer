#!/usr/bin/env python3
"""Verify or regenerate the local Servo patch from authenticated Cargo archives.

No network access or Cargo build is performed. Original archive SHA-256 values
come from vendor/upstream.json. --check also applies the patch in a temporary
folder and checks that it reconstructs every vendored source byte for byte.
"""
from __future__ import annotations

import argparse
import difflib
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import sys
import tarfile
import tempfile


ENGINE = Path(__file__).resolve().parent
VENDOR = ENGINE / 'vendor'
WORKSPACE = ENGINE.parent.parent


def archive_path(name: str, version: str, checksum: str, cargo_home: Path) -> Path:
    candidates = sorted((cargo_home / 'registry' / 'cache').glob(f'*/{name}-{version}.crate'))
    for candidate in candidates:
        digest = hashlib.sha256()
        with candidate.open('rb') as stream:
            for chunk in iter(lambda: stream.read(1024 * 1024), b''):
                digest.update(chunk)
        if digest.hexdigest() == checksum:
            return candidate
    raise ValueError(f'Authenticated archive unavailable: {name}-{version} in {cargo_home}')


def original_files(archive_file: Path, package: str) -> dict[str, bytes]:
    prefix = package + '/'
    files = {}
    with tarfile.open(archive_file, 'r:gz') as archive:
        for member in archive.getmembers():
            if not member.name.startswith(prefix):
                raise ValueError(f'Unexpected archive prefix: {member.name}')
            relative = member.name[len(prefix):]
            path = PurePosixPath(relative)
            if path.is_absolute() or '..' in path.parts:
                raise ValueError(f'Unsafe archive path: {member.name}')
            if member.isdir():
                continue
            if not member.isfile():
                raise ValueError(f'Unsupported archive entry: {member.name}')
            files[relative] = archive.extractfile(member).read()
    return files


def local_files(package: str, root: Path = VENDOR) -> dict[str, bytes]:
    directory = root / package
    files = {}
    for path in sorted(directory.rglob('*')):
        if path.is_symlink():
            raise ValueError(f'Vendored symlinks are not supported: {path}')
        if path.is_file():
            files[path.relative_to(directory).as_posix()] = path.read_bytes()
    return files


def unified_patch(package: str, originals: dict[str, bytes], modified: dict[str, bytes]):
    output = []
    changed = []
    for relative in sorted(originals.keys() | modified.keys()):
        before, after = originals.get(relative), modified.get(relative)
        if before == after:
            continue
        changed.append(f'{package}/{relative}')
        try:
            before_text = b'' if before is None else before
            after_text = b'' if after is None else after
            before_lines = before_text.decode('utf-8').split('\n')
            after_lines = after_text.decode('utf-8').split('\n')
            before_lines = [line + '\n' for line in before_lines[:-1]] + ([before_lines[-1]] if before_lines[-1] else [])
            after_lines = [line + '\n' for line in after_lines[:-1]] + ([after_lines[-1]] if after_lines[-1] else [])
        except UnicodeDecodeError as error:
            raise ValueError(f'Binary modification cannot be represented: {package}/{relative}') from error
        source = '/dev/null' if before is None else f'a/{package}/{relative}'
        destination = '/dev/null' if after is None else f'b/{package}/{relative}'
        for line in difflib.unified_diff(before_lines, after_lines, fromfile=source, tofile=destination):
            # GNU patch accepts an empty context line without its marker.
            # Avoid trailing spaces when this patch is reviewed with git diff
            # --check; the byte-for-byte round trip below verifies the result.
            if line == ' \n':
                line = '\n'
            output.append(line)
            if not line.endswith('\n'):
                output.append('\n\\ No newline at end of file\n')
    return ''.join(output), changed


def verify_roundtrip(originals: dict[str, bytes], modified: dict[str, bytes], patch: bytes) -> None:
    with tempfile.TemporaryDirectory(prefix='genez-servo-patch-') as directory:
        directory = Path(directory)
        for relative, data in originals.items():
            target = directory / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(data)
        result = subprocess.run(
            ['patch', '--batch', '--forward', '--silent', '-p1', '-d', str(directory)],
            input=patch, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
        if result.returncode:
            raise ValueError('Patch round trip failed: ' + result.stderr.decode('utf-8', errors='replace'))
        reconstructed = {
            path.relative_to(directory).as_posix(): path.read_bytes()
            for path in directory.rglob('*') if path.is_file()
        }
        if reconstructed != modified:
            missing = sorted(modified.keys() - reconstructed.keys())
            extra = sorted(reconstructed.keys() - modified.keys())
            different = sorted(key for key in reconstructed.keys() & modified.keys()
                               if reconstructed[key] != modified[key])
            raise ValueError(f'Patch does not reconstruct sources: missing={missing}, extra={extra}, different={different}')


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_mutually_exclusive_group()
    action.add_argument('--write', action='store_true', help='regenerate vendor/genez.patch after verification')
    action.add_argument('--check', action='store_true', help='verify the existing patch (default)')
    parser.add_argument('--cargo-home', type=Path, default=Path(os.environ.get(
        'CARGO_HOME', WORKSPACE / '.tooling' / 'cargo-home')),
        help='Cargo home containing the original .crate archives')
    parser.add_argument('--host', action='store_true', help='verify workspace dependency backports')
    arguments = parser.parse_args()
    root = WORKSPACE / 'vendor' if arguments.host else VENDOR
    originals, modified, diffs, changed = {}, {}, [], []
    provenance = json.loads((root / 'upstream.json').read_text())
    for entry in provenance:
        name, version = entry['name'], entry['version']
        if not re.fullmatch(r'[a-z0-9_-]+', name) or not re.fullmatch(r'[0-9.]+', version):
            raise ValueError('Invalid package in upstream.json')
        archive = archive_path(name, version, entry['crate_checksum'], arguments.cargo_home)
        before = original_files(archive, f'{name}-{version}')
        after = local_files(name, root)
        diff, files = unified_patch(name, before, after)
        diffs.append(diff)
        changed.extend(files)
        originals.update({f'{name}/{path}': data for path, data in before.items()})
        modified.update({f'{name}/{path}': data for path, data in after.items()})
    patch = ''.join(diffs).encode('utf-8')
    patch_path = root / 'genez.patch'
    if not arguments.write and patch_path.read_bytes() != patch:
        raise ValueError('vendor/genez.patch is stale; run vendor_patch.py --write after freezing native sources')
    verify_roundtrip(originals, modified, patch)
    if arguments.write:
        patch_path.write_bytes(patch)
    print(json.dumps(dict(
        result='PASS', action='write' if arguments.write else 'check',
        authenticated_archives=len(provenance), source_files=len(modified),
        modified_files=len(changed), patch_bytes=len(patch),
        patch_sha256=hashlib.sha256(patch).hexdigest(),
        roundtrip='byte-for-byte', changed=changed,
    ), ensure_ascii=False))
    return 0


if __name__ == '__main__':
    try:
        raise SystemExit(main())
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        print(f'Vendor patch validation failed: {error}', file=sys.stderr)
        raise SystemExit(1)
