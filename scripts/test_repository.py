"""Quick checks for the source tree that will be included in a Git checkout."""

import hashlib
import json
import os
from pathlib import Path
import re
import tomllib
import unittest
from urllib.parse import unquote, urlsplit

from browser_release import VERSION, LOCKS
from check_public import git_files, check_file, EXAMPLES, FIXTURES

ROOT = Path(__file__).resolve().parents[1]
DOCS = [str(p.relative_to(ROOT)) for base in (ROOT, ROOT / "docs", ROOT / "docs/implementation")
        for p in base.glob("*.md")]
LINK = re.compile(r'\]\(([^)\s]+)\)|(?:href|src|srcset)="([^"]+)"')


class RepositoryTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.files = git_files()

    def assert_shipped(self, name):
        if name not in self.files:
            self.fail(f"Missing from checkout: {name}")

    def test_documentation_links_and_images(self):
        self.assert_shipped("README.md")
        for doc in DOCS:
            self.assert_shipped(doc)
            for markdown, html in LINK.findall((ROOT / doc).read_text()):
                url = urlsplit(markdown or html)
                if url.scheme or url.netloc:
                    continue
                target = os.path.normpath(Path(doc).parent / unquote(url.path)) if url.path else doc
                with self.subTest(doc=doc, target=target):
                    if url.path.endswith("/"):
                        self.assertTrue(any(name.startswith(target + "/") for name in self.files))
                        continue
                    self.assert_shipped(target)
                    if url.fragment:
                        headings = re.findall(r"^#+ (.+)$", (ROOT / target).read_text(), re.M)
                        self.assertIn(unquote(url.fragment), [h.lower().replace(" ", "-") for h in headings])

    def test_locked_project_versions_match(self):
        for lock in LOCKS:
            packages = tomllib.loads((ROOT / lock).read_text())["package"]
            for package in packages:
                if package["name"].startswith("genez-"):
                    self.assertEqual(package["version"], VERSION, f'{lock}: {package["name"]}')

    def test_project_manifests_follow_workspace_version(self):
        # Also cover optional and target-specific dependencies in the local Servo patch.
        def dependencies(manifest):
            for scope in (manifest, manifest.get("workspace", {}), *manifest.get("target", {}).values()):
                for kind in ("dependencies", "dev-dependencies", "build-dependencies"):
                    yield from scope.get(kind, {}).items()

        for path in sorted(name for name in self.files if Path(name).name == "Cargo.toml"):
            manifest = tomllib.loads((ROOT / path).read_text())
            package = manifest.get("package", {})
            if package.get("name", "").startswith("genez-"):
                self.assertIn(package["version"], ({"workspace": True}, VERSION), path)
            for name, spec in dependencies(manifest):
                if not name.startswith("genez-"):
                    continue
                with self.subTest(path=path, dependency=name):
                    self.assertIsInstance(spec, dict)
                    if not spec.get("workspace"):
                        self.assertEqual(spec.get("version"), f"={VERSION}")

    def test_current_release_documentation(self):
        # Archived results and older changelog entries keep their original version numbers.
        headings = re.findall(r"^## (.+)$", (ROOT / "CHANGELOG.md").read_text(), re.M)
        self.assertEqual(headings[0], f"v{VERSION}")
        for doc in ("README.md", "README.en.md", "docs/README.md", "docs/guide.md", "docs/release.md"):
            versions = re.findall(r"(?<![\w-])v(\d+\.\d+\.\d+)\b", (ROOT / doc).read_text())
            self.assertEqual(set(versions), {VERSION}, doc)
        for doc in ("docs/guide.md", "docs/guide.en.md", "docs/release.md"):
            versions = re.findall(r"genez-explorer_([^_\s]+)_amd64\.deb", (ROOT / doc).read_text())
            self.assertEqual(set(versions), {VERSION}, doc)
        self.assertIn(f"Genez/{VERSION}", (ROOT / "docs/security.md").read_text())
        self.assertIn(f"`genez-explorer` {VERSION.rsplit('.', 1)[0]}.x", (ROOT / "SECURITY.md").read_text())

    def test_project_license_and_component_exceptions(self):
        license_id = "GPL-3.0-only"
        self.assert_shipped("LICENSE")
        # Pin the complete GNU text, including its non-normative appendix.
        self.assertEqual(hashlib.sha256((ROOT / "LICENSE").read_bytes()).hexdigest(),
                         "3972dc9744f6499f0f9b2dbf76696f2ae7ad8af9b23dde66d6af86c9dfb36986")
        self.assertFalse({"LICENSE-MIT", "LICENSE-APACHE"} & self.files)
        for doc in ("README.md", "README.en.md", "THIRD_PARTY.md", "CONTRIBUTING.md"):
            self.assertIn(license_id, (ROOT / doc).read_text())

        def manifest(path):
            return tomllib.loads((ROOT / path).read_text())

        self.assertEqual(manifest("Cargo.toml")["workspace"]["package"]["license"], license_id)
        self.assertIn(license_id, manifest("deny.toml")["licenses"]["allow"])
        for name in self.files:
            if re.fullmatch(r"(?:apps|crates)/[^/]+/Cargo\.toml", name):
                self.assertEqual(manifest(name)["package"]["license"], {"workspace": True}, name)
        for folder, expected in {
            "engines/genez-servo": license_id,
            "engines/genez-servo/media-backend": "MPL-2.0",
            "gen-cypher": "ISC",
            "gen-cypher/migration": "ISC",
        }.items():
            self.assertEqual(manifest(f"{folder}/Cargo.toml")["package"]["license"], expected, folder)

    def test_local_files_stay_out_of_git(self):
        for name in FIXTURES:
            self.assert_shipped(name)
        for name in self.files:
            check_file(name, (ROOT / name).read_bytes())

    def test_private_files_and_local_paths_are_rejected(self):
        for name, data in [("vault.key", b"hidden"), ("tests/fixtures/new.xgen", b"vault"),
                           ("report.json", b"/home/" + b"builder/path"),
                           (next(iter(EXAMPLES)), b"/home/" + b"builder/path"),
                           ("config", b"github_pat_" + b"A" * 70),
                           (next(iter(FIXTURES)), b"changed")]:
            with self.assertRaises(ValueError):
                check_file(name, data)

    def test_surfman_lockfile_survives_nested_ignore_rules(self):
        # The upstream .gitignore excludes *.lock, but vendor_patch.py verifies this file.
        self.assert_shipped("engines/genez-servo/vendor/surfman/Cargo.lock")

    def test_archived_report_checksums(self):
        directory = Path("docs/validation")
        results = json.loads((ROOT / directory / "results.json").read_text())
        experiment = json.loads((ROOT / directory / "image-motion/abba-manifest.json").read_text())
        artifacts = {str(directory / name): sha for name, sha in results["artifacts"].items()}
        artifacts.update({run["report"]: run["report_sha256"] for run in experiment["runs"]})
        for name, expected in artifacts.items():
            with self.subTest(name=name):
                self.assert_shipped(name)
                self.assertEqual(hashlib.sha256((ROOT / name).read_bytes()).hexdigest(), expected)


if __name__ == "__main__":
    unittest.main()
