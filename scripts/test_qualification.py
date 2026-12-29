"""Synthetic tests only. Never starts the browser, a server or a device."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import candidate

import endurance as bench
import qualify as gate
from qualification_checks import expected_checks, validate_checks


def sample(second, duration=300):
    phase = second % 300
    count = (second+299)//300
    return dict(second=second, elapsed=second+1, schema=1, failure=False,
                complete=second == duration, tabs=24 if 155 <= phase < 230 else 1,
                pages=3 if 80 <= phase < 230 else 1, rss_kib=120000, pss_kib=80000,
                fds=100, threads=30, processes=2, cpu_cache=0, gpu_pool=0, devices=[],
                backend="Software", renderer="synthetic", sandboxed=True, audio="fdsink",
                external=False, stages={"AfterSwap": {"n": 10},
                                        "InputToNextSwap": {"n": 4, "p95_us": 20000}},
                events=dict(scroll=count, click=count, webaudio=count, video=4*count,
                            mse=count, seek=count, resumed=count))


class Scenario(unittest.TestCase):
    def test_ranges_are_bounded(self):
        self.assertEqual(bench.byte_range("bytes=1-3", 9), (1, 4))
        self.assertEqual(bench.byte_range("bytes=5-", 9), (5, 9))
        for bad in ("bytes=9-10", "bytes=-1", "bytes=3-2", "bytes=1-2,3-4"):
            with self.assertRaises(ValueError):
                bench.byte_range(bad, 9)

    def test_refuse_fallback_missing_sandbox_and_stalls(self):
        for config, change in [("integrated", {}), ("software", {"sandboxed": False}),
                               ("software", {"second": 15})]:
            with self.assertRaises(ValueError):
                bench.Summary(config, 300).add(sample(5) | change)
        for config, devices in [("dedicated", ["8086:ab01"]), ("integrated", []),
                                ("integrated", ["1002:0001", "1002:0002"])]:
            with self.assertRaises(ValueError):
                bench.require_device(config, devices)

    def test_missing_data_or_broken_time_series_is_rejected(self):
        for change in (dict(pss_kib=0), dict(elapsed=1), dict(elapsed=float("nan")),
                       dict(complete=True), dict(renderer=""), dict(backend=None), dict(failure=True)):
            summary = bench.Summary("software", 300)
            for t in (5, 10, 15):
                summary.add(sample(t))
            with self.assertRaises(ValueError):
                summary.add(sample(20) | change)

    def test_insufficient_events_cannot_complete_a_cycle(self):
        for field in ("video", "mse", "seek", "resumed", "webaudio", "scroll", "click"):
            summary = bench.Summary("software", 300)
            for t in range(5, 300, 5):
                summary.add(sample(t))
            end = sample(300)
            del end["events"][field]
            with self.assertRaises(ValueError):
                summary.add(end)

    def test_compare_equal_phases_after_warmup(self):
        for leak in (False, True):
            summary = bench.Summary("software", 900)
            for t in range(5, 901, 5):
                point = sample(t, 900)
                if (leak and t > 600) or 80 <= t % 300 < 200:
                    point["pss_kib"] *= 2
                summary.add(point)
            if leak:
                with self.assertRaisesRegex(ValueError, "pss_kib"):
                    summary.result()
            else:
                self.assertEqual(summary.result()["cycles"], 3)


class Evidence(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.run = dict(run="endurance-integrated-123", devices=["8086:abcd"])
        self.data = gate.template("rev", "integrated", self.run)
        self.data.update(dict.fromkeys(gate.ATTESTATIONS, True), operator="test", device="8086:abcd",
                         gpu_class_confirmed=True, av_drift_ms=30, reference="ref", major_regressions=0)
        for mode in ("1080p", "4k"):
            self.data[mode].update(fps=60, reference_fps=60, reference_input_p95_ms=30, input_p95_ms=30)

    def test_sources_must_match_the_build(self):
        stamp = self.root / "build.json"
        stamp.write_text(json.dumps({"sources": "old"}))
        with patch.object(candidate, "STAMP", stamp), patch.object(
                candidate, "installed", return_value={"sources": "edited"}):
            with self.assertRaisesRegex(ValueError, "Compilation"):
                candidate.identity()

    def test_installed_programs_and_pending_edits_are_independent(self):
        stamp = self.root / "build.json"
        programs = {}
        for name in candidate.PROGRAMS:
            path = self.root / name
            path.write_bytes(name.encode())
            programs[name] = candidate.digest(path)
        stamp.write_text(json.dumps({"programs": programs, "sources": "old"}))
        with patch.object(candidate, "STAMP", stamp), patch.object(candidate, "sources") as sources:
            sources.return_value = "edited"
            result = candidate.compare_installed(self.root)
            self.assertTrue(all(result["programs_match_build"].values()))
            self.assertFalse(result["sources_match_build"])
            (self.root / "genez-servo").write_bytes(b"other")
            (self.root / "genez-inspect").unlink()
            sources.return_value = "old"
            result = candidate.compare_installed(self.root)
            self.assertTrue(result["sources_match_build"])
            self.assertEqual(result["programs_match_build"],
                             {"genez": True, "genez-inspect": False, "genez-servo": False})
            stamp.write_text("{}")
            with self.assertRaises(ValueError):
                candidate.compare_installed(self.root)

    def test_incomplete_or_unbound_regressions_never_count(self):
        checks = {name: dict(ok=True, code=0, sha256="test", passed=1)
                  for name in expected_checks("regression")}
        files = {name+".log": check["sha256"] for name, check in checks.items()}
        files.update({"transform.json": "a", "pipeline.json": "b"})
        checks["ignored"]["passed"] = 27
        checks["optimized"]["passed"] = 4
        checks["secret-service"].update(passed=3, tool_sha256="a"*64)
        validate_checks("regression", checks, files)
        with self.assertRaises(ValueError):
            invalid = checks["secret-service"] | {"tool_sha256": "missing"}
            validate_checks("regression", checks | {"secret-service": invalid}, files)
        with self.assertRaises(ValueError):
            validate_checks("regression", checks, files | {"cors-23.log": "altered"})
        for key in ("cors-30", "ignored", "optimized", "secret-service"):
            smaller = checks | {key: checks[key] | {"passed": checks[key]["passed"]-1}}
            with self.assertRaises(ValueError):
                validate_checks("regression", smaller, files)
        del checks["clippy-production"]
        with self.assertRaises(ValueError):
            validate_checks("regression", checks, files)

    def test_missing_qualification_is_blocked(self):
        self.assertEqual(set(gate.aggregate(self.root, "rev")), set(gate.REQUIRED))

    def test_hardware_rejects_mismatches_and_regressions(self):
        gate.hardware(self.data, "rev", "integrated", self.run)
        for change in (dict(build="old"), dict(major_regressions=1), dict(run="other"),
                       dict(av_drift_ms=81), dict(audible=False), dict(screen=1),
                       dict(device="8086:0000"), dict(gpu_class_confirmed=False)):
            with self.assertRaises(ValueError):
                gate.hardware(self.data | change, "rev", "integrated", self.run)
        for value in (float("nan"), -1, 40, True):
            self.data["4k"]["input_p95_ms"] = value
            with self.assertRaises(ValueError):
                gate.hardware(self.data, "rev", "integrated", self.run)

    def test_independent_review_is_required(self):
        data = gate.template("rev")
        data.update(dict.fromkeys(gate.REVIEW, True), operator="test", major_regressions=0,
                    high=0, critical=0)
        gate.review(data, "rev")
        for change in (dict(high=1), dict(critical=True), dict(independent=False), dict(operator="")):
            with self.assertRaises(ValueError):
                gate.review(data | change, "rev")

    def test_reject_short_run_stale_or_altered_artifact(self):
        name = "endurance-software"
        folder = self.root / (name+"-123")
        folder.mkdir()
        artifact = folder / "samples.jsonl"
        artifact.write_text("test")
        obj = dict(run=folder.name, schema=1, build="rev", action=name, status="PASS",
                              target=dict(os="ubuntu", version="26.04", arch="x86_64"),
                              files={artifact.name: gate.digest(artifact)}, seconds=300, cycles=1)

        def publish():
            for path in (self.root / (name+".json"), folder / "report.json"):
                path.write_text(json.dumps(obj))

        publish()
        with self.assertRaises(ValueError):
            gate.load_report(self.root, name, "rev")
        obj.update(seconds=86400, cycles=288)
        publish()
        with self.assertRaises(ValueError):
            gate.load_report(self.root, name, "rev")
        with patch.object(bench, "DAY", 300):
            artifact.write_text("".join(json.dumps(sample(t))+"\n" for t in range(5, 301, 5)))
            obj.update(bench.replay(artifact, "software"), files={artifact.name: gate.digest(artifact)})
            publish()
            gate.load_report(self.root, name, "rev")
            with self.assertRaises(ValueError):
                gate.load_report(self.root, name, "other")
            obj["peaks"]["rss_kib"] -= 1
            publish()
            with self.assertRaisesRegex(ValueError, "résumé"):
                gate.load_report(self.root, name, "rev")
            artifact.write_text("changed")
            with self.assertRaisesRegex(ValueError, "modifiée"):
                gate.load_report(self.root, name, "rev")


if __name__ == "__main__":
    unittest.main()
