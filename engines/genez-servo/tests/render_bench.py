#!/usr/bin/env python3
"""Reproducible, socket-free benchmark of the real Servo rendering protocol.

Use the same binary, viewport, samples and software driver for before/after runs.
The timings include command dispatch, painting, GPU readback, encoding, stdout
transport and JSON parsing. They do not measure Internet, desktop texture upload
or the browser UI. PNG export and raw interactive frames are separate modes.
"""
import argparse
import base64
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import queue
import statistics
import subprocess
import threading
import time
import zlib


def milliseconds(seconds):
    return round(seconds * 1000, 3)


def distribution(values):
    ordered = sorted(values)
    return {
        'samples': len(values),
        'min': round(ordered[0], 3),
        'p50': round(statistics.median(ordered), 3),
        'p95': round(ordered[math.ceil(len(ordered) * .95) - 1], 3),
        'max': round(ordered[-1], 3),
        'mean': round(statistics.mean(ordered), 3),
    }


def fixture(name):
    if name == 'article':
        paragraph = ('A browser must present text and respond to scrolling without '
                     'compressing an entire screenshot for every interactive frame. ') * 5
        body = '<article><h1>Genez rendering benchmark</h1>' + ''.join(
            f'<section><h2>Section {n}</h2><p>{paragraph}'
            '</p><a href="#top">Read more</a></section>' for n in range(50)
        ) + '</article>'
    else:
        body = '<header id=top><h1>Genez visual dashboard</h1></header><main>' + ''.join(
            f'<section style="--h:{(n * 29) % 360}"><div class=art></div>'
            f'<h2>Live document {n}</h2><p>Native layout, gradients, text and '
            'rounded cards. The HTML is deterministic and requires no network.</p>'
            f'<button onclick="this.textContent=++window.clicks">Open card {n}</button>'
            '</section>' for n in range(90)
        ) + '</main>'
    return '''<!doctype html><html lang=en><meta charset=utf-8>
    <title>Genez render benchmark</title><style>
    *{box-sizing:border-box}html{scroll-behavior:auto}
    body{margin:0;background:#111827;color:#e5edf7;font:16px/1.6 sans-serif}
    header{padding:24px 4%;background:linear-gradient(120deg,#142c4c,#242147)}
    h1{font-size:34px}h2{font-size:22px}a{color:#71cfff}
    article{max-width:1000px;margin:auto;padding:28px}
    article section{padding-bottom:24px;border-bottom:1px solid #32425f}
    main{display:grid;grid-template-columns:repeat(3,1fr);gap:24px;padding:28px}
    main section{border:1px solid #425473;border-radius:16px;overflow:hidden;
    background:linear-gradient(135deg,#19283e,#23233c);box-shadow:0 8px 20px #0005}
    main h2,main p,button{margin:14px 20px}
    .art{height:190px;background:radial-gradient(ellipse at 30% 25%,
    hsl(var(--h),85%,72%),transparent 60%),linear-gradient(125deg,
    hsl(var(--h),70%,25%),#101729)}
    button{padding:10px 18px;border:1px solid #557fa5;border-radius:9px;
    background:#172f46;color:#dceaff}
    </style><script>window.clicks=0</script>''' + body + '</html>'


def png_top_left(png):
    """Read the first RGBA8 pixel without timing a complete Python PNG decoder.

    All first-row filter predictors are zero for the very first pixel, so the
    filtered bytes of that pixel already have their original values. Servo's
    screenshot encoder exports RGBA8 PNGs; reject a different image layout.
    """
    if len(png) < 33 or png[24:26] != bytes([8, 6]):
        raise ValueError('Expected native RGBA8 PNG export')
    decoder = zlib.decompressobj()
    first_pixel = bytearray()
    offset = 8
    while offset + 12 <= len(png):
        length = int.from_bytes(png[offset:offset + 4], 'big')
        kind = png[offset + 4:offset + 8]
        end = offset + 8 + length
        if end + 4 > len(png):
            raise ValueError('Truncated native PNG chunk')
        if kind == b'IDAT':
            first_pixel.extend(decoder.decompress(png[offset + 8:end], 5 - len(first_pixel)))
            if len(first_pixel) == 5:
                if first_pixel[0] > 4:
                    raise ValueError('Invalid native PNG row filter')
                return list(first_pixel[1:])
        offset = end + 4
    raise ValueError('Native PNG has no initial RGBA pixel')


class Worker:
    def __init__(self, binary, transport, renderer):
        environment = dict(os.environ)
        environment.pop('GENEZ_SERVO_SETTINGS', None)
        environment['GENEZ_SERVO_RENDERER'] = renderer
        if renderer == 'software':
            environment['LIBGL_ALWAYS_SOFTWARE'] = '1'
        environment['MESA_SHADER_CACHE_DISABLE'] = 'true'
        self.events = queue.Queue()
        self.sequence = 0
        self.lines = 0
        self.stdout_bytes = 0
        self.frame_notifications = 0
        self.delta_base = None
        self.started = time.perf_counter()
        self.process = subprocess.Popen(
            [str(binary), '--broker-worker'], stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, env=environment)

        def read():
            try:
                for line in self.process.stdout:
                    received = time.perf_counter()
                    event = json.loads(line)
                    parsed = time.perf_counter()
                    if event['event'] == 'frame':
                        self.frame_notifications += 1
                    wire_bytes = len(line)
                    if event['event'] in ('frame_raw', 'frame_delta'):
                        width, height, byte_len = (event.get(key) for key in
                                                  ('width', 'height', 'byte_len'))
                        if (any(type(value) is not int for value in (width, height, byte_len))
                                or not (width > 0 and height > 0)
                                or event.get('format') != 'rgba8'
                                or not 0 <= byte_len <= 32 * 1024 * 1024
                                or width * height * 4 > 32 * 1024 * 1024):
                            raise ValueError('Invalid or oversized raw RGBA frame header')
                        delta = event['event'] == 'frame_delta'
                        if not delta and byte_len != width * height * 4:
                            raise ValueError('Invalid full RGBA byte count')
                        if delta:
                            rects = event.get('rects')
                            if not isinstance(rects, list) or len(rects) > 16:
                                raise ValueError('Invalid RGBA delta rectangles')
                            expected = 0
                            checked = []
                            for rect in rects:
                                x, y, w, h = (rect.get(key) for key in ('x', 'y', 'width', 'height'))
                                if (any(type(v) is not int for v in (x, y, w, h))
                                        or min(x, y) < 0 or min(w, h) <= 0
                                        or x + w > width or y + h > height):
                                    raise ValueError('RGBA delta rectangle out of bounds')
                                if any(x < a + c and a < x + w and y < b + d and b < y + h
                                       for a, b, c, d in checked):
                                    raise ValueError('Overlapping RGBA delta rectangles')
                                checked.append((x, y, w, h))
                                expected += w * h * 4
                            if expected != byte_len:
                                raise ValueError('Invalid RGBA delta payload length')
                            if event.get('base_id') is None:
                                if checked != [(0, 0, width, height)]:
                                    raise ValueError('Delta keyframe is not a full image')
                            elif (self.delta_base is None
                                  or self.delta_base[:3] != (event['base_id'], width, height)):
                                raise ValueError('RGBA delta base mismatch')
                        # Read exactly N bytes. Pixel bytes are not JSONL and may
                        # contain any value, including LF; there is no final LF.
                        remaining = byte_len
                        payload = bytearray()
                        while remaining:
                            chunk = self.process.stdout.read(remaining)
                            if not chunk:
                                raise EOFError('Truncated raw RGBA frame')
                            payload.extend(chunk)
                            remaining -= len(chunk)
                        event['_payload_received'] = time.perf_counter()
                        if delta:
                            if event.get('base_id') is None:
                                rgba = payload
                            else:
                                rgba = self.delta_base[3]
                                shift = event.get('scroll_y')
                                if shift is not None:
                                    if type(shift) is not int or not 0 < abs(shift) <= height // 2:
                                        raise ValueError('Invalid scroll hint')
                                    top = height - shift if shift > 0 else 0
                                    if checked[:1] != [(0, top, width, abs(shift))]:
                                        raise ValueError('Invalid exposed band')
                                    band = abs(shift) * width * 4
                                    if shift > 0:
                                        rgba[:-band] = rgba[band:]
                                    else:
                                        rgba[band:] = rgba[:-band]
                                offset = 0
                                for x, y, w, h in checked:
                                    for row in range(y, y + h):
                                        start = (row * width + x) * 4
                                        length = w * 4
                                        rgba[start:start + length] = payload[offset:offset + length]
                                        offset += length
                            frame_id = event.get('frame_id')
                            if type(frame_id) is not int or frame_id <= 0:
                                raise ValueError('Invalid RGBA delta identity')
                            self.delta_base = (frame_id, width, height, rgba)
                            event['_rgba_bytes'] = rgba
                        else:
                            event['_rgba_bytes'] = payload
                        wire_bytes += byte_len
                    self.lines += 1
                    self.stdout_bytes += wire_bytes
                    self.events.put((event, time.perf_counter(),
                                     milliseconds(parsed - received), wire_bytes))
            except BaseException as error:
                self.events.put(({'event': 'reader_error', 'message': str(error)},
                                 time.perf_counter(), 0, 0))
            self.events.put(({'event': 'eof'}, time.perf_counter(), 0, 0))

        threading.Thread(target=read, daemon=True).start()
        ready = self.wait(lambda event: event['event'] == 'ready')[0]
        self.startup_ms = milliseconds(time.perf_counter() - self.started)
        self.scroll_patches = ready.get('scroll_patches', False)
        self.renderer = ready.get('renderer', 'legacy binary: software context; GL name not reported')
        self.renderer_backend = ready.get('renderer_backend', 'software')
        self.refresh_rate_hz = ready.get('refresh_rate_hz')
        supported = ready.get('raw_frames', False)
        if transport == 'delta' and not ready.get('delta_frames', False):
            self.close()
            raise RuntimeError('This Servo binary does not advertise ready.delta_frames')
        if transport == 'raw' and not supported:
            self.close()
            raise RuntimeError('This Servo binary does not advertise ready.raw_frames')
        self.transport = ('delta' if transport == 'delta' else 'raw'
                          if transport == 'raw' or (transport == 'auto' and supported) else 'png')

    def send(self, command, **fields):
        self.sequence += 1
        started = time.perf_counter()
        self.process.stdin.write((json.dumps(dict(
            id=self.sequence, command=command, **fields)) + '\n').encode())
        self.process.stdin.flush()
        return self.sequence, started

    def wait(self, predicate, timeout=30):
        deadline = time.perf_counter() + timeout
        while True:
            try:
                event = self.events.get(timeout=max(.001, deadline - time.perf_counter()))
            except queue.Empty as error:
                raise TimeoutError('Servo response deadline exceeded') from error
            if event[0]['event'] in ('error', 'eof', 'reader_error', 'resource_request', 'navigation_requested'):
                raise RuntimeError(event[0])
            if predicate(event[0]):
                return event
            if time.perf_counter() >= deadline:
                raise TimeoutError('Servo response deadline exceeded')

    def capture_frame(self):
        if self.transport == 'delta':
            identifier, started = self.send('snapshot_delta', tab=1,
                                            base_id=self.delta_base[0] if self.delta_base else None)
            kind = 'frame_delta'
        elif self.transport == 'raw':
            identifier, started = self.send('snapshot_raw', tab=1)
            kind = 'frame_raw'
        else:
            identifier, started = self.send('screenshot', tab=1, live=True)
            kind = 'screenshot'
        event, received, json_parse_ms, wire_bytes = self.wait(
            lambda event: event['event'] == kind and event['id'] == identifier)
        return event, received, milliseconds(received - started), json_parse_ms, wire_bytes

    def snapshot(self):
        raw = self.transport in ('raw', 'delta')
        event, received, roundtrip_ms, json_parse_ms, wire_bytes = self.capture_frame()
        decode_start = time.perf_counter()
        payload = (event['_rgba_bytes'] if raw else
                   base64.b64decode(event['png_base64'], validate=True))
        decoded = time.perf_counter()
        if not raw and not payload.startswith(b'\x89PNG\r\n\x1a\n'):
            raise AssertionError('Invalid native PNG export')
        if event['width'] <= 0 or event['height'] <= 0:
            raise AssertionError('Invalid native frame dimensions')
        top_left = list(payload[:4]) if raw else png_top_left(payload)
        return dict(roundtrip_ms=roundtrip_ms,
                    transport_complete_ms=roundtrip_ms,
                    json_parse_ms=json_parse_ms,
                    base64_decode_ms=0 if raw else milliseconds(decoded - decode_start),
                    payload_bytes=len(payload), wire_bytes=wire_bytes,
                    payload_crc32=f'{zlib.crc32(payload):08x}',
                    full_image=(event.get('base_id') is None
                                if self.transport == 'delta' else True),
                    top_left_rgba=top_left,
                    width=event['width'], height=event['height'])

    def ping(self):
        identifier, started = self.send('ping')
        self.wait(lambda event: event['event'] == 'pong' and event['id'] == identifier)
        return milliseconds(time.perf_counter() - started)

    def close(self):
        if self.process.poll() is None:
            self.send('shutdown')
            try:
                self.process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
                raise
        if self.process.returncode != 0:
            raise AssertionError(f'Servo exited with {self.process.returncode}')


def benchmark(binary, name, width, height, samples, transport, warmup, renderer):
    worker = Worker(binary, transport, renderer)
    try:
        _, opened = worker.send('open', tab=1, url='https://render-bench.test/' + name,
                                html=fixture(name), width=width, height=height)
        worker.wait(lambda event: event['event'] == 'frame' and event['tab'] == 1)
        first_frame_ms = milliseconds(time.perf_counter() - opened)
        worker.wait(lambda event: event['event'] == 'load' and event.get('tab') == 1
                    and event['status'] == 'Complete')
        first_capture = worker.snapshot()
        first_snapshot_ms = milliseconds(time.perf_counter() - opened)
        # Establish actual DOM/layout readiness, independent of any blank initial frame.
        identifier, _ = worker.send('evaluate', tab=1, script='document.body.scrollHeight')
        evaluation = worker.wait(
            lambda event: event['event'] == 'evaluation' and event['id'] == identifier)[0]
        if next(iter(evaluation['value'].values())) <= height:
            raise AssertionError('Fixture did not lay out a scrollable document')
        # Both fixtures have a dark CSS background at (0, 0). Load Complete and
        # the first frame notification can still expose the initial white
        # backbuffer, especially when raw transport is much faster than PNG.
        current_capture = first_capture
        nonblank_probes = 0
        while current_capture['top_left_rgba'] == [255, 255, 255, 255]:
            if time.perf_counter() - opened >= 5:
                raise AssertionError('Fixture background did not paint within five seconds')
            time.sleep(.002)
            current_capture = worker.snapshot()
            nonblank_probes += 1
        nonblank_snapshot_ms = milliseconds(time.perf_counter() - opened)
        # Warm up; report no shader/disk cache as a false cold-start claim.
        for _ in range(warmup):
            worker.snapshot()
        captures = [worker.snapshot() for _ in range(samples)]
        pings = [worker.ping() for _ in range(samples)]
        idle_frames = worker.frame_notifications
        idle_started = time.perf_counter()
        time.sleep(.1)
        idle_ms = milliseconds(time.perf_counter() - idle_started)
        idle_frames = worker.frame_notifications - idle_frames
        scroll_captures = []
        scroll_ys = []
        previous_crc = captures[-1]['payload_crc32']
        changed_crcs = []
        for index in range(samples):
            _, started = worker.send('scroll', tab=1, x=width / 2, y=height / 2,
                                     dx=0, dy=96 if index < samples // 2 else -96)
            identifier, _ = worker.send('evaluate', tab=1, script='window.scrollY')
            evaluation = worker.wait(
                lambda event: event['event'] == 'evaluation' and event['id'] == identifier)[0]
            scroll_ys.append(next(iter(evaluation['value'].values())))
            capture = worker.snapshot()
            capture['scroll_to_capture_ms'] = milliseconds(time.perf_counter() - started)
            # JS scrollY can commit before the compositor paints that position.
            # Keep the first-capture metric for before/after comparability, and
            # separately wait until pixel content actually differs.
            changed_capture = capture
            attempts = 1
            while changed_capture['payload_crc32'] == previous_crc:
                if time.perf_counter() - started >= 2:
                    raise AssertionError('Scroll did not produce changed pixels within two seconds')
                time.sleep(.002)
                changed_capture = worker.snapshot()
                attempts += 1
            capture['scroll_to_changed_capture_ms'] = milliseconds(time.perf_counter() - started)
            capture['changed_capture_attempts'] = attempts
            capture['changed_capture_wire_bytes'] = changed_capture['wire_bytes']
            capture['changed_capture_full_image'] = changed_capture['full_image']
            previous_crc = changed_capture['payload_crc32']
            changed_crcs.append(previous_crc)
            scroll_captures.append(capture)
        if max(scroll_ys) <= 0:
            raise AssertionError('Native scroll input did not move the document')
        if len({capture['payload_crc32'] for capture in scroll_captures}) <= 1:
            raise AssertionError('Scroll coordinates changed but captured pixels did not')
        return dict(
            fixture=name, fixture_sha256=hashlib.sha256(fixture(name).encode()).hexdigest(),
            viewport=[width, height], samples=samples, warmup_captures=warmup,
            transport=worker.transport, startup_ms=worker.startup_ms,
            renderer=worker.renderer, renderer_backend=worker.renderer_backend,
            open_to_first_frame_notification_ms=first_frame_ms,
            open_to_first_snapshot_ms=first_snapshot_ms, first_snapshot=first_capture,
            open_to_nonblank_fixture_snapshot_ms=nonblank_snapshot_ms,
            nonblank_probe_captures=nonblank_probes,
            snapshot={key: distribution([capture[key] for capture in captures]) for key in
                      ('roundtrip_ms', 'json_parse_ms', 'base64_decode_ms', 'payload_bytes', 'wire_bytes')},
            scroll={key: distribution([capture[key] for capture in scroll_captures]) for key in
                    ('roundtrip_ms', 'scroll_to_capture_ms', 'scroll_to_changed_capture_ms',
                     'changed_capture_attempts', 'payload_bytes', 'wire_bytes',
                     'changed_capture_wire_bytes')},
            confirmed_scroll_full_images=sum(capture['changed_capture_full_image']
                                             for capture in scroll_captures),
            ping_roundtrip_ms=distribution(pings), scroll_y_samples=scroll_ys,
            distinct_snapshot_payloads=len({capture['payload_crc32'] for capture in captures}),
            distinct_scroll_payloads=len({capture['payload_crc32'] for capture in scroll_captures}),
            distinct_confirmed_scroll_payloads=len(set(changed_crcs)),
            idle_window_ms=idle_ms, idle_frame_notifications=idle_frames,
            protocol_stdout_bytes=worker.stdout_bytes,
        )
    finally:
        worker.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--samples', type=int, default=24)
    parser.add_argument('--width', type=int, default=1312)
    parser.add_argument('--height', type=int, default=788)
    parser.add_argument('--fixture', choices=['article', 'cards', 'all'], default='all')
    parser.add_argument('--transport', choices=['auto', 'png', 'raw', 'delta'], default='auto')
    parser.add_argument('--warmup', type=int, default=3)
    parser.add_argument('--renderer', choices=['software', 'auto'], default='software')
    parser.add_argument('--build-profile', choices=['dev', 'browser', 'release', 'unknown'])
    arguments = parser.parse_args()
    if arguments.samples < 2:
        parser.error('--samples must be at least 2')
    if arguments.warmup < 0:
        parser.error('--warmup must not be negative')
    binary = arguments.binary.resolve()
    profile = arguments.build_profile or {
        'debug': 'dev', 'browser': 'browser', 'release': 'release',
    }.get(binary.parent.name, 'unknown')
    results = {
        'schema': 1,
        'measured_at_utc': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()),
        'binary': str(binary),
        'binary_sha256': hashlib.file_digest(binary.open('rb'), 'sha256').hexdigest(),
        'binary_build_profile': profile,
        'platform': platform.platform(),
        'cpu_count': os.cpu_count(),
        'renderer_requested': arguments.renderer,
        'renderer_note': 'Actual GL renderer and backend are recorded per fixture; shader disk cache disabled.',
        'transport_requested': arguments.transport,
        'notes': [
            'Local supplied HTML/CSS/JavaScript fixtures, real Servo; no sockets or Internet.',
            'Performance is host-specific; this is not a comparison with competing browsers.',
            'Snapshot roundtrip includes paint/readback/encoding/pipe and Python JSON parse.',
            'Scroll-to-capture includes a JS scrollY read for correctness before capture.',
            'Pixel payload CRCs must vary while scrolling; CRC work is outside snapshot roundtrip but inside scroll-to-capture.',
            'Changed-capture latency additionally retries until pixels differ from the previous position; each retry includes a 2ms scheduling pause.',
            'First frame is an asynchronous notification; it may precede document readiness.',
            'The first capture may still be blank even after Load Complete; this is not a first-contentful-paint metric.',
            'Steady timing begins only after the fixture dark background has replaced the initial white backbuffer, then warmup captures.',
            'PNG mode includes PNG compression/base64; raw mode is binary RGBA after a bounded JSON header.',
            'Python parsing/decoding are measured, desktop upload is not.',
            f'Binary build profile: {profile}. This benchmark does not establish a market-wide performance ranking.',
        ],
        'fixtures': [],
    }
    names = ['article', 'cards'] if arguments.fixture == 'all' else [arguments.fixture]
    for name in names:
        result = benchmark(binary, name, arguments.width, arguments.height, arguments.samples,
                           arguments.transport, arguments.warmup, arguments.renderer)
        results['fixtures'].append(result)
        print(f"{name}: capture p50={result['snapshot']['roundtrip_ms']['p50']} ms; "
              f"p95={result['snapshot']['roundtrip_ms']['p95']} ms; "
              f"scroll p50={result['scroll']['scroll_to_capture_ms']['p50']} ms", flush=True)
    arguments.output.parent.mkdir(parents=True, exist_ok=True)
    arguments.output.write_text(json.dumps(results, indent=2) + '\n')


if __name__ == '__main__':
    main()
