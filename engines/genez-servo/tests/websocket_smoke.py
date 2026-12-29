#!/usr/bin/env python3
"""Exercise native WebSocket on loopback using a Servo worker or the production CLI."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import queue
import socket
import ssl
import struct
import subprocess
import tempfile
import threading
from urllib.parse import urlsplit

from standard_network_smoke import FixtureHandler, FixtureServer, Worker, cookies

SLOW_BYTES = 8 * 1024 * 1024
NORMAL = struct.pack("!H", 1000)
PROTOCOL = "Sec-WebSocket-Protocol"


def frame(opcode, body=b"", fin=True):
    assert len(body) < 126
    return bytes([opcode | (128 if fin else 0), len(body)]) + body


class SocketHandler(FixtureHandler):
    def read_frame(self, maximum=4096):
        first, second = self.rfile.read(2)
        assert first & 0xf0 == 0x80 and second & 0x80, "Expected a final masked client frame"
        length = second & 127
        if length == 126:
            length, = struct.unpack("!H", self.rfile.read(2))
        elif length == 127:
            length, = struct.unpack("!Q", self.rfile.read(8))
        assert length <= maximum
        mask = self.rfile.read(4)
        body = self.rfile.read(length)
        assert len(body) == length and len(mask) == 4
        if length > 4096:  # The large test payload contains only zeroes.
            assert body == mask * (length // 4)
            return first & 15, length
        return first & 15, bytes(b ^ mask[i % 4] for i, b in enumerate(body))

    def do_GET(self):
        path = urlsplit(self.path).path
        self.server.record(self)
        if path == "/integration":
            return self.reply("""<!doctype html><title>Realtime</title><script>
                const ws = new WebSocket('/live?ticket=loopback-only');
                ws.onopen = () => ws.send('client');
                ws.onmessage = e => { if (e.data === 'server') ws.close(1000) };
                </script><script src="/wait.js"></script>""",
                headers=[("Set-Cookie", "login=active; HttpOnly; Path=/")])
        if path == "/wait.js":
            self.server.done.wait(4)
            return self.reply("", "text/javascript")
        if path == "/page":
            return self.reply("<!doctype html><title>Realtime</title>",
                              headers=[("Set-Cookie", "session=one; HttpOnly; Path=/")])
        if path == "/restricted":
            return self.reply("<!doctype html><title>Restricted</title>",
                              headers=[("Content-Security-Policy", "connect-src 'none'")])
        if path == "/worker.js":
            return self.reply("""
                const socket = new WebSocket('/worker');
                socket.onmessage = event => postMessage(event.data);
                socket.onerror = () => postMessage('error');
            """, "text/javascript")
        if path == "/redirect":
            return self.reply("", headers=[("Location", "/unexpected")], status=302)
        if path == "/favicon.ico":
            return self.reply(b"", "image/x-icon", status=404)
        try:
            self.exchange(path)
        except Exception as error:
            self.server.failures.put((path, error))

    def exchange(self, path):
        if path == "/stall":
            self.request.settimeout(20)
            self.close_connection = True
            assert not self.rfile.read(1), "Stalled handshake remained open"
            self.server.replies.put(path)
            return
        if path == "/cancel":
            self.server.connecting.set()
            self.close_connection = True
            assert not self.rfile.read(1), "Handshake was not cancelled"
            self.server.cancelled.set()
            return
        if path == "/handshake":
            assert self.headers.get_all("Origin") == [self.server.primary.origin]
            assert self.headers["Host"] == urlsplit(self.server.origin).netloc
            assert len(self.headers.get_all("Sec-WebSocket-Key")) == 1
            assert self.headers["Sec-WebSocket-Version"] == "13"
            assert [p.strip() for p in self.headers[PROTOCOL].split(",")] == ["first", "chat.v1"]
        headers = {
            "/handshake": [(PROTOCOL, "chat.v1"), ("Set-Cookie", "live=ok; Path=/")],
            "/extension": [("Sec-WebSocket-Extensions", "unsupported")],
            "/accept": [("Sec-WebSocket-Accept", "unrequested")],
            "/duplicate": [(PROTOCOL, "first"), (PROTOCOL, "first")],
            "/unknown": [(PROTOCOL, "other")],
        }.get(path, [])
        assert self.upgrade_websocket(headers)
        if path in ("/extension", "/accept", "/duplicate", "/unknown", "/missing"):
            return
        if path == "/live":
            assert self.read_frame() == (1, b"client")
            self.wfile.write(frame(1, b"server"))
            assert self.read_frame() == (8, NORMAL)
            self.wfile.write(frame(8, NORMAL))
            self.server.done.set()
            return
        if path == "/silent":
            self.request.settimeout(10)
            assert self.read_frame() == (8, NORMAL)
            assert not self.rfile.read(1), "Stalled closing handshake remained open"
            self.server.replies.put(path)
            return
        if path in ("/overload", "/empty"):
            # Let the client enforce its own limits while the peer stays open.
            while self.rfile.read(4096):
                pass
            return
        if path == "/invalid":
            self.wfile.write(frame(1, b"\xff"))
            return
        if path == "/handshake":
            assert self.read_frame() == (1, "café".encode())
            assert self.read_frame() == (2, bytes([7, 8]))
            assert self.read_frame() == (2, bytes([3, 4, 5]))
            assert self.read_frame() == (2, b"blob")
            # An interleaved Ping must get a matching Pong during reassembly.
            self.wfile.write(frame(1, b"caf\xc3", False) + frame(9, b"pulse"))
            assert self.read_frame() == (10, b"pulse")
            self.wfile.write(frame(0, b"\xa9") + frame(2, bytes([1, 9])))
        elif path == "/burst":
            for number in range(256):
                assert self.read_frame() == (1, str(number).encode())
            self.wfile.write(b"".join(frame(1, str(n).encode()) for n in range(512)))
            opcode, body = self.read_frame()
            assert (opcode, body) == (8, struct.pack("!H", 3010) + b"done")
            self.wfile.write(frame(8, body))
            return
        elif path == "/slow":
            assert self.server.release.wait(5)
            assert self.read_frame(SLOW_BYTES) == (2, SLOW_BYTES)
            self.wfile.write(frame(1, b"drained"))
        elif path == "/secure":
            self.wfile.write(frame(2, b"secure"))
        elif path in ("/worker", "/navigate"):
            if path == "/worker":
                self.wfile.write(frame(1, b"worker-ok"))
            opcode, body = self.read_frame()
            assert opcode == 8 and body[:2] == struct.pack("!H", 1001)
            self.wfile.write(frame(8, body))
            self.server.replies.put(path)
            return
        else:
            raise AssertionError(f"Unexpected path {path}")
        self.wfile.write(frame(8, NORMAL + b"ok"))
        assert self.read_frame() == (8, NORMAL + b"ok")
        self.server.replies.put(path)


def start(stack, primary=None, tls=None):
    server = FixtureServer(SocketHandler)
    stack.callback(server.server_close)
    if tls is not None:
        server.socket = tls.wrap_socket(server.socket, server_side=True)
    server.primary = primary or server
    server.failures = queue.Queue()
    server.replies = queue.Queue()
    server.done = threading.Event()
    server.connecting = threading.Event()
    server.cancelled = threading.Event()
    server.release = threading.Event()
    threading.Thread(target=server.serve_forever, kwargs={"poll_interval": .05}, daemon=True).start()
    stack.callback(server.shutdown)
    return server


def connect(worker, path, handlers="", protocols=None):
    args = json.dumps(path)
    if protocols:
        args += ", " + json.dumps(protocols)
    worker.evaluate("""(() => {
        const ws = window.currentSocket = new WebSocket(""" + args + """);
        const state = window.result = {open:0, errors:0, messages:[]};
        ws.onopen = () => {state.open++;};
        ws.onmessage = e => state.messages.push(e.data);
        ws.onerror = () => state.errors++;
        ws.onclose = e => state.end = [e.code, e.reason, e.wasClean];
    """ + handlers + """; return true;
    })()""")


def finished(worker, server, error=False):
    worker.until("!!window.result.end")
    result = worker.evaluate("window.result")
    assert server.failures.empty(), server.failures.get_nowait()
    if error:
        assert result["errors"] == 1 and result["end"] == [1006, "", False], result
    else:
        assert result["open"] == 1 and result["errors"] == 0 and result["end"][2], result
    return result


def test_certificate(stack):
    # Scope this trust anchor to the child process. Never edit the host trust store.
    folder = Path(stack.enter_context(tempfile.TemporaryDirectory()))

    def openssl(*args):
        subprocess.run(["openssl", *args], cwd=folder, check=True, capture_output=True)

    key = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-noenc"]
    openssl("req", "-x509", *key, "-subj", "/CN=Genez loopback tests", "-days", "1",
            "-addext", "basicConstraints=critical,CA:TRUE", "-keyout", "ca.key", "-out", "ca.pem")
    openssl("req", "-new", *key, "-subj", "/CN=127.0.0.1", "-keyout", "server.key", "-out", "server.csr")
    (folder / "extensions").write_text("subjectAltName=IP:127.0.0.1\nextendedKeyUsage=serverAuth\n")
    openssl("x509", "-req", "-in", "server.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-days", "1",
            "-extfile", "extensions", "-out", "server.pem")
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(folder / "server.pem", folder / "server.key")
    return context, folder / "ca.pem"


def tls_checks(stack, worker):
    context, _ = test_certificate(stack)
    untrusted = start(stack, tls=context)
    connect(worker, f"wss://127.0.0.1:{untrusted.server_port}/unexpected")
    assert not finished(worker, untrusted, error=True)["open"]
    assert not untrusted.records

    trusted, ca_file = test_certificate(stack)
    secure = start(stack, tls=trusted)
    second = Worker(worker.binary, ca_file=ca_file)
    stack.callback(second.close)
    second.wait(lambda event: event["event"] == "ready")
    second.command("open", url=secure.origin.replace("http:", "https:") + "/page",
                   native_navigation=True, width=640, height=480)
    second.document("/page")
    connect(second, "/secure", """
        ws.onmessage = async e => state.messages.push([e.origin, e.data instanceof Blob, await e.data.text()]);
    """)
    assert finished(second, secure)["end"] == [1000, "ok", True]
    second.until("window.result.messages.length === 1")
    wss = secure.origin.replace("http:", "wss:")
    assert second.evaluate("window.result.messages") == [[wss, True, "secure"]]
    assert secure.replies.get(timeout=2) == "/secure"
    connect(second, f"wss://localhost:{secure.server_port}/unexpected")
    assert not finished(second, secure, error=True)["open"]
    assert not secure.requests("/unexpected")


def expect_departure(server, path):
    try:
        assert server.replies.get(timeout=2) == path
    except queue.Empty:
        assert server.failures.empty(), server.failures.get_nowait()
        raise AssertionError(f"No Going Away frame for {path}") from None


def checks(stack, worker, page, peer):
    worker.wait(lambda event: event["event"] == "ready" and event.get("native_network"))
    worker.command("open", url=page.origin + "/page", native_navigation=True, width=640, height=480)
    worker.document("/page")
    assert worker.evaluate("""(() => {
        const errors = [];
        for (const args of [['/x#fragment'], ['/x', ['a','a']], ['/x','bad protocol']]) {
            try {new WebSocket(...args)} catch(e) {errors.push(e.name)}
        }
        return errors;
    })()""") == ["SyntaxError"] * 3
    target = peer.origin.replace("http:", "ws:") + "/handshake?ticket=private"
    connect(worker, target, """
        ws.binaryType = 'arraybuffer';
        try {ws.send('early')} catch(e) {state.early = e.name}
        ws.onopen = () => {
            state.open++;
            state.info = [ws.protocol, ws.extensions, document.cookie];
            const view = new Uint8Array([0,7,8,0]);
            ws.send('café'); ws.send(view.subarray(1,3));
            view[1] = 0;
            ws.send(new Uint8Array([3,4,5]).buffer); ws.send(new Blob(['blob']));
            state.buffered = ws.bufferedAmount;
        };
        ws.onmessage = e => state.messages.push(typeof e.data === 'string' ? e.data : [...new Uint8Array(e.data)]);
    """, ["first", "chat.v1"])
    result = finished(worker, peer)
    assert result["early"] == "InvalidStateError" and result["buffered"] == 14, result
    assert result["info"] == ["chat.v1", "", "live=ok"], result
    assert result["messages"] == ["café", [1, 9]] and result["end"] == [1000, "ok", True], result
    assert peer.replies.get(timeout=2) == "/handshake"
    assert cookies(peer.requests("/handshake")[0]).get("session") == "one"
    observations = [event for event in worker.recent if event.get("kind") == "WebSocket"]
    assert observations and all(e["url"] == peer.origin.replace("http:", "ws:") for e in observations)
    assert all("ticket=private" not in str(e) for e in worker.recent if e.get("event") == "resource")

    connect(worker, "/burst", """
        ws.onopen = () => {state.open++; for(let n=0;n<256;n++) ws.send(String(n))};
        ws.onmessage = e => {
            state.messages.push(+e.data);
            if (state.messages.length === 512) ws.close(3010, 'done');
        };
    """)
    result = finished(worker, page)
    assert result["messages"] == list(range(512)) and result["end"] == [3010, "done", True]
    assert worker.evaluate("currentSocket.bufferedAmount") == 0
    assert worker.evaluate("(currentSocket.send('é'),currentSocket.bufferedAmount)") == 2

    connect(worker, "/slow", f"""
        ws.onopen = () => {{state.open++; ws.send(new Uint8Array({SLOW_BYTES})); state.sent=true}};
    """)
    worker.until("window.result.sent === true")
    try:
        assert 0 < worker.evaluate("currentSocket.bufferedAmount") <= SLOW_BYTES
    finally:
        page.release.set()
    assert finished(worker, page)["messages"] == ["drained"]
    assert page.replies.get(timeout=2) == "/slow"
    assert worker.evaluate("currentSocket.bufferedAmount") == 0

    for path, send in [("/overload", "ws.send(new Uint8Array(16*1024*1024+1))"),
                       ("/empty", "for(let n=0;n<1025;n++) ws.send('')")]:
        connect(worker, path, "ws.onopen=()=>{state.open++; " + send + "; state.closing=ws.readyState};")
        assert finished(worker, page, error=True)["closing"] == 2
    connect(worker, "/cancel")
    assert page.connecting.wait(2)
    assert worker.evaluate("(currentSocket.close(),currentSocket.readyState)") == 2
    assert not finished(worker, page, error=True)["open"]
    assert page.cancelled.wait(2)
    for path in ("/extension", "/accept", "/redirect", "/duplicate", "/unknown", "/missing", "/invalid"):
        connect(worker, path, protocols=["first"] if path in ("/duplicate", "/unknown", "/missing") else None)
        assert finished(worker, page, error=True)["open"] == int(path == "/invalid"), path
    assert not page.requests("/unexpected")
    tls_checks(stack, worker)
    worker.evaluate("""(() => {
        window.thread = new Worker('/worker.js');
        thread.onmessage = event => window.workerResult = event.data;
        return true;
    })()""")
    worker.until("window.workerResult === 'worker-ok'")
    worker.evaluate("(thread.terminate(), true)")
    expect_departure(page, "/worker")

    # Run the two deadline checks together. No page timer is responsible for closing either socket.
    worker.evaluate("""(() => {
        window.deadlines = {};
        for (const path of ['/stall','/silent']) {
            const socket = new WebSocket(path);
            socket.onopen = () => { if (path === '/silent') socket.close(1000) };
            socket.onclose = e => deadlines[path] = [e.code, e.wasClean];
        }
        return true;
    })()""")
    worker.until("Object.keys(deadlines).length === 2", timeout=19)
    assert worker.evaluate("window.deadlines") == {"/stall": [1006, False], "/silent": [1006, False]}
    assert page.failures.empty(), page.failures.get_nowait()
    assert {page.replies.get(timeout=2) for _ in range(2)} == {"/stall", "/silent"}

    connect(worker, "/navigate")
    worker.until("currentSocket.readyState === WebSocket.OPEN")
    worker.command("navigate", url=page.origin + "/restricted")
    worker.document("/restricted")
    expect_departure(page, "/navigate")
    connect(worker, "/blocked")
    assert not finished(worker, page, error=True)["open"]
    assert not page.requests("/blocked")


def inspect_production(binary, page):
    diagnostics = subprocess.run([binary, "--diagnostics"], check=True, capture_output=True, timeout=20)
    report = json.loads(diagnostics.stdout)
    assert report["production"] and report["protection"] == "Active" and report["navigation"], report
    run = subprocess.run([binary, "--servo", page.origin + "/integration"],
                         capture_output=True, timeout=50)
    assert run.returncode == 0, run.stderr[-512:]
    assert page.failures.empty(), page.failures.get_nowait()
    assert page.done.is_set(), "The production browser did not exchange and close the socket"
    requests = page.requests("/live")
    assert len(requests) == 1 and cookies(requests[0]).get("login") == "active"
    assert b"ticket=loopback-only" not in run.stdout + run.stderr
    print("PASS: production CLI, active Linux sandbox, profile cookie, WebSocket duplex and close")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--production", action="store_true", help="Use the installed production genez-inspect")
    args = parser.parse_args()
    with ExitStack() as stack:
        try:
            page = start(stack)
            if not args.production:
                peer = start(stack, page)
        except PermissionError:
            print("SKIP: loopback sockets are unavailable")
            return 77
        if args.production:
            return inspect_production(args.binary.resolve(), page)
        worker = Worker(args.binary.resolve())
        stack.callback(worker.close)
        checks(stack, worker, page, peer)
        worker.send("shutdown")
        assert worker.process.wait(timeout=10) == 0
    print("PASS: WebSocket handshake, cookies, text, binary, ping, flow control, errors, TLS, worker, navigation and CSP")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
