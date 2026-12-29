#!/usr/bin/env python3
"""Exercise the Standard worker against real, bounded localhost HTTP servers.

Usage (from the workspace):
    python3 engines/genez-servo/tests/standard_network_smoke.py [genez-servo]

No HTTP broker or mocked fetch implementation is supplied. This checks native
POST, cookies, storage/history, cross-origin resources/frames, CORS, server CSP,
opaque sandbox origins and a minimal WebSocket echo. Exit 77 means the execution
environment denied local sockets; it never means these network checks passed.
"""

import argparse
import base64
from collections import deque
from contextlib import ExitStack
import hashlib
from http.cookies import SimpleCookie
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import socket
import struct
import subprocess
import sys
import threading
import time
from urllib.parse import parse_qs, urlsplit


MAX_BODY = 16 * 1024
TIMEOUT = 15
ROOT = Path(__file__).resolve().parents[3]


class FixtureServer(ThreadingHTTPServer):
    daemon_threads = True
    block_on_close = False
    allow_reuse_address = False

    def __init__(self, handler=None):
        super().__init__(("127.0.0.1", 0), handler or FixtureHandler)
        self.records = deque(maxlen=256)
        self.record_lock = threading.Lock()
        self.download_started = threading.Event()
        self.finish_download = threading.Event()
        self.primary = self
        self.secondary = None

    @property
    def origin(self):
        return f"http://127.0.0.1:{self.server_port}"

    @property
    def cross_origin(self):
        return f"http://localhost:{self.server_port}"

    def record(self, handler, body=b""):
        with self.record_lock:
            self.records.append({
                "method": handler.command,
                "path": urlsplit(handler.path).path,
                "body": body,
                "cookie": handler.headers.get("Cookie", ""),
                "origin": handler.headers.get("Origin"),
                "content_type": handler.headers.get("Content-Type", ""),
            })

    def requests(self, path, method=None):
        with self.record_lock:
            return [entry.copy() for entry in self.records
                    if entry["path"] == path and (method is None or entry["method"] == method)]


class FixtureHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        # Test diagnostics must not accidentally log cookies or submitted data.
        pass

    def handle(self):
        self.request.settimeout(5)
        try:
            super().handle()
        except (BrokenPipeError, ConnectionResetError, TimeoutError):
            pass

    def reply(self, content, mime="text/html; charset=utf-8", headers=(), status=200):
        body = content.encode("utf-8") if isinstance(content, str) else content
        self.send_response(status)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        for name, value in headers:
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        path = urlsplit(self.path).path
        self.server.record(self)
        cross = self.server.primary.secondary.cross_origin
        if path == "/start":
            revision = len(self.server.requests("/start", "GET"))
            self.reply("""<!doctype html><meta charset=utf-8><title>Standard start</title>
              <script>window.documentRevision=REVISION;window.frameReady=false;window.addEventListener('message',e=>{
                if(e.origin===CROSS && e.data==='frame-ready') window.frameReady=true;
              });</script>
              <script src="CROSS/asset.js"></script>
              <link rel=stylesheet href="CROSS/asset.css">
              <p id=styled>Native resources</p><iframe src="CROSS/frame"></iframe>
              <form id=post method=post action=/posted accept-charset=utf-8>
                <input name=q value="café ⚡"><button name=source value=Genez>Send</button>
              </form>""".replace("REVISION", str(revision)).replace("CROSS", json.dumps(cross), 1).replace("CROSS", cross),
                headers=[("Set-Cookie", "http_only=1; HttpOnly; Path=/; SameSite=Lax")])
        elif path == "/next":
            self.reply("<!doctype html><meta charset=utf-8><title>Standard next</title><p>Next page</p>")
        elif path == "/asset.js":
            self.reply("window.cdnLoaded=true;", "text/javascript; charset=utf-8")
        elif path == "/asset.css":
            self.reply("#styled{width:173px;color:rgb(1,2,3)}", "text/css; charset=utf-8")
        elif path == "/frame":
            self.reply("<!doctype html><script>parent.postMessage('frame-ready','*')</script>")
        elif path in ("/cors-allowed", "/cors-denied"):
            headers = [("Access-Control-Allow-Origin", self.server.primary.origin)] if path.endswith("allowed") else []
            self.reply(json.dumps({"allowed": True}), "application/json", headers)
        elif path == "/csp":
            self.reply("""<!doctype html><title>Server CSP</title><p id=status>unchanged</p>
                <script>document.querySelector('#status').textContent='CSP-BYPASS'</script>
                <script src=/evil.js></script>""",
                headers=[("Content-Security-Policy", "script-src 'none'; object-src 'none'")])
        elif path == "/meta-csp":
            self.reply("""<!doctype html><meta http-equiv=Content-Security-Policy content="script-src 'none'">
                <title>Meta CSP</title><p id=status>unchanged</p>
                <script>document.querySelector('#status').textContent='unexpected'</script>
                <script src=/evil.js></script>""")
        elif path == "/evil.js":
            self.reply("document.querySelector('#status').textContent='CSP-BYPASS';", "text/javascript")
        elif path == "/sandbox-host":
            self.reply("""<!doctype html><title>Server sandbox</title><script>
              window.sandboxResult=null;window.addEventListener('message',e=>{
                if(e.data && e.data.kind==='sandbox-ready')
                  window.sandboxResult={origin:e.origin,...e.data};
              });</script><iframe src=/sandboxed></iframe>""")
        elif path == "/sandboxed":
            self.reply("""<!doctype html><script>
              let cookie,storage;
              try{cookie=document.cookie}catch(e){cookie=e.name}
              try{localStorage.setItem('sandbox','forbidden');storage='allowed'}catch(e){storage=e.name}
              parent.postMessage({kind:'sandbox-ready',cookie,storage},'*');
              </script>""",
                headers=[("Content-Security-Policy", "sandbox allow-scripts; script-src 'unsafe-inline'")])
        elif path == "/slow-body":
            self.send_response(200)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Length", "4")
            self.end_headers()
            self.wfile.write(b"da")
            self.wfile.flush()
            self.server.download_started.set()
            self.server.finish_download.wait(5)
            self.wfile.write(b"ta")
        elif path == "/ws":
            self.websocket()
        elif path == "/favicon.ico":
            self.reply(b"", "image/x-icon", status=404)
        else:
            self.reply("Not found", "text/plain; charset=utf-8", status=404)

    def do_POST(self):
        try:
            size = int(self.headers.get("Content-Length", "0"))
        except ValueError:
            self.reply("Invalid length", "text/plain", status=400)
            return
        if not 0 <= size <= MAX_BODY or self.headers.get("Transfer-Encoding"):
            self.close_connection = True
            self.reply("Fixture body limit", "text/plain", status=413)
            return
        body = self.rfile.read(size)
        self.server.record(self, body)
        if urlsplit(self.path).path in ("/api", "/cors-api"):
            headers = [("Access-Control-Allow-Origin", self.server.primary.origin)] if urlsplit(self.path).path == "/cors-api" else []
            self.reply(json.dumps({"method": "POST", "received": json.loads(body.decode("utf-8"))}),
                       "application/json", headers)
        elif urlsplit(self.path).path == "/posted":
            self.reply("<!doctype html><meta charset=utf-8><title>Form posted</title><p>POST received</p>")
        else:
            self.reply("Not found", "text/plain", status=404)

    def do_OPTIONS(self):
        self.server.record(self)
        if urlsplit(self.path).path != "/cors-api":
            self.reply(b"", "text/plain", status=403)
            return
        self.reply(b"", "text/plain", headers=[
            ("Access-Control-Allow-Origin", self.server.primary.origin),
            ("Access-Control-Allow-Methods", "POST"),
            ("Access-Control-Allow-Headers", "Content-Type"),
        ])

    def upgrade_websocket(self, headers=()):
        key = self.headers.get("Sec-WebSocket-Key", "")
        if self.headers.get("Upgrade", "").lower() != "websocket":
            self.reply("Upgrade required", "text/plain", status=400)
            return False
        try:
            if len(base64.b64decode(key, validate=True)) != 16:
                raise ValueError("Invalid WebSocket key")
        except ValueError:
            self.reply("Invalid key", "text/plain", status=400)
            return False
        accept = base64.b64encode(hashlib.sha1(
            (key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode("ascii")
        ).digest()).decode("ascii")
        self.send_response(101)
        self.send_header("Upgrade", "websocket")
        self.send_header("Connection", "Upgrade")
        self.send_header("Sec-WebSocket-Accept", accept)
        for name, value in headers:
            self.send_header(name, value)
        self.end_headers()
        self.wfile.flush()
        self.close_connection = True
        return True

    def websocket(self):
        if not self.upgrade_websocket():
            return
        header = self.rfile.read(2)
        if len(header) != 2 or header[0] != 0x81 or not header[1] & 0x80:
            return
        length = header[1] & 0x7f
        if length == 126:
            length = struct.unpack("!H", self.rfile.read(2))[0]
        if length > 4096 or length == 127:
            return
        mask = self.rfile.read(4)
        payload = self.rfile.read(length)
        if len(mask) != 4 or len(payload) != length:
            return
        payload = bytes(value ^ mask[index % 4] for index, value in enumerate(payload))
        header = bytes([0x81, len(payload)]) if len(payload) < 126 else b"\x81\x7e" + struct.pack("!H", len(payload))
        self.wfile.write(header + payload)
        self.wfile.write(b"\x88\x02\x03\xe8")  # Normal close after one bounded echo.
        self.wfile.flush()


class EvaluationError(RuntimeError):
    pass


class Worker:
    def __init__(self, binary, *, ca_file=None):
        self.binary = binary
        environment = dict(os.environ)
        environment.pop("GENEZ_SERVO_SETTINGS", None)  # Exercise the actual Standard default.
        for name in ("http_proxy", "https_proxy", "all_proxy", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"):
            environment.pop(name, None)
        environment["NO_PROXY"] = "localhost,127.0.0.1"
        if ca_file is not None:
            environment["SSL_CERT_FILE"] = str(ca_file)
            environment.pop("SSL_CERT_DIR", None)
        environment["LIBGL_ALWAYS_SOFTWARE"] = "1"
        environment["MESA_SHADER_CACHE_DISABLE"] = "true"
        libraries = ROOT / ".tooling/servo-sysroot/usr/lib/x86_64-linux-gnu"
        if libraries.is_dir():
            environment["LD_LIBRARY_PATH"] = str(libraries) + (":" + environment["LD_LIBRARY_PATH"]
                                                               if environment.get("LD_LIBRARY_PATH") else "")
        self.process = subprocess.Popen([str(binary), "--broker-worker"], stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                        text=True, encoding="utf-8", env=environment)
        self.events = queue.Queue(maxsize=512)
        self.recent = deque(maxlen=20)
        self.stderr = deque(maxlen=20)
        self.history = {}
        self.identifier = 100
        threading.Thread(target=self.read, daemon=True).start()
        threading.Thread(target=self.read_stderr, daemon=True).start()

    def read(self):
        try:
            for line in self.process.stdout:
                self.events.put(json.loads(line))
        except (ValueError, OSError) as error:
            self.events.put({"event": "invalid_jsonl", "message": str(error)})
        finally:
            self.events.put({"event": "eof"})

    def read_stderr(self):
        for line in self.process.stderr:
            self.stderr.append(line.rstrip()[:512])

    def send(self, command, **fields):
        self.identifier += 1
        self.process.stdin.write(json.dumps({"id": self.identifier, "command": command, **fields}) + "\n")
        self.process.stdin.flush()
        return self.identifier

    def wait(self, predicate, timeout=TIMEOUT):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                event = self.events.get(timeout=max(.01, deadline - time.monotonic()))
            except queue.Empty as error:
                raise TimeoutError(f"Native worker timeout; recent={list(self.recent)!r}; stderr={list(self.stderr)!r}") from error
            self.recent.append(event)
            kind = event.get("event")
            if kind in ("eof", "invalid_jsonl"):
                raise AssertionError(f"Worker failed: {event!r}; stderr={list(self.stderr)!r}")
            if kind == "resource_request":
                raise AssertionError("Standard unexpectedly requested a Genez HTTP broker")
            if kind == "history":
                self.history[event["tab"]] = event
            matched = predicate(event)
            if kind == "error" and not matched:
                raise AssertionError(event)
            if matched:
                return event
        raise TimeoutError(f"Native worker timeout; recent={list(self.recent)!r}")

    def evaluate(self, expression, tab=1):
        identifier = self.send("evaluate", tab=tab,
                               script=f"JSON.stringify(({expression}))")
        event = self.wait(lambda event: event.get("id") == identifier
                          and event["event"] in ("evaluation", "error"))
        if event["event"] == "error":
            raise EvaluationError(event.get("message", "Native evaluation failed"))
        value = event["value"]
        if not isinstance(value, dict) or not isinstance(value.get("String"), str):
            raise AssertionError(f"Expected JSON.stringify result, got {value!r}")
        return json.loads(value["String"])

    def until(self, expression, expected=True, tab=1, timeout=TIMEOUT):
        deadline = time.monotonic() + timeout
        latest = None
        while time.monotonic() < deadline:
            try:
                latest = self.evaluate(expression, tab)
                if latest == expected:
                    return latest
            except EvaluationError as error:
                # A newly navigated view may not have a script global yet.
                latest = str(error)
            time.sleep(.03)
        raise AssertionError(f"Native condition was not reached: {expression!r}; last={latest!r}")

    def document(self, path, tab=1):
        self.until(f"location.pathname === {json.dumps(path)} && ['interactive','complete'].includes(document.readyState)", tab=tab)

    def command(self, command, tab=1, **fields):
        identifier = self.send(command, tab=tab, **fields)
        return self.wait(lambda event: event.get("id") == identifier and event["event"] == "accepted")

    def trim(self):
        identifier = self.send("trim_hidden", tab=1)
        return self.wait(lambda e: e.get("id") == identifier and e["event"] == "trim_result")["scheduled"]

    def history_document(self, path, tab=1):
        deadline = time.monotonic() + TIMEOUT
        while time.monotonic() < deadline:
            history = self.history.get(tab)
            if history and 0 <= history["current"] < len(history["entries"]):
                if urlsplit(history["entries"][history["current"]]).path == path:
                    return history
            identifier = self.send("ping")
            self.wait(lambda event: event["event"] == "pong" and event.get("id") == identifier)
            time.sleep(.03)
        raise AssertionError(f"Expected native history for {path!r}, got {self.history.get(tab)!r}")

    def close(self):
        if self.process.poll() is None:
            try:
                self.send("shutdown")
                self.process.wait(timeout=5)
            except (OSError, subprocess.TimeoutExpired):
                self.process.kill()
                self.process.wait(timeout=5)
        for stream in (self.process.stdin, self.process.stdout, self.process.stderr):
            stream.close()


def cookies(record):
    result = SimpleCookie()
    result.load(record["cookie"])
    return {name: cookie.value for name, cookie in result.items()}


def run_checks(worker, primary, secondary):
    ready = worker.wait(lambda event: event["event"] == "ready")
    assert ready.get("native_network") is True, "The worker lacks the native Standard transport"
    assert ready.get("native_navigation") is True, "The worker lacks native navigation commands"
    pid = worker.process.pid
    worker.command("open", url=primary.origin + "/start", native_navigation=True,
                   width=800, height=600)
    worker.document("/start")
    worker.until("window.cdnLoaded === true && window.frameReady === true && getComputedStyle(document.querySelector('#styled')).width === '173px'")
    assert secondary.requests("/asset.js") and secondary.requests("/asset.css") and secondary.requests("/frame")
    assert worker.evaluate("eval('2+2')") == 4, "Standard must not inject an unsafe-eval ban"
    worker.evaluate("(()=>{document.cookie='js_cookie=1; Path=/; SameSite=Lax';localStorage.setItem('persist','genez');sessionStorage.setItem('session','genez');return true})()")
    visible = worker.evaluate("document.cookie")
    assert "js_cookie=1" in visible and "http_only" not in visible

    worker.evaluate("(()=>{window.fetchResult=null;fetch('/api',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({message:'café',number:42})}).then(r=>r.json()).then(value=>window.fetchResult=value).catch(e=>window.fetchResult={error:e.name});return true})()")
    worker.until("window.fetchResult !== null")
    assert worker.evaluate("window.fetchResult") == {"method": "POST", "received": {"message": "café", "number": 42}}
    request = primary.requests("/api", "POST")[-1]
    assert json.loads(request["body"]) == {"message": "café", "number": 42}
    assert request["content_type"].startswith("application/json")
    assert cookies(request).get("http_only") == "1" and cookies(request).get("js_cookie") == "1"

    previous = worker.evaluate("window.documentRevision")
    worker.command("reload")
    worker.until(f"window.documentRevision > {previous}")
    worker.document("/start")
    worker.until("window.cdnLoaded === true && window.frameReady === true")
    assert len(primary.requests("/start", "GET")) > previous
    assert cookies(primary.requests("/start", "GET")[-1]).get("js_cookie") == "1"
    assert worker.evaluate("[localStorage.getItem('persist'),sessionStorage.getItem('session')]") == ["genez", "genez"]
    worker.command("navigate", url=primary.origin + "/next")
    worker.document("/next")
    assert worker.evaluate("localStorage.getItem('persist')") == "genez"
    worker.command("back")
    worker.document("/start")
    assert worker.evaluate("localStorage.getItem('persist')") == "genez"
    worker.command("forward")
    worker.document("/next")
    worker.history_document("/next")
    assert worker.process.pid == pid and worker.process.poll() is None

    # Readability requires server CORS permission, despite unrestricted delivery.
    for endpoint, expected in [("cors-denied", "TypeError"), ("cors-allowed", "allowed")]:
        url = secondary.cross_origin + "/" + endpoint
        worker.evaluate("(()=>{window.corsResult=null;fetch(" + json.dumps(url)
                        + ").then(r=>r.json()).then(()=>window.corsResult='allowed').catch(e=>window.corsResult=e.name);return true})()")
        worker.until("window.corsResult !== null")
        assert worker.evaluate("window.corsResult") == expected
        request = secondary.requests("/" + endpoint)[-1]
        assert request["origin"] == primary.origin

    worker.evaluate("(()=>{window.preflightResult=null;fetch(" + json.dumps(secondary.cross_origin + "/cors-api")
                    + ",{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({crossOrigin:true})}).then(r=>r.json()).then(value=>window.preflightResult=value).catch(e=>window.preflightResult={error:e.name});return true})()")
    worker.until("window.preflightResult !== null")
    assert worker.evaluate("window.preflightResult") == {"method": "POST", "received": {"crossOrigin": True}}
    assert secondary.requests("/cors-api", "OPTIONS") and secondary.requests("/cors-api", "POST")

    worker.until("document.readyState === 'complete'")
    worker.evaluate("(()=>{window.download=null;fetch('/slow-body').then(r=>r.text()).then(t=>window.download=t);return true})()")
    assert primary.download_started.wait(5)
    worker.command("visibility", visible=False)
    worker.until("document.hidden")
    try:
        assert not worker.trim(), "Unfinished response accepted cache eviction"
    finally:
        primary.finish_download.set()
    worker.until("window.download", "data")

    socket_url = primary.origin.replace("http:", "ws:") + "/ws"
    worker.evaluate("(()=>{window.socketResult=null;window.socket=new WebSocket(" + json.dumps(socket_url)
                    + ");socket.onmessage=e=>window.socketResult=e.data;socket.onerror=()=>window.socketResult='error';return true})()")
    worker.until("socket.readyState === WebSocket.OPEN")
    assert not worker.trim(), "Live socket accepted cache eviction"
    worker.evaluate("(socket.send('hello'), true)")
    worker.until("window.socketResult !== null")
    worker.until("socket.readyState === WebSocket.CLOSED")
    deadline = time.monotonic() + 4
    while not worker.trim():
        assert time.monotonic() < deadline, "Activity guard outlived its connections"
        time.sleep(.04)
    worker.command("visibility", visible=True)
    worker.until("!document.hidden")
    assert worker.evaluate("window.socketResult") == "hello"
    assert primary.requests("/ws")

    worker.command("navigate", url=primary.origin + "/start")
    worker.document("/start")
    worker.evaluate("(()=>{document.querySelector('#post button').click();return true})()")
    worker.document("/posted")
    submitted = primary.requests("/posted", "POST")[-1]
    assert parse_qs(submitted["body"].decode("ascii")) == {"q": ["café ⚡"], "source": ["Genez"]}
    assert cookies(submitted).get("http_only") == "1" and cookies(submitted).get("js_cookie") == "1"
    assert worker.evaluate("localStorage.getItem('persist')") == "genez"

    for path, title in (("/csp", "Server CSP"), ("/meta-csp", "Meta CSP")):
        worker.command("navigate", url=primary.origin + path)
        # A committed URL may briefly refer to a complete, empty document.
        worker.until(f"location.pathname === {json.dumps(path)} && document.readyState === 'complete' "
                     f"&& document.title === {json.dumps(title)}")
        assert worker.evaluate("document.querySelector('#status').textContent") == "unchanged"
        assert not primary.requests("/evil.js"), f"Unexpected request under {title}"
    worker.command("navigate", url=primary.origin + "/sandbox-host")
    worker.document("/sandbox-host")
    worker.until("window.sandboxResult != null")
    sandbox = worker.evaluate("window.sandboxResult")
    assert sandbox == {"origin": "null", "kind": "sandbox-ready", "cookie": "SecurityError", "storage": "SecurityError"}, sandbox

    # The application isolates tabs using one worker per tab. Two WebViews in
    # one engine process would share native site data, so model that boundary.
    second_worker = Worker(worker.binary)
    try:
        second_worker.wait(lambda event: event["event"] == "ready")
        second_worker.command("open", tab=2, url=primary.origin + "/next", native_navigation=True,
                              width=400, height=300)
        second_worker.document("/next", tab=2)
        assert second_worker.evaluate("localStorage.getItem('persist')", tab=2) is None
        assert "js_cookie" not in second_worker.evaluate("document.cookie", tab=2)
        assert second_worker.process.pid != pid
    finally:
        second_worker.close()
    assert worker.process.pid == pid and worker.process.poll() is None
    print("PASS: native Standard HTTP POST/form/Fetch, cookies/HttpOnly, persistent tab storage/history, "
          "CDN CSS/JS, iframe, eval, CORS allow/deny, WebSocket, server CSP/sandbox and separate-tab isolation")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", type=Path,
                        default=ROOT / ".tooling/servo-target/debug/genez-servo")
    arguments = parser.parse_args()
    with ExitStack() as stack:
        servers = []
        try:
            for _ in range(2):
                server = FixtureServer()
                stack.callback(server.server_close)
                servers.append(server)
        except PermissionError as error:
            print(f"SKIP: local socket creation denied ({error}); native networking was not tested")
            return 77
        primary, secondary = servers
        primary.secondary = secondary
        secondary.primary = primary
        secondary.secondary = secondary
        for server in servers:
            threading.Thread(target=server.serve_forever, kwargs={"poll_interval": .05}, daemon=True).start()
            stack.callback(server.shutdown)
        binary = arguments.binary.resolve()
        if not binary.is_file():
            raise FileNotFoundError(f"Build the Servo worker first: {binary}")
        worker = Worker(binary)
        stack.callback(worker.close)
        run_checks(worker, primary, secondary)
        worker.send("shutdown")
        worker.process.wait(timeout=10)
        assert worker.process.returncode == 0
    return 0


if __name__ == "__main__":
    sys.exit(main())
