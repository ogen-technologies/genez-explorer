"""Distribution checks using a temporary checkout and synthetic executables."""
import configparser
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch
from xml.etree import ElementTree

from PIL import Image

import browser_release as release
import package_deb as deb
import prepare_browser as prepare


class DistributionTests(unittest.TestCase):
    def test_package_provides_the_secret_service_client(self):
        control = (deb.PACKAGING / "control").read_text()
        fields = dict(line.split(": ", 1) for line in control.splitlines()
                      if line.startswith(("Depends:", "Recommends:")))
        self.assertIn("libsecret-tools", fields["Depends"].split(", "))
        self.assertIn("python3-pyqt6.qtwebengine (>= 6.10)", fields["Depends"].split(", "))
        self.assertIn("libqt6positioning6-plugins", fields["Depends"].split(", "))
        self.assertIn("geoclue-2.0", fields["Depends"].split(", "))
        self.assertIn("gnome-keyring", fields["Recommends"].split(", "))

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def test_prepare_offline_does_not_download_or_replace_invalid_data(self):
        archive = self.root / "archive"
        with patch.object(prepare.subprocess, "run") as process:
            with self.assertRaisesRegex(ValueError, "Missing"):
                prepare.prepare_archive(archive, True)
            archive.write_bytes(b"partial")
            with self.assertRaisesRegex(ValueError, "mismatch"):
                prepare.prepare_archive(archive, False)
            self.assertEqual(archive.read_bytes(), b"partial")
            process.assert_not_called()

    def test_only_verified_downloads_are_installed(self):
        archive = self.root / "archive"

        def fake_curl(argv, **kwargs):
            Path(argv[argv.index("-o") + 1]).write_bytes(b"complete")

        with patch.object(prepare.subprocess, "run", side_effect=fake_curl):
            with self.assertRaisesRegex(ValueError, "mismatch"):
                prepare.prepare_archive(archive, False)
            self.assertFalse(archive.exists())
            expected = self.root / "fixture"
            expected.write_bytes(b"complete")
            with patch.object(prepare, "MOZ_HASH", release.digest(expected)):
                prepare.prepare_archive(archive, False)
                prepare.prepare_archive(archive, True)
            self.assertEqual(archive.read_bytes(), b"complete")

    def test_application_menu_uses_the_desktop_id_and_original_symbol(self):
        deb.install_desktop(self.root)
        name = release.PROJECT
        parser = configparser.ConfigParser(interpolation=None)
        parser.read(self.root / f"applications/{name}.desktop")
        entry = parser["Desktop Entry"]
        for field in ("Exec", "TryExec", "Icon", "StartupWMClass"):
            self.assertEqual(entry[field], name)
        self.assertFalse(entry.getboolean("Terminal"))
        self.assertIn("WebBrowser", entry["Categories"].split(";"))

        def paths(svg):
            return [element.attrib["d"] for element in ElementTree.parse(svg).iterfind(".//{*}path")]

        theme = self.root / "icons/hicolor"
        original = release.WORKSPACE / "apps/genez-desktop/assets/brand/symbol-white.svg"
        self.assertEqual(paths(theme / f"scalable/apps/{name}.svg"), paths(original))
        for size in deb.ICON_SIZES:
            with self.subTest(size=size), Image.open(theme / f"{size}x{size}/apps/{name}.png") as icon:
                self.assertEqual(icon.size, (size, size))
                self.assertEqual(icon.mode, "RGBA")
                self.assertEqual(icon.getpixel((0, 0))[3], 0)
                self.assertGreater(icon.getchannel("R").getextrema()[1], 230)

    def test_installer_checks_the_exact_package_and_respects_the_user_desktop(self):
        commands = self.root / "scripts"
        dist = self.root / "dist"
        desktop = self.root / "Mon Bureau"
        for directory in (commands, dist, desktop):
            directory.mkdir()
        script = commands / "install-ubuntu.sh"
        shutil.copyfile(release.WORKSPACE / "scripts" / script.name, script)
        shutil.copyfile(release.WORKSPACE / "Cargo.toml", self.root / "Cargo.toml")
        # Restrict PATH to this fixture. Never call system sudo, APT or the real desktop.
        for command in ("dirname", "python3", "sha256sum", "cat", "cmp", "dpkg-deb", "ln", "mktemp", "rm",
                        "rmdir", "chmod", "stat", "tar"):
            (commands / command).symlink_to(shutil.which(command))
        for command, body in {
            "id": "echo 1000",
            "sudo": """set -eu
test "$#" = 4 && test "$1 $2 $3" = "apt install --reinstall" || exit 2
cmp "$4" "$HOME/dist/${4##*/}"
test "$(stat -c %a "$4")" = 644
test "$(stat -c %a "$(dirname "$4")")" = 711
printf '%s\\n' "$4" > "$HOME/apt"
exit "${APT_STATUS:-0}"
""",
            "xdg-user-dir": 'echo "$HOME/Mon Bureau"',
            "install": 'test "$3" = /usr/share/applications/genez-explorer.desktop && echo launcher > "$4"',
            "gio": 'echo "$*" > "$HOME/trust"',
        }.items():
            path = commands / command
            path.write_text(f"#!/bin/sh\n{body}\n")
            path.chmod(0o755)
        package = dist / f"genez-explorer_{release.VERSION}_amd64.deb"
        checksum = dist / (package.name + ".sha256")
        control = self.root / "fixture/DEBIAN/control"
        control.parent.mkdir(parents=True)

        def make_package(name=release.PROJECT, version=release.VERSION, arch="amd64"):
            control.write_text(
                f"Package: {name}\nVersion: {version}\nArchitecture: {arch}\n"
                "Maintainer: Test <test@example.invalid>\nDescription: Installer test\n")
            subprocess.run(["dpkg-deb", "--build", "--root-owner-group", "-Znone",
                            control.parent.parent, package],
                           check=True, stdout=subprocess.DEVNULL)
            checksum.write_text(f"{release.digest(package)}  {package.name}\n")

        def run(*args, apt_status=0):
            return subprocess.run(["/bin/sh", script, *args], cwd=self.root, capture_output=True,
                                  env={"PATH": str(commands), "HOME": str(self.root),
                                       "TMPDIR": str(self.root), "APT_STATUS": str(apt_status)},
                                  umask=0o077, text=True)

        # A renamed package with a matching checksum must still be rejected before sudo.
        for wrong in ({"version": "0.0.1"}, {"name": "other"}, {"arch": "arm64"}):
            with self.subTest(wrong=wrong):
                make_package(**wrong)
                result = run()
                self.assertEqual(result.returncode, 1)
                self.assertIn(release.VERSION, result.stderr)
                self.assertFalse((self.root / "apt").exists())
        make_package()
        original = package.read_bytes()
        checksum.write_text(f"{release.digest(package)}  unrelated.deb\n")
        self.assertNotEqual(run().returncode, 0)
        self.assertFalse((self.root / "apt").exists())
        checksum.write_text(f"{release.digest(package)}  {package.name}\n")
        for status in (0, 100):
            with self.subTest(apt_status=status):
                result = run(apt_status=status)
                self.assertEqual(result.returncode, status, result.stderr)
                staged = Path((self.root / "apt").read_text().strip())
                self.assertEqual(staged.name, package.name)
                self.assertEqual(staged.parent.parent, Path("/tmp"))
                self.assertTrue(staged.parent.name.startswith("genez-apt."))
                self.assertFalse(staged.parent.exists())
                self.assertEqual(package.read_bytes(), original)
                self.assertEqual(self.root.stat().st_mode & 0o777, 0o700)
        self.assertFalse(list(desktop.iterdir()))
        shortcut = desktop / "genez-explorer.desktop"
        self.assertEqual(run("--desktop").returncode, 0)
        self.assertEqual(shortcut.read_text(), "launcher\n")
        self.assertEqual((self.root / "trust").read_text().strip(),
                         f"set {shortcut} metadata::trusted true")
        shortcut.write_text("custom")
        self.assertEqual(run("--desktop").returncode, 0)
        self.assertEqual(shortcut.read_text(), "custom")

    def test_debian_layout_only_ships_the_selected_runtime_files(self):
        programs = {}
        for name in release.PROGRAMS:
            program = programs[name] = self.root / name
            command = release.PROJECT if name == "genez" else name
            program.write_text(
                f'#!/bin/sh\nif [ "$1" = --version ]; then echo {command} {release.VERSION}; '
                'else echo GZ/3/6/production; fi\n')
        (self.root / deb.MSE).write_bytes(b"private media library")
        (self.root / "libOther.so").write_bytes(b"system library")
        build = {"programs": {name: release.digest(p) for name, p in programs.items()},
                 "sysroot": {deb.MSE: release.digest(self.root / deb.MSE)}}
        with patch.object(deb, "binaries", return_value=programs), patch.object(deb, "LIBS", self.root):
            root = self.root / "package"
            deb.payload(root, build)
            base = root / "usr/lib/genez-explorer"
            for name in ("genez", "genez-inspect", "genez-explorer"):
                command = root / "usr/bin" / name
                self.assertEqual(command.resolve().parent, base)
                self.assertTrue(os.access(command, os.X_OK))
            self.assertTrue((base / deb.LIBDIR / deb.MSE).is_file())
            self.assertEqual({str(p.relative_to(base)) for p in (base / "webengine").iterdir()},
                             set(release.WEBENGINE))
            for name in release.WEBENGINE:
                self.assertEqual((base / name).read_bytes(), (release.DESKTOP / name).read_bytes())
            self.assertEqual(list(root.rglob("libOther.so")), [])
            docs = root / "usr/share/doc/genez-explorer"
            bill = json.loads((docs / "sbom.cdx.json").read_text())
            self.assertEqual(bill["metadata"]["component"]["version"], release.VERSION)
            self.assertEqual(bill["metadata"]["component"]["licenses"],
                             [{"license": {"id": "GPL-3.0-only"}}])
            self.assertEqual((docs / "licenses/LICENSE").read_bytes(),
                             (release.WORKSPACE / "LICENSE").read_bytes())
            self.assertIn("GPL-3.0-only", (docs / "copyright").read_text())
            self.assertTrue((docs / "guide.en.md").is_file())
            guide = (docs / "guide.md").read_text()
            self.assertIn("](guide.en.md)", guide)
            self.assertIn("](licenses/LICENSE)", guide)
            self.assertIn("](licenses/LICENSE)", (docs / "guide.en.md").read_text())
            self.assertIn(f"/blob/v{release.VERSION}/README.md", guide)
            self.assertNotIn("](../", guide)
            shutil.rmtree(root)
            programs["genez"].write_text("stale")
            with self.assertRaisesRegex(ValueError, "Stale"):
                deb.payload(root, build)


if __name__ == "__main__":
    unittest.main()
