"""Offline fixtures. All keys and artifacts are confined to the temporary directory."""
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import browser_release as release


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.private = self.root / "private"
        self.public = self.root / "public"
        subprocess.run(["openssl", "genpkey", "-algorithm", "ED25519", "-out", self.private], check=True)
        subprocess.run(["openssl", "pkey", "-in", self.private, "-pubout", "-out", self.public], check=True)
        self.sources = {name: self.root / name for name in release.PROGRAMS}
        for name in self.sources:
            self.program(name)

    def program(self, name, contract="GZ/3/6/production", version=release.VERSION):
        command = release.PROJECT if name == "genez" else name
        self.sources[name].write_text(
            f'#!/bin/sh\nif [ "$1" = --version ]; then echo {command} {version}; else echo {contract}; fi\n')

    def test_refuse_stale_binary_even_if_protocol_matches(self):
        self.program("genez-servo", version="0.0.1")
        with self.assertRaisesRegex(ValueError, "version"):
            release.stage(self.root, "old", self.sources, self.private)

    def test_inventory_refuses_mixed_project_versions(self):
        lock = self.root / "Cargo.lock"
        lock.write_text('[[package]]\nname = "genez-domain"\nversion = "0.0.1"\n')
        with patch.object(release, "WORKSPACE", self.root), patch.object(release, "LOCKS", (lock.name,)):
            with self.assertRaisesRegex(ValueError, "genez-domain"):
                release.sbom()

    def test_refuse_mixed_binaries(self):
        self.program("genez-servo", "GZ/3/5/production")
        with self.assertRaises(ValueError):
            release.stage(self.root, "bad", self.sources, self.private)
        self.assertFalse((self.root / "versions/bad").exists())

    def test_refuse_development_even_if_all_three_match(self):
        for name in self.sources:
            self.program(name, "GZ/3/6/development")
        with self.assertRaises(ValueError):
            release.stage(self.root, "dev", self.sources, self.private)

    def test_companion_code_is_verified_before_activation(self):
        directory = release.stage(self.root, "media", self.sources, self.private)
        extra = directory / "webengine/extra.py"
        extra.touch()
        with self.assertRaisesRegex(ValueError, "Invalid file set"):
            release.verify(self.root, "media", self.public)
        extra.unlink()
        (directory / "webengine/policy.py").write_text("modified")
        with self.assertRaisesRegex(ValueError, "Digest mismatch"):
            release.verify(self.root, "media", self.public)

    def test_notice_files_are_covered_by_the_signed_manifest(self):
        directory = release.stage(self.root, "notices", self.sources, self.private)
        release.verify(self.root, "notices", self.public)
        for name in ("LICENSE", "THIRD_PARTY.md"):
            path = directory / name
            expected = (release.WORKSPACE / name).read_bytes()
            self.assertEqual(path.read_bytes(), expected)
            path.write_bytes(b"modified")
            with self.assertRaisesRegex(ValueError, "Digest mismatch"):
                release.verify(self.root, "notices", self.public)
            path.write_bytes(expected)

    def test_signed_switch_rollback_and_integrity(self):
        first = release.stage(self.root, "build-1", self.sources, self.private)
        second = release.stage(self.root, "build-2", self.sources, self.private)
        current = release.activate(self.root, "build-1", self.public)
        self.assertEqual(current.resolve(), first)
        release.activate(self.root, "build-2", self.public)
        self.assertEqual(current.resolve(), second)
        release.activate(self.root, "build-1", self.public)
        (second / "sbom.cdx.json").write_text("{}")
        with self.assertRaises(ValueError):
            release.activate(self.root, "build-2", self.public)
        self.assertEqual(current.resolve(), first)
        (second / "manifest.json").write_text("{}")
        with self.assertRaises(subprocess.CalledProcessError):
            release.activate(self.root, "build-2", self.public)
        self.assertEqual(current.resolve(), first)


if __name__ == "__main__":
    unittest.main()
