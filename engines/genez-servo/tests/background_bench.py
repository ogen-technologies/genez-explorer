#!/usr/bin/env python3
"""Compare animation resource use when a browser tab stops being presented.

Uses the identical animation fixture and native Worker for every binary. Both
measurement windows abstain from captures: visible first, then native hidden
when negotiated, or the legacy visible-without-captures behavior otherwise.
This measures background resource use, never foreground FPS or screen latency.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import sys
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from idle_bench import context_switches, process_cpu
from render_bench import Worker


FIXTURE = Path(__file__).resolve().parent / 'fixtures' / 'animations.html'
VIEWPORT = [960, 768]
STATUS_SCRIPT = '''JSON.stringify((()=>{
 const s=window.__genezAnimations.status();
 return {mode:s.mode,rafCount:s.rafCount,timerCount:s.timerCount,
 performanceNow:s.performanceNow,cssTransform:s.cssTransform,
 cssPlayState:s.cssPlayState,canvas2d:s.canvas2d,canvasError:s.canvasError,
 webgl:s.webgl,webglLost:s.webglLost,glError:s.glError,
 waapiCreated:s.waapiCreated,waapiError:s.waapiError,
 hidden:document.hidden,visibilityState:document.visibilityState};
})())'''


class BackgroundWorker(Worker):
    def __init__(self, *arguments):
        self.ready = {}
        super().__init__(*arguments)

    def wait(self, predicate, timeout=30):
        def observed(event):
            if event['event'] == 'ready':
                self.ready = event
            return predicate(event)
        return super().wait(observed, timeout)

    def evaluate(self, source):
        identifier, _ = self.send('evaluate', tab=1, script=source)
        result = self.wait(lambda event: event['event'] == 'evaluation'
                           and event['id'] == identifier)[0]['value']
        if 'String' in result:
            return json.loads(result['String'])
        return next(iter(result.values()))

    def status(self):
        return self.evaluate(STATUS_SCRIPT)


def sha256(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def cpu_snapshot(pid):
    # Timestamp the process counter read itself, rather than assuming sleep()
    # is the exact interval between two reads under scheduler contention.
    started = time.monotonic()
    counters = process_cpu(pid)
    ended = time.monotonic()
    return counters, (started + ended) / 2, ended - started


def wait_for_visibility(worker, hidden, timeout=5):
    deadline = time.monotonic() + timeout
    while True:
        status = worker.status()
        if status['hidden'] is hidden:
            return status
        if time.monotonic() >= deadline:
            raise AssertionError(dict(expected_hidden=hidden, actual=status))
        time.sleep(.01)


def window(worker, phase, duration, ticks_per_second):
    # Evaluations force style/layout reads and can wake the owner thread. Keep
    # them outside the CPU window, and report their independent JS time span.
    status_before = worker.status()
    load_before = os.getloadavg()
    switches_before = context_switches(worker.process.pid)
    notifications_before = worker.frame_notifications
    cpu_before, cpu_started, read_before = cpu_snapshot(worker.process.pid)
    sleep_started = time.monotonic()
    time.sleep(duration)
    sleep_elapsed = time.monotonic() - sleep_started
    cpu_after, cpu_ended, read_after = cpu_snapshot(worker.process.pid)
    notifications_after = worker.frame_notifications
    switches_after = context_switches(worker.process.pid)
    load_after = os.getloadavg()
    status_after = worker.status()

    elapsed = cpu_ended - cpu_started
    javascript_elapsed = (status_after['performanceNow']
                          - status_before['performanceNow']) / 1000
    assert elapsed > 0 and javascript_elapsed > 0, (elapsed, javascript_elapsed)
    user_ticks = cpu_after['user_ticks'] - cpu_before['user_ticks']
    system_ticks = cpu_after['system_ticks'] - cpu_before['system_ticks']
    cpu_seconds = (user_ticks + system_ticks) / ticks_per_second
    raf_delta = status_after['rafCount'] - status_before['rafCount']
    timer_delta = status_after['timerCount'] - status_before['timerCount']
    assert min(user_ticks, system_ticks, raf_delta, timer_delta) >= 0
    switch_deltas = {name: switches_after[name] - value
                     for name, value in switches_before.items()}
    return dict(
        phase=phase, requested_seconds=duration,
        elapsed_seconds=round(elapsed, 6),
        sleep_elapsed_seconds=round(sleep_elapsed, 6),
        cpu_counter_read_seconds=[round(read_before, 6), round(read_after, 6)],
        ticks_per_second=ticks_per_second, user_ticks=user_ticks,
        system_ticks=system_ticks, total_ticks=user_ticks + system_ticks,
        cpu_seconds=round(cpu_seconds, 6),
        cpu_percent_of_one_logical_cpu=round(cpu_seconds / elapsed * 100, 3),
        context_switches=switch_deltas,
        context_switches_per_second={name: round(value / elapsed, 3)
                                     for name, value in switch_deltas.items()},
        context_switches_scope='worker main thread only',
        frame_notifications=notifications_after - notifications_before,
        captures_during_measurement=0, commands_during_measurement=0,
        javascript_counter_span_seconds=round(javascript_elapsed, 6),
        raf_callbacks=raf_delta, raf_callbacks_per_second=round(raf_delta / javascript_elapsed, 3),
        timer_callbacks=timer_delta,
        timer_callbacks_per_second=round(timer_delta / javascript_elapsed, 3),
        css_transform_changed=status_before['cssTransform'] != status_after['cssTransform'],
        status_before=status_before, status_after=status_after,
        load_average_before=list(load_before), load_average_after=list(load_after),
    )


def probe(binary, renderer, duration, settle, fixture, binary_index, repetition):
    binary_sha256 = sha256(binary)
    worker = BackgroundWorker(binary, 'raw', renderer)
    try:
        supports_visibility = worker.ready.get('visibility_events') is True
        arguments = dict(tab=1, url='https://genez.local/welcome', html=fixture.decode('utf-8'),
                         brokered=True, local=True, width=VIEWPORT[0], height=VIEWPORT[1])
        if supports_visibility:
            arguments['visible'] = True
        worker.send('open', **arguments)
        worker.wait(lambda event: event['event'] == 'load' and event.get('tab') == 1
                    and event['status'] == 'Complete')
        deadline = time.monotonic() + 10
        while not worker.evaluate("document.readyState==='complete' && "
                                  "typeof window.__genezAnimations==='object'"):
            assert time.monotonic() < deadline, 'Animation fixture did not become ready'
            time.sleep(.01)
        while worker.snapshot()['top_left_rgba'] != [7, 16, 28, 255]:
            assert time.monotonic() < deadline, 'Animation fixture did not replace the blank frame'
            time.sleep(.01)
        wait_for_visibility(worker, False)
        time.sleep(settle)
        ticks_per_second = os.sysconf('SC_CLK_TCK')
        visible = window(worker, 'visible_without_captures', duration, ticks_per_second)
        assert not visible['status_before']['hidden'] and not visible['status_after']['hidden']

        if supports_visibility:
            identifier, _ = worker.send('visibility', tab=1, visible=False)
            worker.wait(lambda event: event['event'] == 'accepted' and event['id'] == identifier)
            wait_for_visibility(worker, True)
            phase = 'native_hidden_without_captures'
        else:
            # Old desktop actors stopped requesting images but never informed
            # Servo that the tab was hidden. Preserve that behavior exactly.
            phase = 'legacy_visible_without_captures'
        time.sleep(settle)
        background = window(worker, phase, duration, ticks_per_second)
        expected_hidden = supports_visibility
        assert background['status_before']['hidden'] is expected_hidden
        assert background['status_after']['hidden'] is expected_hidden
        assert sha256(binary) == binary_sha256, 'Binary changed during its measurement'
        return dict(
            binary=str(binary), binary_sha256=binary_sha256, binary_index=binary_index,
            repetition=repetition, pid=worker.process.pid,
            renderer_requested=renderer, renderer=worker.renderer,
            renderer_backend=worker.renderer_backend,
            announced_capabilities={name: worker.ready.get(name) for name in
                                    ('visibility_events', 'refresh_rate_hz', 'raw_frames',
                                     'webgl', 'web_animations', 'advanced_input', 'audio_backend')},
            native_visibility_negotiated=supports_visibility,
            background_strategy=('native_visibility_command' if supports_visibility
                                 else 'legacy_abstention_from_captures'),
            fixture_sha256=hashlib.sha256(fixture).hexdigest(), fixture_mode='combined',
            viewport=VIEWPORT, transport='raw', network_allowed=False,
            settle_seconds=settle, initial_capture_only=True,
            windows=[visible, background],
        )
    finally:
        worker.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binaries', type=Path, nargs='+', help='One binary or before/after binaries')
    parser.add_argument('--renderer', choices=('auto', 'software'), default='software')
    parser.add_argument('--duration', type=float, default=1.75,
                        help='Seconds per measurement window (1.5..2, default 1.75)')
    parser.add_argument('--settle', type=float, default=.3)
    parser.add_argument('--rounds', type=int, default=1, help='ABBA rounds for two binaries')
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    if not sys.platform.startswith('linux'):
        parser.error('Linux /proc process counters are required')
    if len(args.binaries) not in (1, 2):
        parser.error('Provide one binary or exactly two before/after binaries')
    if not 1.5 <= args.duration <= 2 or not 0 <= args.settle <= 5 or not 1 <= args.rounds <= 4:
        parser.error('duration must be 1.5..2s, settle 0..5s and rounds 1..4')
    binaries = [path.resolve(strict=True) for path in args.binaries]
    fixture = FIXTURE.read_bytes()
    order = []
    for _ in range(args.rounds):
        order.extend([0, 1, 1, 0] if len(binaries) == 2 else [0])
    repetitions = [0] * len(binaries)
    runs = []
    for sequence, binary_index in enumerate(order):
        repetitions[binary_index] += 1
        run = probe(binaries[binary_index], args.renderer, args.duration, args.settle,
                    fixture, binary_index, repetitions[binary_index])
        run['sequence'] = sequence
        runs.append(run)
    workload_signatures = [dict(
        renderer=run['renderer'], renderer_backend=run['renderer_backend'],
        fixture_sha256=run['fixture_sha256'], viewport=run['viewport'],
        mode=run['windows'][0]['status_before']['mode'],
        canvas2d=run['windows'][0]['status_before']['canvas2d'],
        webgl=run['windows'][0]['status_before']['webgl'],
        waapi_created=run['windows'][0]['status_before']['waapiCreated'],
    ) for run in runs]
    report = dict(
        schema=1, benchmark='genez-native-animation-background-v1',
        measured_at_utc=time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()),
        ordering='ABBA' if len(binaries) == 2 else 'single_binary',
        run_order_binary_indices=order, rounds=args.rounds,
        logical_cpus=os.cpu_count(), platform=platform.platform(),
        fixture=str(FIXTURE), fixture_sha256=hashlib.sha256(fixture).hexdigest(),
        metric='Worker process CPU ticks and native animation counters without captures',
        workload_configuration_matches=all(signature == workload_signatures[0]
                                           for signature in workload_signatures),
        workload_configurations=workload_signatures,
        automatic_cpu_speedup_inferred=False,
        limitations=[
            'Visible windows also omit captures; this is not a foreground rendering benchmark.',
            'Legacy hidden simulation leaves the page visible and only abstains from captures.',
            'Visible is measured first in every run; ABBA balances binary order, not phase order.',
            'CPU ticks sum all worker threads; child processes, Python and desktop are excluded.',
            'Context switches cover the worker main thread, not all Servo/GStreamer threads.',
            'CPU rates use actual counter-read time; JS rates use their independent status time span.',
            'Boundary JS status reads may force layout or wake work; none occur inside the CPU windows.',
            'Periodic CSS transforms can return to the same value; equality does not prove a freeze.',
            'Tick resolution, host load, drivers and build profiles limit comparisons; no speedup is inferred.',
            'No GPU utilization, visual cadence, Internet or input-to-screen latency is measured.',
        ],
        runs=runs,
    )
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report))


if __name__ == '__main__':
    main()
