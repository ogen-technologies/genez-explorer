#!/usr/bin/env python3
"""Read native worker CPU ticks while a loaded local static page is idle.

No network, timers or animation in the document. CPU ticks cover the worker
process and its threads; context switches cover its main thread only. Child
processes and the desktop are outside this measurement. Compare runs only with
identical mode, fixture, duration, build profile and similar host load.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import sys
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from render_bench import Worker


DOCUMENT = '''<!doctype html><meta charset=utf-8><title>Static idle probe</title>
<style>html,body{margin:0;background:rgb(7,12,18);color:white;font:16px sans-serif}
p{margin:24px}</style><p id=stable>GENEZ static local idle page</p>'''


def evaluate(worker, source):
    identifier, _ = worker.send('evaluate', tab=1, script=source)
    event = worker.wait(lambda event: event['event'] == 'evaluation'
                        and event['id'] == identifier)[0]
    return next(iter(event['value'].values()))


def process_cpu(pid):
    # comm (field 2) may include whitespace or parentheses. Parse from its last
    # closing delimiter; the remaining tokens start at field 3 (state).
    fields = Path(f'/proc/{pid}/stat').read_text().rsplit(') ', 1)[1].split()
    return {'user_ticks': int(fields[11]), 'system_ticks': int(fields[12])}


def context_switches(pid):
    # /proc/<pid>/status exposes these counters for the process main thread,
    # rather than the sum of all GStreamer/Servo worker-thread wakeups.
    fields = {}
    for line in Path(f'/proc/{pid}/status').read_text().splitlines():
        if line.startswith(('voluntary_ctxt_switches:', 'nonvoluntary_ctxt_switches:')):
            key, value = line.split(':', 1)
            fields[key] = int(value)
    return fields


def probe(binary, renderer, duration, settle):
    worker = Worker(binary, 'raw', renderer)
    try:
        worker.send('open', tab=1, url='https://genez.local/welcome', html=DOCUMENT,
                    brokered=True, local=True, width=640, height=400)
        worker.wait(lambda event: event['event'] == 'load' and event.get('tab') == 1
                    and event['status'] == 'Complete')
        deadline = time.monotonic() + 5
        while not evaluate(worker, "document.readyState==='complete' && "
                          "document.getElementById('stable')!==null"):
            assert time.monotonic() < deadline, 'Static local document did not finish loading'
            time.sleep(.01)
        while True:
            capture = worker.snapshot()
            if capture['top_left_rgba'] == [7, 12, 18, 255]:
                break
            assert time.monotonic() < deadline, 'Static local background did not paint'
            time.sleep(.01)
        time.sleep(settle)
        pid = worker.process.pid
        ticks_per_second = os.sysconf('SC_CLK_TCK')
        before = process_cpu(pid)
        switches_before = context_switches(pid)
        load_before = os.getloadavg()
        notifications_before = worker.frame_notifications
        started = time.monotonic()
        # Deliberately no ping, evaluate or capture during the measured window.
        time.sleep(duration)
        elapsed = time.monotonic() - started
        after = process_cpu(pid)
        switches_after = context_switches(pid)
        notifications_after = worker.frame_notifications
        user_delta = after['user_ticks'] - before['user_ticks']
        system_delta = after['system_ticks'] - before['system_ticks']
        cpu_seconds = (user_delta + system_delta) / ticks_per_second
        with binary.open('rb') as stream:
            binary_sha256 = hashlib.file_digest(stream, 'sha256').hexdigest()
        return dict(binary=str(binary), binary_sha256=binary_sha256,
                    pid=pid, renderer_requested=renderer, renderer=worker.renderer,
                    renderer_backend=worker.renderer_backend,
                    duration_requested_seconds=duration, settle_seconds=settle,
                    elapsed_seconds=round(elapsed, 6), ticks_per_second=ticks_per_second,
                    user_ticks=user_delta, system_ticks=system_delta,
                    total_ticks=user_delta + system_delta,
                    cpu_seconds=round(cpu_seconds, 6),
                    cpu_percent_of_one_logical_cpu=round(cpu_seconds / elapsed * 100, 3),
                    idle_frame_notifications=notifications_after - notifications_before,
                    context_switches={key: switches_after[key] - value
                                      for key, value in switches_before.items()},
                    context_switches_scope='worker main thread only',
                    load_average_before=list(load_before),
                    load_average_after=list(os.getloadavg()),
                    logical_cpus=os.cpu_count(),
                    fixture_sha256=hashlib.sha256(DOCUMENT.encode()).hexdigest(),
                    viewport=[640, 400], transport='raw', network_allowed=False)
    finally:
        worker.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binaries', type=Path, nargs='+')
    parser.add_argument('--renderer', choices=('software', 'auto'), default='software')
    parser.add_argument('--duration', type=float, default=2)
    parser.add_argument('--settle', type=float, default=.25)
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    if not sys.platform.startswith('linux'):
        parser.error('This probe requires Linux /proc process counters')
    if not .5 <= args.duration <= 60 or not 0 <= args.settle <= 5:
        parser.error('duration must be 0.5..60s; settle must be 0..5s')
    report = dict(schema=1, measured_at_utc=time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()),
                  metric='Linux /proc/<worker-pid>/stat user+system CPU ticks during static idle',
                  limitations=['CPU ticks cover worker process threads; desktop and child processes excluded.',
                               'Context switches cover the worker main thread only, not all worker threads.',
                               'Tick resolution is reported; a zero sample does not mean zero CPU usage.',
                               'Host load and native build profile can differ; no speedup is inferred automatically.'],
                  runs=[probe(p.resolve(), args.renderer, args.duration, args.settle)
                        for p in args.binaries])
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report))


if __name__ == '__main__':
    main()
