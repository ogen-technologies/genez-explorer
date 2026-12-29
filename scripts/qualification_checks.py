"""Opt-in verification steps. None of these commands starts the endurance scenario."""
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import time

from browser_release import WORKSPACE as ROOT, LOCKS, digest
from candidate import TOOLS, LIBS

from prepare_browser import MOZ, MOZ_HASH

ENGINE = ROOT / "engines/genez-servo"
HOST = ["sh", "scripts/dev-local.sh"]
SERVO = ["sh", "engines/genez-servo/dev-local.sh"]
PYTHON = [sys.executable, "-B"]
NAMES = ("browser", "servo", "cypher")
FOCUS = ["confinement_blocks", "production_needs_both", "pcm_is_playback",
         "only_a_confirmed", "tokens_distinguish", "pressure_drains", "pressure_never_evicts",
         "input_is_bound", "monitors_sum", "production_worker_follows",
         "a_late_inheritable_file_is_filtered_even_without_ipc", "audit_bursts_never_displace",
         "exiting_supervisor_terminates_only_its_worker", "reparenting_before_signal_setup_prevents_exec",
         "idle_navigation_threads_do_not_keep_the_page_runtime_alive"]
CORS = "native_cors_preflight_and_credentials_modes_enforce_server_headers"


FUNCTIONAL_TESTS = 27
KEYRING_TEST = "local_vault::tests::isolated_secret_service_roundtrip"
KEYRING_RUNS = 3  # Harness plus the create and reopen subprocesses.
BENCHMARKS = ("benchmark_raw_reader_frame_pool", "presentation_microbenchmark",
              "frame_upload_microbenchmark", "render_pipeline_benchmark")
CAPTURES = {"GENEZ_TEST_HTML_FIXTURE": "encoding.html",
            "GENEZ_TEST_HEADERS_FIXTURE": "encoding.headers"}


def expected_checks(action):
    if action == "audit":
        return {"advisories", "mozjs", "native-mse", "engine-patches", "host-patches",
                "cargo-audit", "cargo-deny", *(prefix + name for name in NAMES
                                              for prefix in ("audit-", "deny-"))}
    return {"ignored", "optimized", "secret-service", "contracts", "test-host", "test-cypher", "servo-runtime",
            "native-demo", "worker-exit", "worker", "servo-contracts", "servo-media", "clippy-servo",
            "clippy-host", "clippy-production", "clippy-cypher", "assets", "smoke", "images", "transform",
            *("fmt-"+name for name in NAMES), *(f"cors-{n:02}" for n in range(1, 31)),
            *(p.stem for p in (ENGINE / "tests").glob("*_smoke.py"))}


def validate_checks(action, checks, files):
    expected = expected_checks(action)
    if not expected <= checks.keys() or not all(v["ok"] is True for v in checks.values()):
        raise ValueError("Contrôles incomplets")
    for key in expected - {"mozjs", "advisories"}:
        if checks[key]["code"] != 0 or files[key + ".log"] != checks[key]["sha256"]:
            raise ValueError(f"Journal absent ou différent des résultats pour {key}")
    if action == "regression":
        if (checks["secret-service"]["passed"] != KEYRING_RUNS
                or not re.fullmatch(r"[a-f0-9]{64}", checks["secret-service"]["tool_sha256"])
                or checks["ignored"]["passed"] < FUNCTIONAL_TESTS or checks["optimized"]["passed"] < len(BENCHMARKS)
                or any(checks[f"cors-{n:02}"]["passed"] != 1 for n in range(1, 31))
                or "pipeline.json" not in files or "transform.json" not in files):
            raise ValueError("Série de régression incomplète")
    elif not 0 <= time.time()-checks["advisories"]["timestamp"] <= 7*86400:
        raise ValueError("Actualiser la base et l’audit")


class Checks:
    def __init__(self, path):
        self.path = path
        self.entries = {}
        self.env = {key: value for key, value in os.environ.items()
                    if not key.startswith("GENEZ_") or key in CAPTURES}
        self.env.update(PYTHONOPTIMIZE="0", PATH=f"{TOOLS}/rust/bin:{TOOLS}/audit-bin:{os.environ['PATH']}",
                        CARGO_HOME=str(TOOLS / "cargo-home"), CARGO_NET_OFFLINE="true",
                        CARGO_BUILD_JOBS=os.getenv("GENEZ_BUILD_JOBS", "2"))

    def step(self, name, args, *, env=None, tests=0, timeout=600):
        log = self.path / f"{name}.log"
        print(name, flush=True)
        started = time.monotonic()
        result = self.entries[name] = {"ok": False}
        with log.open("xb") as out:
            try:
                proc = subprocess.Popen(args, cwd=ROOT, env=self.env | (env or {}),
                                        start_new_session=True, stdout=out, stderr=out)
                try:
                    code = proc.wait(timeout)
                except BaseException:
                    try:
                        os.killpg(proc.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    proc.wait()
                    raise
                result.update(code=code, ok=code == 0)
            except (OSError, subprocess.TimeoutExpired) as exc:
                result["error"] = type(exc).__name__
        result["elapsed"] = round(time.monotonic() - started, 2)
        result["sha256"] = digest(log)
        if tests:
            found = sum(map(int, re.findall(rb"test result: ok\. (\d+) passed", log.read_bytes())))
            result.update(passed=found, ok=result["ok"] and found >= tests)
        return result["ok"]

    def targeted(self):
        self.step("host", HOST + ["test", "--offline", "--locked", "-p", "genez-sandbox",
                  "-p", "genez-worker", "-p", "genez-gpu", "-p", "genez-application",
                  "-p", "genez-infrastructure",
                  "--lib", "--", *FOCUS], tests=len(FOCUS))
        self.step("media", SERVO + ["test-runtime", "-p", "genez-media-gstreamer", "--lib",
                  "--", "anonymous_spool"], tests=1)
        self.step("qualification", PYTHON + ["scripts/test_qualification.py"])

    def regression(self, binary):
        # Do not let Cargo replace the optimized launch files with development workers.
        dev = TOOLS / "qualification-tests"
        worker = dev / "engine/debug/genez-servo"
        self.env.update(CARGO_TARGET_DIR=str(dev / "host"),
                        GENEZ_SERVO_TARGET_DIR=str(dev / "engine"),
                        GENEZ_SERVO_LIBRARY_PATH=str(LIBS), GENEZ_SERVO_EXECUTABLE=str(worker),
                        GENEZ_AUDIO_SINK="fakesink", GENEZ_SERVO_RENDERER="software",
                        CARGO_PROFILE_DEV_DEBUG="0")
        self.step("contracts", PYTHON + ["-m", "unittest", "discover", "-s", "scripts"])
        self.step("assets", PYTHON + ["scripts/verify-design-system.py"])
        for name, lock in zip(NAMES, LOCKS):
            manifest = str(Path(lock).with_suffix(".toml"))
            self.step("fmt-"+name, HOST + ["fmt", "--manifest-path", manifest, "--all", "--check"])
        for name, manifest in (("host", "Cargo.toml"), ("cypher", "gen-cypher/Cargo.toml")):
            flags = ["--manifest-path", manifest, "--workspace", "--locked", "--offline"]
            self.step("test-"+name, HOST + ["test", "--no-fail-fast", *flags], tests=1, timeout=3600)
            self.step("clippy-"+name, HOST + ["clippy", *flags, "--all-targets", "--",
                                              "-D", "warnings"], timeout=1800)
        self.step("clippy-production", HOST + ["clippy", "--workspace", "--all-targets", "--locked",
                  "--offline", "--features", "production", "--", "-D", "warnings"], timeout=1800)
        # Exercise two private D-Bus sessions. The optional unpacked client is
        # confined to this test process and never selects a runtime provider.
        tool = Path(os.environ.get("GENEZ_TEST_SECRET_TOOL", "/usr/bin/secret-tool")).resolve()
        if self.step("secret-service", HOST + ["test", "--offline", "--locked",
                     "-p", "genez-infrastructure", "--lib", "--", "--ignored", "--exact", KEYRING_TEST],
                     env={"GENEZ_TEST_SECRET_TOOL": str(tool)}, tests=KEYRING_RUNS, timeout=120):
            self.entries["secret-service"]["tool_sha256"] = digest(tool)
        self.step("servo-contracts", SERVO + ["test"], tests=1)
        self.step("servo-runtime", SERVO + ["test-runtime", "--workspace"], tests=1, timeout=5400)
        self.step("servo-media", SERVO + ["test-runtime", "-p", "genez-media-gstreamer"],
                  tests=1, timeout=1800)
        self.step("clippy-servo", SERVO + ["clippy", "--all-targets", "--features", "production",
                                           "--", "-D", "warnings"], timeout=1800)
        if not self.step("worker", SERVO + ["build", "--bin", "genez-servo"], timeout=5400):
            return
        for key, name in CAPTURES.items():
            self.env.setdefault(key, str(TOOLS / "qualification-fixtures" / name))
        confined = {"GENEZ_SANDBOX": "1"}
        ignored = ["--", "--ignored", "--test-threads=1"]
        # These four CPU measurements require optimizations, unlike the functional tests.
        skips = [flag for bench in BENCHMARKS for flag in ("--skip", bench)]
        self.step("ignored", HOST + ["test", "--offline", "--locked", "--workspace", "--no-fail-fast",
                  *ignored, "--skip", KEYRING_TEST, *skips], env=confined, tests=FUNCTIONAL_TESTS, timeout=1800)
        # --lib and --bin compile test harnesses into deps/. Never run an install here.
        self.step("optimized", HOST + ["test", "--offline", "--locked", "--profile", "browser",
                  "-p", "genez-infrastructure", "-p", "genez-desktop", "--lib", "--bin", "genez",
                  *ignored, *BENCHMARKS], env={**confined, "CARGO_TARGET_DIR": str(ROOT / "target"),
                  "GENEZ_PIPELINE_BENCH_JSON": str(self.path / "pipeline.json")},
                  tests=len(BENCHMARKS), timeout=1800)
        for i in range(30):
            self.step(f"cors-{i+1:02}", HOST + ["test", "--offline", "--locked", "-p", "genez-cli",
                      "--test", "servo_browser", *ignored, "--exact", CORS],
                      tests=1, env=confined, timeout=90)
        self.step("native-demo", [binary, "--servo", "--smoke-test"], timeout=120)
        self.step("worker-exit", PYTHON + ["scripts/check_worker_exit.py", binary.with_name("genez-inspect")],
                  timeout=90)
        raw = {"LD_LIBRARY_PATH": str(LIBS)}
        self.step("smoke", PYTHON + [ENGINE / "smoke.py", worker, self.path / "standards.png"], env=raw)
        self.step("images", PYTHON + [ENGINE / "image_smoke.py", worker], env=raw)
        for script in sorted((ENGINE / "tests").glob("*_smoke.py")):
            name = script.stem
            args = [] if name == "mse_pipeline_smoke" else [worker]
            if name in ("delta_smoke", "mse_smoke", "mse_pipeline_smoke", "mse_lifecycle_smoke",
                        "mse_playback_lifecycle_smoke"):
                args.extend(["--output", self.path / (name + ".json")])
            if name == "text_controls_smoke":
                args.extend(["--output", self.path / "text-controls"])
            if name == "broker_smoke":
                args.append(self.path / "broker.png")
            if name == "identity_smoke":
                args.append("--http")
            self.step(name, PYTHON + [script, *args], env=raw)
        # Historical capture from before the 2026 rendering changes, using the
        # Ubuntu 26.04 software stack. Never generate a baseline from the candidate.
        baseline = TOOLS / "validation/render-2026/transforms/before/manifest.json"
        if digest(baseline) != "4f4029542eb37a2e83a0120b1be85dc25a7369f57bb7ddf1d92a12536a2b0e87":
            raise ValueError("Référence des transformations différente")
        self.step("transform", PYTHON + [ENGINE / "tests/image_transform_regression.py",
                  "--baseline", baseline, "--after", worker, "--pointer",
                  "--output", self.path / "transform.json"], env=raw)

    def audit(self, db):
        self.entries["mozjs"] = {"ok": MOZ.is_file() and digest(MOZ) == MOZ_HASH}
        self.step("engine-patches", PYTHON + [ENGINE / "vendor_patch.py", "--check"])
        self.step("host-patches", PYTHON + [ENGINE / "vendor_patch.py", "--check", "--host"])
        self.step("native-mse", PYTHON + [ENGINE / "media-backend/native-mse/verify-source.py"])
        self.step("cargo-audit", ["cargo", "audit", "--version"])
        self.step("cargo-deny", ["cargo", "deny", "--version"])
        database = self.entries["advisories"] = {"ok": False}
        if (db / ".git").is_dir():
            commit, timestamp = subprocess.check_output(
                ["git", "-C", db, "log", "-1", "--format=%H %ct"], text=True).split()
            clean = not subprocess.check_output(["git", "-C", db, "status", "--porcelain"])
            database.update(commit=commit, timestamp=int(timestamp),
                            ok=clean and 0 <= time.time()-int(timestamp) <= 7*86400)
        for name, lock in zip(NAMES, LOCKS):
            manifest = str(Path(lock).with_suffix(".toml"))
            if self.step("audit-"+name, ["cargo", "audit", "--db", db, "--no-fetch", "--json",
                                        "--deny", "unsound", "--deny", "yanked", "--file", lock]):
                entry = self.entries["audit-"+name]
                report = json.loads((self.path / f"audit-{name}.log").read_text())
                entry.update(ok=report["vulnerabilities"]["count"] == 0 and
                             report["database"]["advisory-count"] > 0 and not report["settings"]["ignore"],
                             warnings={k: len(v) for k, v in report["warnings"].items()})
            self.step("deny-"+name, ["cargo", "deny", "--manifest-path", manifest, "--config",
                      "deny.toml", "--workspace", "--frozen", "check", "--hide-inclusion-graph",
                      "bans", "licenses", "sources"])
