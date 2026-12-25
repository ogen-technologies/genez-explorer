#!/usr/bin/env python3
"""Short local graphics comparison. Requires Pillow. No profiles or remote assets."""
import argparse
import base64
import io
import json
import os
from pathlib import Path
import random
import secrets
import time
import signal
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PHASES = ("idle", "move", "zoom", "combined")
TARGET_HZ = 144
TARGET_PX = [3440, 1440]


def measurements(samples):
    """Keep compositor feedback separate from JavaScript and swap rates."""
    phases = {}
    for row in samples:
        phase = row["phase"]
        if phase not in PHASES:
            continue
        if phase in phases or row["elapsed_ms"] <= 0:
            raise ValueError("Phase dupliquée ou durée invalide")
        stages = row["stages"]

        def rate(stage):
            if stage in stages:
                return round(stages[stage]["n"] * 1000 / row["elapsed_ms"], 2)

        def p95(stage):
            if stage in stages:
                return round(stages[stage]["p95_us"] / 1000, 3)

        reasons = []
        if row["failure"] or not row["sandboxed"]:
            reasons.append("worker")
        # The content viewport is smaller than the output with tabs visible.
        # Always check the physical mode independently from Servo's target.
        monitor = row.get("monitor") or {}
        viewport = row["size"]
        physical = monitor.get("size", viewport)
        mode = monitor.get("mode_millihertz")
        correct_mode = (mode is None or abs(mode - TARGET_HZ * 1000) < 500)
        if (physical != TARGET_PX or row["refresh_hz"] != TARGET_HZ or not correct_mode
                or not viewport or (not row.get("chrome") and viewport != TARGET_PX)):
            reasons.append("display")
        if row["lost"]:
            reasons.append("lost_samples")
        interval = stages.get("PresentationInterval", {})
        refresh = interval.get("refresh", {})
        if "Presented" not in stages or "PresentationInterval" not in stages:
            reasons.append("missing_wayland_feedback")
        # Allow one asynchronous feedback event at a phase boundary. Keep
        # the raw rate, including fractions, separate from this pass criterion.
        elif (stages["Presented"]["n"] + 1 < TARGET_HZ * row["elapsed_ms"] / 1000
              or refresh.get("estimated_missed", 0)
              or p95("PresentationInterval") > 1.05 * 1000 / TARGET_HZ):
            reasons.append("cadence")
        if stages.get("CompositorDiscarded", {}).get("n", 0):
            reasons.append("discarded")
        if phase in ("move", "combined"):
            if "InputToNextSwap" not in stages:
                reasons.append("missing_input")
            elif p95("InputToNextSwap") > 25:
                reasons.append("input_to_swap")
        phases[phase] = {
            "target_hz": TARGET_HZ,
            "budget_ms": round(1000 / TARGET_HZ, 3),
            "swaps_per_s": rate("AfterSwap"),
            "presented_per_s": rate("Presented"),
            "estimated_missed_refreshes": refresh.get("estimated_missed"),
            "longest_single_refresh_run": refresh.get("longest_run"),
            "single_refresh_percent": (
                round(100 * refresh["single"] / interval["n"], 3)
                if refresh and interval.get("n") else None),
            "interval_p95_ms": p95("PresentationInterval"),
            "input_to_swap_p95_ms": p95("InputToNextSwap"),
            "acquire_p95_ms": p95("Fence"),
            "readback_bytes": stages.get("Readback", {}).get("bytes", 0),
            "discarded": stages.get("CompositorDiscarded", {}).get("n", 0),
            "lost": row["lost"], "limits": reasons,
        }
    return phases


def textures():
    from PIL import Image, ImageDraw

    rng = random.Random(144)
    for n in range(11):
        image = Image.new("RGBA", (2912, 1632), "#101a38" if n == 0 else (0, 0, 0, 0))
        draw = ImageDraw.Draw(image)
        if n == 10:
            image = Image.new("RGBA", (276, 245))
            ImageDraw.Draw(image).ellipse((20, 10, 250, 235), outline="#9efcf9", width=16)
        elif n in (3, 4, 5):
            r = 270 + (n - 3) * 114
            for angle in range(0, 360, 12):
                draw.arc((1456-r, 816-r, 1456+r, 816+r), angle, angle+8,
                         fill=(126, 234, 239, 154), width=4+n)
        else:
            for i in range(760):
                x, y = rng.randrange(2912), rng.randrange(1632)
                r = rng.randrange(1, 5)
                draw.ellipse((x-r, y-r, x+r, y+r), (104, 170+n*7, 248, rng.randrange(32, 180)))
            if n in (1, 6, 9):
                ridge = [(x, rng.randrange(960, 1220)+n*34) for x in range(0, 2999, 70)]
                draw.polygon(ridge+[(2912, 1632), (0, 1632)], (13, 30+n, 74+n*4, 196))
        with io.BytesIO() as data:
            image.save(data, format="PNG", compress_level=2)
            yield data.getvalue()


def pixel_marker():
    """A real PNG over an opaque background. Remove it before measurements."""
    from PIL import Image

    image = Image.new("RGBA", (96, 16))
    for i, color in enumerate(((255, 128, 64, 0), (224, 64, 32, 128), (0, 192, 240, 255))):
        image.paste(color, (i * 32, 0, (i + 1) * 32, 16))
    png = io.BytesIO()
    image.save(png, format="PNG")
    data = base64.b64encode(png.getvalue()).decode("ascii")
    return ('<img id="marker" style="position:fixed;z-index:10;left:20%;width:60%;'
            'top:45%;height:10%;min-width:0;min-height:0;background:#204060" '
            f'src="data:image/png;base64,{data}">')


def fixture(seconds, native, check_pixels=False):
    token = secrets.token_hex(16)
    page = Path(__file__).with_name("parallax_fixture.html").read_text()
    page = (page.replace("__TOKEN__", token).replace("__SECONDS__", str(seconds))
            .replace("__NATIVE__", json.dumps(native)))
    page = page.replace("<!--CHECK_MARKER-->", pixel_marker() if check_pixels else "")
    assets = {f"/layer/{i}": data for i, data in enumerate(textures())}
    result = {}
    finished = threading.Event()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def setup(self):
            super().setup()
            self.connection.settimeout(4)

        def do_GET(self):
            data = page.encode() if self.path == "/scene" else assets.get(self.path)
            if data is None or self.headers.get("Host") != self.server.origin:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8" if self.path == "/scene" else "image/png")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_POST(self):
            length = self.headers.get("Content-Length", "")
            if (self.path != "/report/"+token or self.headers.get("Host") != self.server.origin
                    or not length.isdecimal() or len(length) > 4 or int(length) > 2048):
                self.send_error(400)
                return
            try:
                report = json.loads(self.rfile.read(int(length)))
                if tuple(r["phase"] for r in report["results"]) != PHASES:
                    raise ValueError()
                result.update(report)
            except (TypeError, KeyError, ValueError):
                self.send_error(400)
                return
            self.send_response(204)
            self.end_headers()
            finished.set()

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.origin = f"127.0.0.1:{server.server_port}"
    return server, result, finished


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("browser", choices=("genez", "brave", "firefox"))
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--chrome", action="store_true",
                        help="Exercise the normal Genez toolbar and tabs around the scene")
    parser.add_argument("--check-pixels", action="store_true",
                        help="Check transparent, translucent and opaque pixels once during warmup")
    parser.add_argument("--seconds", type=int, default=5, choices=range(2, 31))
    args = parser.parse_args()
    native = args.browser == "genez"
    if args.chrome and not native:
        parser.error("--chrome requires the native Genez benchmark")
    if args.check_pixels and (not native or args.chrome):
        parser.error("--check-pixels requires the full-screen native scene")
    server, report, finished = fixture(args.seconds, native, args.check_pixels)
    exe = str(args.binary.absolute() if args.binary else args.browser)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    env = os.environ.copy()
    samples = []
    timeout = args.seconds * 4 + 39
    # Snap browsers cannot see a host /tmp directory.
    with server, tempfile.TemporaryDirectory(prefix="genez-bench-", dir=None if native else Path.home()) as profile:
        url = f"http://{server.origin}/scene"
        if native:
            # Keep any per-process font aliases inside the disposable directory
            # even when the graphics driver terminates the trial early.
            env.update(GENEZ_QUALIFICATION="1", GENEZ_RENDER_TRACE="1", TMPDIR=profile,
                       GENEZ_PARALLAX_PIXELS="1" if args.check_pixels else "0",
                       GENEZ_PARALLAX_CHROME="1" if args.chrome else "0")
            cmd = [exe, "--parallax-local", str(server.server_port), str(args.seconds)]
        elif args.browser == "brave":
            cmd = [exe, "--user-data-dir="+profile, "--no-first-run", "--no-default-browser-check",
                   "--disable-background-networking", "--kiosk", url]
        else:
            cmd = [exe, "--no-remote", "--profile", profile, "--kiosk", url]
        thread.start()
        try:
            with subprocess.Popen(cmd, env=env, stdout=subprocess.PIPE if native else subprocess.DEVNULL,
                                  text=True, start_new_session=True) as child:
                try:
                    if native:
                        data, _ = child.communicate(timeout=timeout)
                        samples = [json.loads(line) for line in data.splitlines() if line.startswith("{")]
                    else:
                        for _ in range(timeout):
                            if finished.wait(1) or child.poll() is not None:
                                break
                finally:
                    if child.poll() is None:
                        child.terminate()
                        try:
                            child.wait(timeout=6)
                        except subprocess.TimeoutExpired:
                            child.kill()
                            child.wait()
                    if not native:
                        # Some Snap launchers exit before the browser helpers.
                        # Wait for the isolated process group before removing its profile.
                        for _ in range(50):
                            try:
                                os.killpg(child.pid, 0)
                            except ProcessLookupError:
                                break
                            time.sleep(.05)
                        else:
                            try:
                                os.killpg(child.pid, signal.SIGTERM)
                            except ProcessLookupError:
                                pass
                        time.sleep(.4)
        finally:
            server.shutdown()
    phases = measurements(samples)
    print(json.dumps({"browser": args.browser, "raf": report, "host": samples,
                      "measurements": phases}, ensure_ascii=False))
    if not finished.is_set() or (native and (child.returncode or tuple(phases) != PHASES
                                             or bool(samples[-1].get("chrome")) != args.chrome
                                             or (args.check_pixels and samples[-1].get("pixels_verified") is not True)
                                             or not samples[-1]["complete"]
                                             or any(row["failure"] for row in samples))):
        raise SystemExit("Scène incomplète")


if __name__ == "__main__":
    main()
