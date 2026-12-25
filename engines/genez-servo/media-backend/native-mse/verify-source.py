#!/usr/bin/env python3
"""Verify the vendored fork and reverse/apply its exact upstream patch offline."""
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

base = Path(__file__).resolve().parent
manifest = json.loads((base / 'upstream.json').read_text())


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def verify(path, expected):
    actual = sha(path)
    if actual != expected:
        raise SystemExit(f'SHA-256 mismatch: {path}: {actual}, expected {expected}')


for item in manifest['files']:
    verify(base / item['path'], item['sha256_local'])
for item in manifest['generated_files'] + manifest['local_files']:
    verify(base / item['path'], item['sha256'])
verify(base / manifest['license_file']['path'], manifest['license_file']['sha256'])
verify(base / manifest['patch']['path'], manifest['patch']['sha256'])
with tempfile.TemporaryDirectory(prefix='genez-mse-provenance-') as directory:
    root = Path(directory)
    shutil.copytree(base / 'gst', root / 'gst')
    command = ['patch', '--batch', '--silent', '-p1', '-i', str(base / manifest['patch']['path'])]
    subprocess.run(command + ['--reverse'], cwd=root, check=True)
    for item in manifest['files']:
        verify(root / item['path'], item['sha256_upstream'])
    subprocess.run(command, cwd=root, check=True)
    for item in manifest['files']:
        verify(root / item['path'], item['sha256_local'])
print(f"PASS: {len(manifest['files'])} upstream files, local hashes and patch roundtrip")
