#!/usr/bin/env python3
"""Capture unchanged built-in HTML with the installed Servo worker, offline.

The resulting PNGs are compositor output at their exact viewport dimensions.
No browser chrome or page content is recreated by this script.
"""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import queue
import struct
import subprocess
import threading
import time


ROOT = Path(__file__).resolve().parents[1]
ORIGIN = "https://genez.local/welcome"
FIXTURE = ROOT / "crates/genez-application/fixtures/welcome.html"
VIEWPORTS = ((968, 673), (1310, 673), (1463, 807), (1864, 985))
SETTINGS = dict(
    profile="Strict", https_only=True, block_third_party=True,
    javascript=True, javascript_network="SameOriginRead", storage="RejectAll",
    send_dnt=True, send_gpc=True, user_agent="Genez/Minimal-Local-Capture",
    blocked_domains=[], cookies="RejectAll",
)


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def capture(binary, output, renderer, timeout):
    output.mkdir(parents=True, exist_ok=True)
    environment = dict(os.environ)
    environment.update(
        GENEZ_SERVO_SETTINGS=json.dumps(SETTINGS),
        GENEZ_SERVO_RENDERER=renderer,
        MESA_SHADER_CACHE_DISABLE="true",
    )
    if renderer == "software":
        environment["LIBGL_ALWAYS_SOFTWARE"] = "1"
    sysroot = Path(environment.get("GENEZ_SERVO_SYSROOT", ROOT / ".tooling/servo-sysroot"))
    libraries = sysroot / "usr/lib/x86_64-linux-gnu"
    if libraries.is_dir():
        previous = environment.get("LD_LIBRARY_PATH", "")
        environment["LD_LIBRARY_PATH"] = str(libraries) + (":" + previous if previous else "")

    events = queue.Queue()
    sequence = 0
    denied_resources = set()
    stderr_path = output / "servo-stderr.log"
    with stderr_path.open("wb") as stderr:
        process = subprocess.Popen(
            [str(binary), "--broker-worker"], stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=stderr, env=environment,
        )

        def read_events():
            try:
                for line in process.stdout:
                    events.put(json.loads(line))
            except (ValueError, OSError) as error:
                events.put(dict(event="reader_error", message=str(error)))
            finally:
                events.put(dict(event="eof"))

        reader = threading.Thread(target=read_events, daemon=True)
        reader.start()

        def send(command, **fields):
            nonlocal sequence
            sequence += 1
            packet = dict(id=sequence, command=command, **fields)
            process.stdin.write((json.dumps(packet) + "\n").encode())
            process.stdin.flush()
            return sequence

        def wait_for(predicate):
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                try:
                    event = events.get(timeout=max(.01, deadline - time.monotonic()))
                except queue.Empty:
                    break
                kind = event.get("event")
                if kind in ("error", "reader_error", "eof"):
                    raise RuntimeError(f"Servo {kind}: {event.get('message', '')[:600]} ({stderr_path})")
                if kind == "resource_request":
                    raise RuntimeError("Local capture unexpectedly requested a broker network resource")
                if kind == "resource" and not event.get("allowed"):
                    denied_resources.add(event.get("url", ""))
                if predicate(event):
                    return event
            raise TimeoutError(f"Servo capture exceeded {timeout}s ({stderr_path})")

        def screenshot(tab, width, height):
            request = send("screenshot", tab=tab)
            event = wait_for(lambda item: item.get("event") == "screenshot" and item.get("id") == request)
            png = base64.b64decode(event["png_base64"], validate=True)
            if len(png) < 33 or not png.startswith(b"\x89PNG\r\n\x1a\n"):
                raise ValueError("Servo returned an invalid PNG")
            actual = struct.unpack(">II", png[16:24])
            if actual != (width, height) or (event["width"], event["height"]) != actual:
                raise ValueError(f"PNG dimensions {actual} differ from viewport {(width, height)}")
            return png

        try:
            ready = wait_for(lambda event: event.get("event") == "ready")
            if ready.get("native_network"):
                raise RuntimeError("Offline capture requires the restricted worker, without native network")
            manifest = dict(
                schema=1, origin=ORIGIN, local=True, network="disabled-local-document",
                binary=str(binary), binary_sha256=sha256(binary),
                fixture=str(FIXTURE.relative_to(ROOT)), fixture_sha256=sha256(FIXTURE),
                renderer=ready.get("renderer"), renderer_backend=ready.get("renderer_backend"),
                engine=ready.get("engine"), engine_version=ready.get("version"), captures=[],
                page_content_modified=False, images_resized=False,
            )
            html = FIXTURE.read_text(encoding="utf-8")
            for tab, (width, height) in enumerate(VIEWPORTS, start=1):
                send("open", tab=tab, url=ORIGIN, html=html, local=True,
                     brokered=True, width=width, height=height)
                wait_for(lambda event: event.get("event") == "load" and event.get("tab") == tab
                         and event.get("status") == "Complete")
                request = send("evaluate", tab=tab, script="JSON.stringify({origin:self.origin,width:innerWidth,height:innerHeight,title:document.title,background:getComputedStyle(document.body).backgroundColor,javascript:document.getElementById('js-status').textContent})")
                evaluation = wait_for(lambda event: event.get("event") == "evaluation"
                                      and event.get("id") == request)
                document = json.loads(evaluation["value"]["String"])
                if (document["width"], document["height"]) != (width, height):
                    raise ValueError("Native document viewport differs from requested capture")
                if document["origin"] != "https://genez.local":
                    raise ValueError("Native document has an unexpected origin")
                # Present once before the retained capture, matching normal
                # browser composition without changing the document or CSS.
                screenshot(tab, width, height)
                png = screenshot(tab, width, height)
                name = f"page-{width}x{height}.png"
                (output / name).write_bytes(png)
                manifest["captures"].append(dict(
                    path=name, width=width, height=height, png_bytes=len(png),
                    png_sha256=hashlib.sha256(png).hexdigest(), document=document,
                ))
                send("close", tab=tab)
                wait_for(lambda event: event.get("event") == "closed" and event.get("tab") == tab)
                print(f"Servo local {width}x{height}: {output / name}", flush=True)
            manifest["blocked_external_fixture_resources"] = sorted(denied_resources)
            send("shutdown")
            process.wait(timeout=10)
            if process.returncode:
                raise RuntimeError(f"Servo exited with status {process.returncode}")
            (output / "manifest.json").write_text(
                json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8",
            )
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=10)
            if process.stdin:
                process.stdin.close()
            if process.stdout:
                process.stdout.close()
            reader.join(timeout=1)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / ".tooling/servo-target/debug/genez-servo")
    parser.add_argument("--output", type=Path, default=Path("/tmp/genez-minimal-frames"))
    parser.add_argument("--renderer", choices=("software", "auto"), default="software")
    parser.add_argument("--timeout", type=float, default=45)
    options = parser.parse_args()
    if not 1 <= options.timeout <= 120:
        parser.error("timeout must be between 1 and 120 seconds")
    capture(options.binary.resolve(), options.output.resolve(), options.renderer, options.timeout)


if __name__ == "__main__":
    main()
