#!/usr/bin/env python3
"""Check bounded favicon events and the default icon using in-memory URLs."""
import argparse
import base64
import threading
import time
from pathlib import Path

from delta_smoke import evaluate
from render_bench import Worker
from standard_network_smoke import FixtureHandler, FixtureServer, ROOT, Worker as NativeWorker


def check(worker):
    origin = "https://icons.test"
    svg = ('<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64">'
           '<rect width="64" height="64" fill="{}"/></svg>')
    worker.send("open", tab=1, url=origin + "/sub/page", width=400, height=200,
                html='<!doctype html><base href="https://other.test/"><p>Icons</p>',
                resources=[dict(url="/favicon.ico", content_type="image/svg+xml",
                                body=svg.format("#ff0000")),
                           dict(url="/second.svg", content_type="image/svg+xml",
                                body=svg.format("#00ff00"))])

    def expect(color):
        event = worker.wait(lambda e: e["event"] == "favicon", timeout=8)[0]
        assert event["tab"] == 1 and event["origin"] == origin
        rgba = base64.b64decode(event["rgba"], validate=True)
        assert len(rgba) == 4096 and rgba[2048:2052] == bytes(color), rgba[2048:2052]

    expect((255, 0, 0, 255))
    evaluate(worker, """let icon = document.createElement('link');
        icon.href='https://icons.test/second.svg';document.head.appendChild(icon);
        icon.rel='shortcut icon';true""")
    expect((0, 255, 0, 255))
    print("PASS fallback URL, cross-origin base, dynamic rel, RGBA and origin")


class IconHandler(FixtureHandler):
    def do_GET(self):
        self.server.record(self)
        if self.path == "/favicon.ico":
            path = "engines/genez-servo/vendor/servo-net-traits/tests/parsable_mime/image/x-icon/test.ico"
            self.reply((ROOT / path).read_bytes(), "image/x-icon")
        elif self.path == "/icon.png":
            self.reply((ROOT / "apps/genez-desktop/assets/brand/icon-black.png").read_bytes(),
                       "image/png")
        elif self.path == "/blocked":
            self.reply("<!doctype html><p>Restricted</p>",
                       headers=[("Content-Security-Policy", "img-src 'none'")])
        elif self.path == "/explicit":
            self.reply('<!doctype html><link rel="icon" href="/icon.png"><p>Explicit</p>')
        else:
            self.reply("<!doctype html><p>Fallback</p>")


def check_native(binary):
    for page, expected in [("/blocked", None), ("/fallback", "/favicon.ico"),
                           ("/explicit", "/icon.png")]:
        with FixtureServer(IconHandler) as server:
            threading.Thread(target=server.serve_forever, kwargs={"poll_interval": .05},
                             daemon=True).start()
            worker = NativeWorker(binary)
            try:
                worker.wait(lambda e: e["event"] == "ready")
                worker.command("open", url=server.origin + page, native_navigation=True,
                               width=640, height=380)
                if expected:
                    event = worker.wait(lambda e: e["event"] == "favicon")
                    rgba = base64.b64decode(event["rgba"], validate=True)
                    assert event["origin"] == server.origin
                    assert len(rgba) == 4096 and any(rgba[3::4])
                else:
                    worker.wait(lambda e: e["event"] == "load" and e["status"] == "Complete")
                    time.sleep(.5)
                for path in ("/favicon.ico", "/icon.png"):
                    assert len(server.requests(path)) == int(path == expected), (page, path)
            finally:
                worker.close()
                server.shutdown()
    print("PASS native PNG and ICO, one fetch, img-src respected")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--native", action="store_true", help="Also serve real icons on loopback")
    args = parser.parse_args()
    engine = Worker(args.binary.resolve(), "delta", "software")
    try:
        check(engine)
    finally:
        engine.close()
    if args.native:
        check_native(args.binary.resolve())
