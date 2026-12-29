"""Bounded local HTTP fixtures and real, sandboxed genez-inspect captures."""

from contextlib import contextmanager
import json
from pathlib import Path
import subprocess
import tempfile
import threading
import time

from delta_smoke import evaluate
from render_bench import Worker, png_top_left

from standard_network_smoke import FixtureHandler, FixtureServer


class Pages(FixtureHandler):
    def do_GET(self):
        page = self.server.pages.get(self.path)
        if page is None:
            self.reply(b"", status=404)
        else:
            self.reply(page)


@contextmanager
def serve(pages=None, handler=Pages):
    try:
        server = FixtureServer(handler)
    except PermissionError:
        print("SKIP loopback sockets are unavailable")
        raise SystemExit(77)
    with server:
        server.pages = pages or {}
        thread = threading.Thread(target=server.serve_forever, args=(.05,), daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def inspect_png(binary, url, size, delay=500, *, protection=None):
    diagnostics = subprocess.run([binary, "--diagnostics"], check=True, capture_output=True, timeout=20)
    report = json.loads(diagnostics.stdout)
    assert report["production"] and report["protection"] == "Active" and report["navigation"], report
    with tempfile.TemporaryDirectory() as folder:
        target = Path(folder) / "render.png"
        mode = ["--protection", protection] if protection else []
        subprocess.run([binary, "--servo", *mode, "--size", "%dx%d" % size, "--wait-ms", str(delay),
                        "--render-png", target, url], check=True, timeout=55)
        return target.read_bytes()


def check_load(binary, production, url, size, delay):
    """Wait for a script's completion marker with or without direct worker IPC."""
    if production:
        status = png_top_left(inspect_png(binary, url, size, delay))
        assert status == [32, 149, 92, 255], status
        return
    worker = Worker(binary, "raw", "software")
    try:
        worker.send("open", tab=1, url=url, native_navigation=True, width=size[0], height=size[1])
        worker.wait(lambda e: e["event"] == "load" and e["status"] == "Complete")
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline:
            result = evaluate(worker, "window.result")["value"].get("String")
            if result != "waiting":
                break
            time.sleep(.08)
        assert result == "ready", result
    finally:
        worker.close()
