#!/usr/bin/env python3
"""Measure native decoded-image animation pixels, without network or GSAP downloads.

This worker-level benchmark includes native rendering, readback, RAW/delta stdout
transport and Python observation. It does not measure DMA-BUF presentation, screen
refresh, desktop texture upload or GSAP itself. JavaScript counters only diagnose
image decoding and animation scheduling; actual visual changes come from pixels.
"""
import argparse
import base64
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import statistics
import struct
import time
import zlib

from render_bench import Worker


FIXTURE = Path(__file__).parent / 'fixtures' / 'image-animations.html'
LANES = ('css', 'raf', 'tiles')


def large_background():
    """Generate one deterministic, original grayscale PNG without a disk asset."""
    width, height = 5150, 3433
    compressor = zlib.compressobj(6)
    compressed = bytearray()
    # Repeatable grayscale bands are intentionally unsaturated: they cannot
    # match the colored stripes used by the independent bitmap observer.
    rows = [bytes(58 + ((x // 23 + phase) % 139) for x in range(width))
            for phase in range(139)]
    for y in range(height):
        compressed.extend(compressor.compress(b'\0' + rows[(y // 17) % 139]))
    compressed.extend(compressor.flush())
    def chunk(kind, payload):
        return (struct.pack('>I', len(payload)) + kind + payload
                + struct.pack('>I', zlib.crc32(kind + payload)))
    png = (b'\x89PNG\r\n\x1a\n'
           + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 0, 0, 0, 0))
           + chunk(b'IDAT', compressed) + chunk(b'IEND', b''))
    return dict(source='data:image/png;base64,' + base64.b64encode(png).decode('ascii'),
                metadata=dict(width=width, height=height, color_type='grayscale8',
                              rgba_decoded_bytes=width * height * 4,
                              encoded_bytes=len(png), source_sha256=hashlib.sha256(png).hexdigest()))


def with_large_background(document, payload):
    """Keep a single URI in CSS; a real Image preloads that same native key."""
    style = ('\n:root{--genez-large-background:url("' + payload['source']
             + '")}\n.lane{background-image:var(--genez-large-background);background-size:cover}\n')
    document = document.replace('</style>', style + '</style>', 1)
    script = r'''<script>
    (()=>{
      const state=window.__genezLargeBackground={enabled:true,loaded:false,decoded:false,
        decodeSupported:typeof HTMLImageElement.prototype.decode==='function',natural:[0,0],error:null};
      const source=getComputedStyle(document.documentElement).getPropertyValue('--genez-large-background').trim();
      const uri=source.slice(4,-1).replace(/^["']|["']$/g,'');
      const image=new Image();
      // Retain the actual image throughout the case. No image API is replaced.
      window.__genezLargeBackgroundImage=image;
      image.onload=()=>{state.loaded=true;state.natural=[image.naturalWidth,image.naturalHeight]};
      image.onerror=()=>{state.error='Native large background image load failed'};
      image.src=uri;
      if(state.decodeSupported) image.decode().then(()=>{state.decoded=true},error=>{state.error=String(error)});
    })();
    </script>'''
    return document.replace('</html>', script + '\n</html>', 1)


def distribution(values):
    if not values:
        return None
    ordered = sorted(values)
    return dict(samples=len(ordered), min=round(ordered[0], 3),
                p50=round(statistics.median(ordered), 3),
                p95=round(ordered[math.ceil(len(ordered) * .95) - 1], 3),
                p99=round(ordered[math.ceil(len(ordered) * .99) - 1], 3),
                max=round(ordered[-1], 3), mean=round(statistics.mean(ordered), 3))


def region_rects(width, height):
    lane_height = (height - 160) // 3
    return {name: (32, 64 + index * (lane_height + 16), width - 64, lane_height)
            for index, name in enumerate(LANES)}


def marker_matches(name, red, green, blue):
    if name == 'css':
        return red > 90 and blue > 80 and green < red * .55 and green < blue * .6
    if name == 'raf':
        return green > 90 and blue > 90 and red < green * .5
    return red > 120 and green > 80 and blue < green * .55 and green < red * .93


def inspect_pixels(event):
    """CRC all lane pixels and locate stripes encoded inside actual PNGs."""
    pixels = memoryview(event['_rgba_bytes'])
    stride = event['width'] * 4
    result = {}
    for name, (x, y, width, height) in region_rects(event['width'], event['height']).items():
        crc = 0
        for row in range(y, y + height):
            start = row * stride + x * 4
            crc = zlib.crc32(pixels[start:start + width * 4], crc)
        offset = (y + height // 2) * stride
        runs = []
        start = None
        for column in range(x, x + width):
            index = offset + column * 4
            if marker_matches(name, pixels[index], pixels[index + 1], pixels[index + 2]):
                if start is None:
                    start = column
            elif start is not None:
                if column - start >= 4:
                    runs.append([start, column])
                start = None
        if start is not None and x + width - start >= 4:
            runs.append([start, x + width])
        result[name] = dict(crc32=f'{crc:08x}', marker_runs=runs,
                            center_x=(runs[0][0] + runs[0][1]) / 2 if runs else None)
    return result


class ImageWorker(Worker):
    def __init__(self, *arguments):
        self.console = []
        self.large_background = False
        super().__init__(*arguments)

    def wait(self, predicate, timeout=30):
        def observe(event):
            if event['event'] == 'console' and len(self.console) < 64:
                self.console.append(event)
            return predicate(event)
        return super().wait(observe, timeout)

    def evaluate(self, script):
        identifier, _ = self.send('evaluate', tab=1, script=script)
        return self.wait(lambda event: event['event'] == 'evaluation'
                         and event['id'] == identifier)[0]['value']

    def state(self):
        script = ('JSON.stringify(Object.assign(window.__genezImages.status(),'
                  '{largeBackground:window.__genezLargeBackground}))' if self.large_background
                  else 'JSON.stringify(window.__genezImages.status())')
        return json.loads(self.evaluate(script)['String'])

    def open_fixture(self, mode, width, height, decoding, promotion, background=None):
        url = (f'https://image-animations.test/fixture?mode={mode}'
               f'&decoding={decoding}&promotion={promotion}')
        document = FIXTURE.read_text()
        if background:
            self.large_background = True
            document = with_large_background(document, background)
        started = time.perf_counter()
        self.send('open', tab=1, url=url, html=document, width=width, height=height)
        self.wait(lambda event: event['event'] == 'load' and event.get('tab') == 1
                  and event['status'] == 'Complete')
        deadline = time.perf_counter() + 15
        while True:
            event, _, _, _, _ = self.capture_frame()
            state = self.state()
            complete = state['loaded'] + state['failed'] == state['imageCount']
            decoded = (not state['decodeSupported']
                       or state['decoded'] + len(state['decodeErrors']) == state['imageCount'])
            large = state.get('largeBackground')
            if large and large.get('error'):
                raise RuntimeError('Native large background image failed: ' + large['error'])
            large_ready = (not background or (large and large['loaded']
                           and large['natural'] == [5150, 3433]
                           and (not large['decodeSupported'] or large['decoded'])))
            visible = inspect_pixels(event)
            if (complete and decoded and large_ready
                    and all(visible[name]['center_x'] is not None for name in LANES)):
                return round((time.perf_counter() - started) * 1000, 3)
            if time.perf_counter() >= deadline:
                raise TimeoutError(f'Images were not loaded, decoded and painted: {state}')
            time.sleep(.005)


def visual_summary(samples, name, animated):
    previous = samples[0]
    last_change = previous['t_ms']
    intervals = []
    changes = 0
    positions = []
    steps = []
    distinct = set()
    for sample in samples:
        current = sample['regions'][name]
        distinct.add(current['crc32'])
        if current['center_x'] is not None:
            positions.append(current['center_x'])
        old = previous['regions'][name]
        if current['crc32'] != old['crc32']:
            intervals.append(sample['t_ms'] - last_change)
            last_change = sample['t_ms']
            changes += 1
        if current['center_x'] is not None and old['center_x'] is not None:
            steps.append(abs(current['center_x'] - old['center_x']))
        previous = sample
    duration = samples[-1]['t_ms'] - samples[0]['t_ms']
    gaps = intervals + [samples[-1]['t_ms'] - last_change]
    return dict(expected_to_animate=animated, distinct_pixel_states=len(distinct),
                changed_frames=changes,
                visual_updates_per_second=round(changes * 1000 / duration, 3) if duration else 0,
                change_interval_ms=distribution(intervals),
                longest_without_pixel_change_ms=round(max(gaps), 3),
                intervals_over_50ms=sum(value > 50 for value in gaps),
                intervals_over_100ms=sum(value > 100 for value in gaps),
                intervals_over_250ms=sum(value > 250 for value in gaps),
                position_step_px=distribution(steps),
                observed_center_range_px=[min(positions), max(positions)] if positions else None,
                missing_marker_frames=sum(sample['regions'][name]['center_x'] is None for sample in samples))


def native_clicks(worker, count, width, height):
    # The visual-cadence measurements are already complete. Freeze the real
    # rendered transforms for the separate functional pointer check: otherwise
    # a bitmap can move between its captured stripe and pointer dispatch.
    # CSS cascade rules preserve native image painting and native hit-testing;
    # no animation API, clock, input dispatch or click counter is replaced.
    frozen = json.loads(worker.evaluate(r'''JSON.stringify((()=>{
      const selectors=['#cssImage','#rafImage','#tiles'];
      const values=selectors.map(selector=>{
        const style=getComputedStyle(document.querySelector(selector));
        return {selector,transform:style.transform,opacity:style.opacity};
      });
      const sheet=document.createElement('style');
      sheet.textContent=values.map(value=>value.selector+
        '{animation-play-state:paused!important;transform:'+value.transform+
        '!important;opacity:'+value.opacity+'!important}').join('\n');
      document.head.appendChild(sheet);
      return {method:'Native computed transform/opacity frozen by CSS cascade after sampling',values};
    })())''')['String'])
    deadline = time.perf_counter() + 5
    previous = None
    stable = 0
    while time.perf_counter() < deadline:
        event, _, _, _, _ = worker.capture_frame()
        visual = inspect_pixels(event)
        signature = tuple(visual[name]['crc32'] for name in LANES)
        stable = stable + 1 if signature == previous else 1
        previous = signature
        if stable == 3:
            break
        time.sleep(.02)
    if stable < 3:
        raise AssertionError('Native image pixels did not stabilize for the separate pointer checks')
    attempts = []
    before_all = worker.state()['hits']
    rects = region_rects(width, height)
    for index in range(count):
        # Half fixed native button; half image targets located from RGBA, never
        # element.click(), elementFromPoint(), or coordinates returned by JS.
        kind = ('static', 'css', 'static', 'raf')[index % 4]
        event, _, _, _, _ = worker.capture_frame()
        if kind == 'static':
            x, y = width - 122, height - 26
        else:
            x = inspect_pixels(event)[kind]['center_x']
            rect = rects[kind]
            y = rect[1] + rect[3] // 2
            if x is None:
                attempts.append(dict(target=kind, acknowledged=False, reason='bitmap stripe invisible'))
                continue
        before = worker.state()['hits'][kind]
        started = time.perf_counter()
        for action in ('down', 'up'):
            identifier, _ = worker.send('pointer', tab=1, x=x, y=y, action=action)
            worker.wait(lambda event: event['event'] == 'accepted' and event['id'] == identifier)
        deadline = time.perf_counter() + .5
        after = worker.state()['hits'][kind]
        while after == before and time.perf_counter() < deadline:
            time.sleep(.004)
            after = worker.state()['hits'][kind]
        attempts.append(dict(target=kind, x=x, y=y, before=before, after=after,
                             acknowledged=after == before + 1,
                             dispatch_and_observation_ms=round((time.perf_counter() - started) * 1000, 3)))
    after_all = worker.state()['hits']
    actual = sum(after_all[kind] - before_all[kind] for kind in before_all)
    return dict(expected=count, actual=actual,
                passed=actual == count and all(item['acknowledged'] for item in attempts),
                animation_state=frozen,
                dispatch_and_observation_ms=distribution([
                    item['dispatch_and_observation_ms'] for item in attempts
                    if 'dispatch_and_observation_ms' in item]), attempts=attempts)


def benchmark(binary, mode, capture_mode, arguments):
    worker = ImageWorker(binary, arguments.transport, arguments.renderer)
    try:
        first_images_ms = worker.open_fixture(mode, arguments.width, arguments.height,
                                              arguments.decoding, arguments.promotion,
                                              arguments.large_background_payload)
        warmup_until = time.perf_counter() + arguments.warmup
        while time.perf_counter() < warmup_until:
            worker.capture_frame()
            time.sleep(1 / arguments.hz)
        before = worker.state()
        initial_bytes = worker.stdout_bytes
        initial_notifications = worker.frame_notifications
        # Capturing can itself expose the next invalidation. Take the cursor
        # before that request, or the first pending edge may be silently lost
        # and an event-driven consumer would never request another frame.
        notification_cursor = initial_notifications
        event, _, _, _, _ = worker.capture_frame()
        samples = [dict(t_ms=0, regions=inspect_pixels(event))]
        started = time.perf_counter()
        next_capture = started
        captures = []
        missed_slots = 0
        while time.perf_counter() - started < arguments.seconds:
            if capture_mode == 'events' and worker.frame_notifications <= notification_cursor:
                time.sleep(.001)
                continue
            delay = min(max(0, next_capture - time.perf_counter()),
                        max(0, arguments.seconds - (time.perf_counter() - started)))
            time.sleep(delay)
            if time.perf_counter() - started >= arguments.seconds:
                break
            notification_cursor = worker.frame_notifications
            event, received, latency, _, wire_bytes = worker.capture_frame()
            inspection_started = time.perf_counter()
            regions = inspect_pixels(event)
            inspection_ms = (time.perf_counter() - inspection_started) * 1000
            sample = dict(t_ms=round((received - started) * 1000, 3), capture_ms=latency,
                          inspection_ms=round(inspection_ms, 3), wire_bytes=wire_bytes, regions=regions)
            samples.append(sample)
            captures.append(sample)
            next_capture += 1 / arguments.hz
            while next_capture < time.perf_counter():
                next_capture += 1 / arguments.hz
                missed_slots += 1
        duration_ms = round((time.perf_counter() - started) * 1000, 3)
        samples.append(dict(samples[-1], t_ms=duration_ms))
        after = worker.state()
        expected = dict(css=mode in ('css', 'combined'), raf=mode in ('raf', 'combined'),
                        tiles=mode != 'static')
        visual = {name: visual_summary(samples, name, expected[name]) for name in LANES}
        failures = []
        if after['loaded'] != after['imageCount'] or after['failed']:
            failures.append('One or more actual PNG images failed to load')
        if any(size != [1024, 512] for size in after['naturalSizes']):
            failures.append('Decoded bitmap natural dimensions do not match the fixture')
        if after['decodeErrors']:
            failures.append('Native HTMLImageElement.decode() rejected an image')
        if after['badRafTimestamps']:
            failures.append('Non-monotonic rAF timestamps')
        for name, item in visual.items():
            if expected[name] and item['distinct_pixel_states'] < 3:
                failures.append(f'{name}: fewer than three actual visual image states')
            if not expected[name] and item['distinct_pixel_states'] != 1:
                failures.append(f'{name}: static image unexpectedly changed pixels')
            if item['missing_marker_frames']:
                failures.append(f'{name}: bitmap marker missing from captured pixels')
            if arguments.assert_max_freeze_ms and expected[name]:
                if item['longest_without_pixel_change_ms'] > arguments.assert_max_freeze_ms:
                    failures.append(f'{name}: observed pixel freeze exceeds requested limit')
        result = dict(mode=mode, capture_mode=capture_mode,
                      renderer=worker.renderer, renderer_backend=worker.renderer_backend,
                      native_refresh_rate_hz=worker.refresh_rate_hz,
                      transport=worker.transport, first_images_visible_ms=first_images_ms,
                      duration_ms=duration_ms, capture_count=len(captures),
                      captured_frames_per_second=round(len(captures) * 1000 / duration_ms, 3),
                      requested_capture_hz=arguments.hz, missed_capture_slots=missed_slots,
                      capture_roundtrip_ms=distribution([sample['capture_ms'] for sample in captures]),
                      capture_interval_ms=distribution([b['t_ms'] - a['t_ms']
                                                        for a, b in zip(captures, captures[1:])]),
                      pixel_observer_cpu_ms=distribution([sample['inspection_ms'] for sample in captures]),
                      protocol_bytes_during_sampling=worker.stdout_bytes - initial_bytes,
                      frame_notifications=worker.frame_notifications - initial_notifications,
                      visual=visual, javascript_before=before, javascript_after=after,
                      decode_duration_ms_diagnostic=distribution(after['decodeDurations']))
        if arguments.clicks:
            clicks = native_clicks(worker, arguments.clicks, arguments.width, arguments.height)
            result['native_pointer_clicks'] = clicks
            if not clicks['passed']:
                failures.append(f'Native pointer count {clicks["actual"]}/{clicks["expected"]}')
        result.update(failures=failures, passed=not failures, console=worker.console)
        if arguments.samples:
            result['samples'] = samples
        return result
    finally:
        worker.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--seconds', type=float,
                        default=float(os.environ.get('GENEZ_IMAGE_BENCH_SECONDS', '6')))
    parser.add_argument('--warmup', type=float, default=1)
    parser.add_argument('--hz', type=float, default=60)
    parser.add_argument('--mode', choices=['static', 'css', 'raf', 'combined', 'all'], default='all')
    parser.add_argument('--capture-mode', choices=['poll', 'events', 'both'], default='poll')
    parser.add_argument('--renderer', choices=['software', 'auto'], default='software')
    parser.add_argument('--transport', choices=['raw', 'delta'], default='raw')
    parser.add_argument('--decoding', choices=['async', 'sync', 'auto'], default='async')
    parser.add_argument('--promotion', choices=['auto', 'transform'], default='transform')
    parser.add_argument('--width', type=int, default=1920)
    parser.add_argument('--height', type=int, default=1080)
    parser.add_argument('--4k', dest='four_k', action='store_true')
    parser.add_argument('--large-background', action='store_true',
                        help='Shared native 5150x3433 grayscale PNG CSS background (~67 MiB RGBA)')
    parser.add_argument('--clicks', type=int, default=0,
                        help='Optional native pointer checks after sampling, e.g. --clicks 100')
    parser.add_argument('--build-profile', default='unknown')
    parser.add_argument('--samples', action='store_true', help='Include per-frame pixel observations')
    parser.add_argument('--assert-live', action='store_true')
    parser.add_argument('--assert-max-freeze-ms', type=float, default=0,
                        help='Optional budget; readback and observer time are included')
    arguments = parser.parse_args()
    if arguments.four_k:
        arguments.width, arguments.height = 3840, 2160
    if arguments.seconds < 2 or arguments.warmup < 0 or not 1 <= arguments.hz <= 240:
        parser.error('Use at least two seconds, nonnegative warmup, and a target from 1 to 240 Hz')
    if (arguments.width < 960 or arguments.height < 720 or max(arguments.width, arguments.height) > 4096
            or arguments.width * arguments.height * 4 > 32 * 1024 * 1024):
        parser.error('Use at least 960x720; dimensions <=4096 and RGBA frame <=32 MiB')
    if not 0 <= arguments.clicks <= 10000 or arguments.assert_max_freeze_ms < 0:
        parser.error('Use 0..10000 native clicks and a nonnegative freeze budget')
    binary = arguments.binary.resolve()
    arguments.large_background_payload = large_background() if arguments.large_background else None
    with binary.open('rb') as executable:
        digest = hashlib.file_digest(executable, 'sha256').hexdigest()
    report = dict(schema=1, measured_at_utc=time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()),
                  binary=str(binary), binary_sha256=digest, binary_size_bytes=binary.stat().st_size,
                  binary_build_profile=arguments.build_profile,
                  fixture_sha256=hashlib.sha256(FIXTURE.read_bytes()).hexdigest(),
                  observer_sha256=hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
                  platform=platform.platform(), cpu_count=os.cpu_count(),
                  viewport=[arguments.width, arguments.height], renderer_requested=arguments.renderer,
                  validation_scope='Worker-level actual PNG decode, CSS/rAF native image pixels, RAW/delta transport and pointer hit-testing.',
                  notes=[
                      'Ten real HTMLImageElement instances share three deterministic embedded RGB8 PNG bitmaps, each 1024x512.',
                      'Image stripes are encoded bitmap pixels. Region CRCs and observed stripe positions determine visual cadence independently of JS counters.',
                      'rAF applies GSAP-like cubic easing to native transforms and opacity. The GSAP package itself is not part of this offline fixture.',
                      'Includes native render/readback, stdout transport and Python processing; excludes application GPU sharing, desktop presentation and physical display timing.',
                      'The observer and synchronous readback limit measured cadence; pixel_observer_cpu_ms quantifies additional Python work.',
                      'Poll captures can mask missed invalidations; events captures follow worker frame notifications. Static events mode may produce no further captures.',
                      'Warmup excludes decoding and first-visible latency from steady-state samples. Native decode counters and durations remain diagnostics.',
                      'Optional native pointer checks run after sampling with computed image transforms and opacity frozen by CSS; each requested click is dispatched once.',
                      'Use --seconds 20 (or GENEZ_IMAGE_BENCH_SECONDS=20) for longer ABBA comparisons, and --clicks 100 for native hit-testing.',
                  ], cases=[])
    if arguments.large_background_payload:
        report['large_background'] = arguments.large_background_payload['metadata']
        report['effective_fixture_sha256'] = hashlib.sha256(
            with_large_background(FIXTURE.read_text(), arguments.large_background_payload).encode()).hexdigest()
        report['notes'].append('One generated grayscale PNG data URI is shared by three CSS background-size:cover lanes; a real Image load/decode completes before warmup.')
    modes = ['static', 'css', 'raf', 'combined'] if arguments.mode == 'all' else [arguments.mode]
    capture_modes = ['poll', 'events'] if arguments.capture_mode == 'both' else [arguments.capture_mode]
    for capture_mode in capture_modes:
        for mode in modes:
            case = benchmark(binary, mode, capture_mode, arguments)
            report['cases'].append(case)
            print(capture_mode, mode,
                  {name: item['visual_updates_per_second'] for name, item in case['visual'].items()},
                  'failures:', case['failures'], flush=True)
            arguments.output.parent.mkdir(parents=True, exist_ok=True)
            arguments.output.write_text(json.dumps(report, indent=2) + '\n')
    if arguments.assert_live and any(not case['passed'] for case in report['cases']):
        raise SystemExit(1)


if __name__ == '__main__':
    main()
