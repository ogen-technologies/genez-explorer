#!/usr/bin/env python3
"""Observe real animation pixels and native hit-tests over several seconds.

This supplements the static render benchmark. JS counters are diagnostic only:
visual cadence and freezes are computed independently from native RGBA pixels.
No HTTP server, sockets, element.click() or replacement Web API is used.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import time
import zlib

from render_bench import Worker, distribution, milliseconds


FIXTURE = Path(__file__).parent / 'fixtures' / 'animations.html'
REPLACEMENT = '''<!doctype html><title>Replacement document</title>
  <style>body{margin:0;background:#112233}
  button{position:absolute;left:40px;top:80px;width:200px;height:72px;background:#80caff}</style>
  <button id=hit>Replacement document</button><script>window.hits=0;
  window.pointerEvents=[];
  for(const type of ['pointerdown','pointerup','mousedown','mouseup','click'])
    document.addEventListener(type,event=>pointerEvents.push({type,target:event.target.id,x:event.clientX,y:event.clientY}),true);
  document.getElementById('hit').onclick=()=>hits++;</script>'''
REGIONS = {
    'raf_dom': (32, 80, 896, 80),
    'css_transform': (32, 192, 896, 80),
    'canvas2d': (32, 304, 896, 80),
    'webgl': (32, 416, 896, 80),
    'web_animations': (32, 528, 896, 80),
}


class AnimationWorker(Worker):
    def __init__(self, *args):
        self.console = []
        self.capabilities = {}
        super().__init__(*args)

    def wait(self, predicate, timeout=30):
        def observe(event):
            if event['event'] == 'ready':
                self.capabilities = {name: event.get(name, False) for name in
                                     ('web_animations', 'webgl', 'focus_events')}
            if event['event'] == 'console' and len(self.console) < 64:
                self.console.append(event)
            return predicate(event)
        return super().wait(observe, timeout)

    def evaluate(self, script):
        identifier, _ = self.send('evaluate', tab=1, script=script)
        return self.wait(lambda event: event['event'] == 'evaluation'
                         and event['id'] == identifier)[0]['value']

    def state(self):
        result = self.evaluate('JSON.stringify(window.__genezAnimations.status())')
        return json.loads(result['String'])

    def capture(self):
        event, received, latency, _, _ = self.capture_frame()
        return event, received, latency

    def open_fixture(self, mode, width=960, height=768):
        self.send('open', tab=1, url=f'https://animations.test/fixture?mode={mode}',
                  html=FIXTURE.read_text(), width=width, height=height,
                  resources=[dict(url='/replacement', content_type='text/html; charset=utf-8',
                                  body=REPLACEMENT)])
        self.wait(lambda event: event['event'] == 'load' and event.get('tab') == 1
                  and event['status'] == 'Complete')
        deadline = time.monotonic() + 10
        while True:
            event, _, _ = self.capture()
            if event['_rgba_bytes'][:4] != b'\xff\xff\xff\xff':
                break
            if time.monotonic() >= deadline:
                raise TimeoutError('Animation fixture did not replace the blank initial frame')
            time.sleep(.004)


def color_matches(name, red, green, blue):
    if name == 'raf_dom':
        return red < 80 and green > 160 and blue > 170
    if name == 'css_transform':
        return red > 160 and green < 130 and blue > 160
    if name == 'canvas2d':
        return red < 120 and green > 180 and blue < 180
    if name == 'web_animations':
        return 80 < red < 150 and 100 < green < 180 and blue > 180
    return red > 180 and 60 < green < 210 and blue < 100


def inspect_pixels(event):
    pixels = event['_rgba_bytes']
    stride = event['width'] * 4
    result = {}
    for name, (x, y, width, height) in REGIONS.items():
        crc = 0
        for row in range(y, y + height):
            start = row * stride + x * 4
            crc = zlib.crc32(memoryview(pixels)[start:start + width * 4], crc)
        row_start = (y + height // 2) * stride
        matching = [column for column in range(x, x + width)
                    if color_matches(name, *pixels[row_start + column * 4:
                                                   row_start + column * 4 + 3])]
        result[name] = dict(crc32=f'{crc:08x}',
                            center_x=(matching[0] + matching[-1] + 1) / 2 if matching else None)
    return result


def visual_summary(samples, name, expected):
    changes = []
    change_intervals = []
    steps = []
    last_change = samples[0]['t_ms']
    previous = samples[0]
    distinct = {sample['regions'][name]['crc32'] for sample in samples}
    positions = [sample['regions'][name]['center_x'] for sample in samples
                 if sample['regions'][name]['center_x'] is not None]
    for sample in samples[1:]:
        old = previous['regions'][name]
        current = sample['regions'][name]
        if current['crc32'] != old['crc32']:
            changes.append(sample['t_ms'])
            change_intervals.append(sample['t_ms'] - last_change)
            last_change = sample['t_ms']
        if old['center_x'] is not None and current['center_x'] is not None:
            steps.append(abs(current['center_x'] - old['center_x']))
        previous = sample
    duration = samples[-1]['t_ms'] - samples[0]['t_ms']
    gaps = change_intervals + [samples[-1]['t_ms'] - last_change]
    longest = max(gaps)
    return dict(expected_to_animate=expected, distinct_pixel_states=len(distinct),
                changed_frames=len(changes),
                visual_updates_per_second=round(len(changes) * 1000 / duration, 3),
                longest_without_pixel_change_ms=round(longest, 3),
                freeze_over_250ms=expected and longest > 250,
                change_interval_ms=distribution(change_intervals) if change_intervals else None,
                position_step_px=distribution(steps) if steps else None,
                observed_center_range_px=[min(positions), max(positions)] if positions else None,
                missing_marker_frames=sum(sample['regions'][name]['center_x'] is None
                                          for sample in samples))


def click_at(worker, x, y):
    for action in ('down', 'up'):
        identifier, _ = worker.send('pointer', tab=1, x=x, y=y, action=action)
        worker.wait(lambda event: event['event'] == 'accepted' and event['id'] == identifier)


def native_clicks(worker, count=12):
    results = {}
    for key, region in (('raf', 'raf_dom'), ('css', 'css_transform'),
                        ('waapi', 'web_animations')):
        state = worker.state()
        if key == 'waapi' and not state['waapiListenerRegistered']:
            results[key] = dict(supported=False, expected=count, actual=None,
                                passed=None, reason=state['waapiError'])
            continue
        initial = state['hits'][key]
        attempts = []
        for _ in range(count):
            event, _, _ = worker.capture()
            visual = inspect_pixels(event)[region]
            center = visual['center_x']
            if center is None:
                attempts.append(dict(marker_visible=False, acknowledged=False))
                continue
            before = worker.state()['hits'][key]
            click_at(worker, center, REGIONS[region][1] + 40)
            deadline = time.monotonic() + .2
            after = worker.state()['hits'][key]
            while after == before and time.monotonic() < deadline:
                time.sleep(.004)
                after = worker.state()['hits'][key]
            attempts.append(dict(marker_visible=True, x=center, before=before, after=after,
                                 acknowledged=after == before + 1))
            time.sleep(.025)
        actual = worker.state()['hits'][key] - initial
        results[key] = dict(supported=True, expected=count, actual=actual, passed=actual == count,
                            attempts=attempts)

    # Keep the same live page, resize its compositor surface, then hit a fixed
    # native button. Evaluations only read counters and never activate buttons.
    worker.send('resize', tab=1, width=1040, height=800)
    deadline = time.monotonic() + 5
    while True:
        event, _, _ = worker.capture()
        if (event['width'], event['height']) == (1040, 800):
            break
        if time.monotonic() >= deadline:
            raise TimeoutError('Resize was not reflected by the compositor')
    initial = worker.state()['hits']['static']
    for _ in range(6):
        click_at(worker, 112, 676)
        worker.capture()
    actual = worker.state()['hits']['static'] - initial
    immediate_count = actual
    settle_started = time.monotonic()
    while actual < 6 and time.monotonic() - settle_started < .5:
        time.sleep(.004)
        actual = worker.state()['hits']['static'] - initial
    results['after_resize'] = dict(expected=6, actual=actual, passed=actual == 6,
                                   immediate_count=immediate_count,
                                   dispatch_settle_ms=milliseconds(time.monotonic() - settle_started))

    navigated = time.monotonic()
    worker.send('navigate', tab=1, url='https://animations.test/replacement')
    worker.wait(lambda event: event['event'] == 'load' and event.get('tab') == 1
                and event['status'] == 'Complete')
    deadline = time.monotonic() + 10
    probes = 0
    while True:
        event, _, _ = worker.capture()
        pixels = event['_rgba_bytes']
        button_pixel = (90 * event['width'] + 50) * 4
        if (list(pixels[:4]) == [17, 34, 51, 255]
                and list(pixels[button_pixel:button_pixel + 4]) == [128, 202, 255, 255]):
            break
        if time.monotonic() >= deadline:
            raise TimeoutError('Replacement document and native button were not painted')
        probes += 1
        time.sleep(.004)
    first_visible_ms = milliseconds(time.monotonic() - navigated)
    for _ in range(6):
        click_at(worker, 140, 116)
        worker.capture()
    actual = worker.evaluate('window.hits')
    immediate_count = next(iter(actual.values()))
    count_value = immediate_count
    settle_started = time.monotonic()
    while count_value < 6 and time.monotonic() - settle_started < .5:
        time.sleep(.004)
        count_value = next(iter(worker.evaluate('window.hits').values()))
    recovery = None
    if count_value < 6:
        worker.send('resize', tab=1, width=1041, height=800)
        worker.capture()
        time.sleep(.1)
        recovery = dict(after_resize_count=next(iter(worker.evaluate('window.hits').values())))
        if recovery['after_resize_count'] < 6:
            worker.evaluate('window.rafProbe=false;requestAnimationFrame(()=>window.rafProbe=true);true')
            worker.capture()
            time.sleep(.1)
            recovery['after_raf_probe_count'] = next(iter(worker.evaluate('window.hits').values()))
            recovery['raf_probe_fired'] = worker.evaluate('window.rafProbe')
    results['after_document_change'] = dict(expected=6, actual=count_value, passed=count_value == 6,
                                           immediate_count=immediate_count,
                                           dispatch_settle_ms=milliseconds(time.monotonic() - settle_started),
                                           diagnostic_recovery=recovery,
                                           first_visible_ms=first_visible_ms,
                                           initial_frame_probes=probes,
                                           diagnostics=json.loads(worker.evaluate('''JSON.stringify({
                                             ready:document.readyState,url:location.href,
                                             target:document.elementFromPoint(140,116)?.id,
                                             handlerType:typeof document.getElementById('hit').onclick,
                                             lexicalHitsType:typeof hits,
                                             events:window.pointerEvents})''')['String']))
    return results


def benchmark(binary, mode, seconds, hz, renderer, clicks, capture_mode,
              width=960, height=768, transport='raw'):
    worker = AnimationWorker(binary, transport, renderer)
    try:
        worker.open_fixture(mode, width, height)
        warmup_until = time.monotonic() + .75
        while time.monotonic() < warmup_until:
            worker.capture()
            time.sleep(1 / hz)
        before = worker.state()
        initial_notifications = worker.frame_notifications
        notification_cursor = initial_notifications
        event, _, _ = worker.capture()
        samples = [dict(t_ms=0, capture_ms=None, regions=inspect_pixels(event))]
        captures = []
        initial_wire_bytes = worker.stdout_bytes
        started = time.monotonic()
        next_capture = started
        missed_capture_slots = 0
        while time.monotonic() - started < seconds:
            if capture_mode == 'events' and worker.frame_notifications <= notification_cursor:
                time.sleep(.001)
                continue
            time.sleep(max(0, next_capture - time.monotonic()))
            notification_cursor = worker.frame_notifications
            event, received, latency = worker.capture()
            sample = dict(t_ms=milliseconds(received - started), capture_ms=latency,
                          regions=inspect_pixels(event))
            samples.append(sample)
            captures.append(sample)
            next_capture += 1 / hz
            while next_capture < time.monotonic():
                next_capture += 1 / hz
                missed_capture_slots += 1
        terminal = dict(samples[-1], t_ms=milliseconds(time.monotonic() - started), capture_ms=None)
        samples.append(terminal)
        after = worker.state()
        elapsed = samples[-1]['t_ms'] - samples[0]['t_ms']
        clock_coherence = dict(
            epoch_error_before_ms=round(before['timeOrigin'] + before['performanceNow']
                                        - before['dateNow'], 3),
            epoch_error_after_ms=round(after['timeOrigin'] + after['performanceNow']
                                       - after['dateNow'], 3),
            time_origin_stable=before['timeOrigin'] == after['timeOrigin'],
            performance_now_monotonic=(after['performanceNow'] >= before['performanceNow']
                                       and after['backwardsPerformanceNow'] == 0),
            raf_timestamps_monotonic=after['badRafTimestamps'] == 0)
        expected = dict(raf_dom=mode != 'css', css_transform=mode != 'raf',
                        canvas2d=mode != 'css' and after['canvas2d'],
                        webgl=mode != 'css' and after['webgl'] is not None,
                        web_animations=mode != 'raf' and worker.capabilities['web_animations'])
        result = dict(mode=mode, capture_mode=capture_mode,
                      transport=worker.transport,
                      protocol_bytes_during_sampling=worker.stdout_bytes - initial_wire_bytes,
                      renderer=worker.renderer, renderer_backend=worker.renderer_backend,
                      native_refresh_rate_hz=worker.refresh_rate_hz,
                      requested_capture_hz=hz, requested_duration_seconds=seconds,
                      capture_count=len(captures), observed_duration_ms=elapsed,
                      captured_frames_per_second=round(len(captures) * 1000 / elapsed, 3),
                      missed_capture_slots=missed_capture_slots,
                      capture_roundtrip_ms=distribution([sample['capture_ms'] for sample in captures])
                          if captures else None,
                      capture_interval_ms=distribution([b['t_ms'] - a['t_ms']
                                                        for a, b in zip(captures, captures[1:])])
                          if len(captures) > 1 else None,
                      frame_notifications=worker.frame_notifications - initial_notifications,
                      visual={name: visual_summary(samples, name, expected[name]) for name in REGIONS},
                      javascript_before=before, javascript_after=after,
                      clock_coherence=clock_coherence,
                      advertised_capabilities=worker.capabilities,
                      unsupported_features=[name for name, supported in
                                            (('web_animations', after['waapiListenerRegistered']),
                                             ('webgl', after['webgl'] is not None))
                                            if not supported])
        if clicks:
            result['native_pointer_clicks'] = native_clicks(worker)
        failures = []
        if not after['canvas2d']:
            failures.append('Native Canvas2D context is unavailable')
        if after['badRafTimestamps'] or after['backwardsPerformanceNow']:
            failures.append('non-monotonic animation or performance clock')
        if not clock_coherence['time_origin_stable']:
            failures.append('performance.timeOrigin changed within one document')
        if (abs(clock_coherence['epoch_error_before_ms']) >= 100
                or abs(clock_coherence['epoch_error_after_ms']) >= 100):
            failures.append('performance.timeOrigin + performance.now() differs from Date.now() by >=100ms')
        if worker.capabilities['web_animations'] and not after['waapiListenerRegistered']:
            failures.append('Advertised Web Animations API failed to register its button listener')
        if after['elementAnimateApi'] and not after['waapiListenerRegistered']:
            failures.append('Exposed Element.animate is incomplete and interrupts site initialization')
        if worker.capabilities['webgl'] and after['webgl'] is None:
            failures.append('Advertised WebGL failed to create a context')
        for name, summary in result['visual'].items():
            if summary['expected_to_animate'] and (summary['distinct_pixel_states'] < 3
                                                  or summary['freeze_over_250ms']):
                failures.append(f'{name}: frozen or fewer than three visual states')
        for name, item in result.get('native_pointer_clicks', {}).items():
            if item.get('supported', True) and not item['passed']:
                failures.append(f'{name}: native pointer count {item["actual"]}/{item["expected"]}')
        result['failures'] = failures
        result['passed'] = not failures
        result['console'] = worker.console
        return result
    finally:
        worker.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--seconds', type=float, default=6)
    parser.add_argument('--hz', type=float, default=60)
    parser.add_argument('--renderer', choices=['software', 'auto'], default='software')
    parser.add_argument('--build-profile', default='unknown',
                        help='Record a verified Cargo profile; defaults to unknown')
    parser.add_argument('--mode', choices=['combined', 'css', 'raf', 'all'], default='all')
    parser.add_argument('--capture-mode', choices=['events', 'poll', 'both'], default='both')
    parser.add_argument('--assert-live', action='store_true')
    parser.add_argument('--skip-clicks', action='store_true')
    parser.add_argument('--width', type=int, default=960)
    parser.add_argument('--height', type=int, default=768)
    parser.add_argument('--transport', choices=['raw', 'delta'], default='raw')
    arguments = parser.parse_args()
    if arguments.seconds < 2 or not 1 <= arguments.hz <= 120:
        parser.error('Use at least two seconds and a capture target between 1 and 120 Hz')
    if (arguments.width < 960 or arguments.height < 768
            or arguments.width * arguments.height * 4 > 32 * 1024 * 1024):
        parser.error('Viewport must contain the 960x768 fixture and fit the 32 MiB frame limit')
    binary = arguments.binary.resolve()
    with binary.open('rb') as executable:
        digest = hashlib.file_digest(executable, 'sha256').hexdigest()
    report = dict(schema=1, measured_at_utc=time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()),
                  binary=str(binary), binary_sha256=digest,
                  binary_build_profile=arguments.build_profile, binary_size_bytes=binary.stat().st_size,
                  binary_modified_at_utc=time.strftime('%Y-%m-%dT%H:%M:%SZ',
                                                       time.gmtime(binary.stat().st_mtime)),
                  fixture_sha256=hashlib.sha256(FIXTURE.read_bytes()).hexdigest(),
                  platform=platform.platform(), cpu_count=os.cpu_count(),
                  viewport=[arguments.width, arguments.height],
                  renderer_requested=arguments.renderer,
                  validation_scope='Supported native CSS/rAF/Canvas, pointer input and clocks; unsupported APIs remain explicit.',
                  notes=[
                      'Real Servo, supplied local HTML/CSS/JS, raw RGBA protocol; no network or sockets.',
                      'Pixel CRCs and colored-marker positions determine visual cadence, independently of JS timers.',
                      'Sampling/capture client at requested Hz is not a physical screen refresh measurement.',
                      'Native pointer down/up use positions from rendered pixels, never element.click().',
                      'Unsupported Canvas/WebGL APIs are reported as capabilities, not silently emulated.',
                      'JS and CSS modes isolate their animation source; combined mode exercises all available lanes.',
                      'events mode only captures after Frame notifications like the application; poll mode forces snapshots and can hide missing invalidations.',
                  ], cases=[])
    modes = ['combined', 'css', 'raf'] if arguments.mode == 'all' else [arguments.mode]
    capture_modes = ['events', 'poll'] if arguments.capture_mode == 'both' else [arguments.capture_mode]
    for capture_mode in capture_modes:
        for mode in modes:
            result = benchmark(binary, mode, arguments.seconds, arguments.hz, arguments.renderer,
                               not arguments.skip_clicks and mode == 'combined', capture_mode,
                               arguments.width, arguments.height, arguments.transport)
            report['cases'].append(result)
            report['unsupported_features'] = sorted({feature for case in report['cases']
                                                     for feature in case['unsupported_features']})
            print(capture_mode, mode, 'visual Hz:', {name: item['visual_updates_per_second']
                                                   for name, item in result['visual'].items()},
                  'failures:', result['failures'], flush=True)
            arguments.output.parent.mkdir(parents=True, exist_ok=True)
            arguments.output.write_text(json.dumps(report, indent=2) + '\n')
    if arguments.assert_live and any(not case['passed'] for case in report['cases']):
        raise SystemExit(1)


if __name__ == '__main__':
    main()
