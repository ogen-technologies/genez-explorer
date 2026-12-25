"""Exercise cleanup in a disposable workspace, without touching real builds."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


class TestCleanup(unittest.TestCase):
    def test_only_tagged_test_caches_are_removed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            scripts = root / "scripts"
            scripts.mkdir()
            script = scripts / "clean-local.sh"
            shutil.copyfile(Path(__file__).with_name(script.name), script)
            tests = root / ".tooling/qualification-tests"
            tagged = [tests / name for name in ("host", "live-servo", "parallax")]
            keep = [root / "target/debug/genez", root / ".tooling/servo-target/debug/genez-servo",
                    root / ".tooling/servo-sysroot/lib.so", tests / "other/CACHEDIR.TAG",
                    root / ".tooling/qualification/report.json"]
            for f in keep + [d / "CACHEDIR.TAG" for d in tagged]:
                f.parent.mkdir(parents=True, exist_ok=True)
                f.write_text("test")
            (tests / "engine").symlink_to(keep[3].parent, target_is_directory=True)
            (tagged[2] / "sysroot").symlink_to(keep[2].parent, target_is_directory=True)
            subprocess.run(["sh", script, "--tests-only"], check=True, capture_output=True)
            self.assertTrue(all(not d.exists() for d in tagged))
            self.assertTrue(all(f.read_text() == "test" for f in keep))
            self.assertTrue((tests / "engine").is_symlink())


if __name__ == "__main__":
    unittest.main()
