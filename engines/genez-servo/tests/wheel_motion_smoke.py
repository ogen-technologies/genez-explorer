#!/usr/bin/env python3
"""Compare direct and smoothed wheel frames at 60 Hz in the same Servo worker."""

import argparse
import json
import time
from pathlib import Path

from delta_smoke import evaluate, raw, settle
from render_bench import Worker


HTML = """<!doctype html><style>
body{margin:0}div{height:1px}
</style><body><script>
// Each first pixel encodes the displayed row, independently of JS scrollY.
for (let y=0;y<1024;y++) {
  let row=document.createElement("div");
  row.style.backgroundColor="rgb("+(y%256)+",56,79)";
  document.body.append(row);
}
let block=false, events=[];
addEventListener("wheel", e=>{
  events.push([e.deltaX,e.deltaY,e.deltaMode]);
  if (block) e.preventDefault();
},{passive:false});
</script>"""


def sample(worker, dy, smooth, baseline, external=False):
    event = worker.capture_frame()[0]
    rows = [event['_rgba_bytes'][0]]
    bands = []
    wire = 0
    before = pending = worker.frame_notifications
    start = time.perf_counter()
    worker.send('wheel', tab=1, x=200, y=150, dx=0, dy=dy,
                **({} if baseline else {'smooth': smooth}))
    for frame in range(1, 15):
        time.sleep(max(0, start + frame / 60 - time.perf_counter()))
        if external:
            worker.send('begin_frame', sequence=worker.sequence + 1)
            worker.ping()
        # A forced paint would mask an animation that failed to request
        # its next presentation. Consume at most one advertised frame per tick.
        if pending == worker.frame_notifications:
            continue
        pending = worker.frame_notifications
        identifier, _ = worker.send('snapshot_delta', tab=1, base_id=worker.delta_base[0],
                                    scroll_y=dy)
        event, _, _, size = worker.wait(
            lambda e: e['event'] == 'frame_delta' and e['id'] == identifier)
        wire += size
        if event.get('scroll_y') is not None:
            bands.append(event['scroll_y'])
        row = event['_rgba_bytes'][0]
        if row != rows[-1]:
            rows.append(row)
    assert bytes(event['_rgba_bytes']) == settle(worker), ('Stale pixels', rows)
    return dict(rows=rows, bands=bands, bytes=wire, notifications=pending - before,
                max_step=max((abs(a - b) for a, b in zip(rows, rows[1:])), default=0))


def fractional_burst(worker):
    evaluate(worker, 'scrollTo(0,0);events=[]')
    settle(worker)
    worker.capture_frame()
    for dy in (3.25, 4.75, 1.5, 2.5):
        worker.send('wheel', tab=1, dx=0, dy=dy, x=200, y=150)
    time.sleep(.15)
    # The last raw hint is 3 px, but a full 12 px moved since the previous capture.
    identifier, _ = worker.send('snapshot_delta', tab=1, base_id=worker.delta_base[0], scroll_y=3)
    event, _, _, size = worker.wait(
        lambda e: e['event'] == 'frame_delta' and e['id'] == identifier)
    assert bytes(event['_rgba_bytes']) == settle(worker), 'Stale fractional rows'
    assert event['_rgba_bytes'][0] == 12 and event.get('scroll_y') == 12, event.get('scroll_y')
    return dict(band=event['scroll_y'], bytes=size)


def rapid_notches(worker):
    # Hold the presentation clock between events. Wait for each default
    # action so the test cannot merge opposite deltas into one DOM event.
    evaluate(worker, 'scrollTo(0,0);events=[];block=false')
    settle(worker)
    worker.send('configure_presentation', external_clock=True,
                refresh_millihertz=60000, omit_motion_acks=True)
    worker.ping()
    events = []
    immediate = []
    for dy, expected in ((96, 48), (96, 144), (-96, 96)):
        events.append([0, dy, 0])
        worker.send('wheel', tab=1, x=200, y=150, dx=0, dy=dy, smooth=True)
        deadline = time.monotonic() + 2
        while True:
            reply = evaluate(worker, 'JSON.stringify([scrollY,events])')
            state = json.loads(reply['value']['String'])
            if state == [expected, events]:
                break
            assert time.monotonic() < deadline, (dy, state, expected)
            time.sleep(.002)
        immediate.append(state[0])

    # The unpainted half of the second notch was cancelled on reversal.
    rows = [raw(worker)[0]]
    for _ in range(6):
        time.sleep(1 / 60)
        worker.send('begin_frame', sequence=worker.sequence + 1)
        worker.ping()
        rows.append(raw(worker)[0])
    assert rows == sorted(rows, reverse=True) and rows[-1] == 48, rows
    return dict(immediate=immediate, reverse=rows)


def nested_scroll(worker):
    # A single 96 px notch cannot spill the animated tail onto the page
    # when the CSS overflow container runs out of space after 60 px.
    evaluate(worker, """let box=document.createElement('section');
        box.innerHTML='<header style="height:16px;background:orange;position:sticky;top:0"></header>'
        +'<main style="height:294px;background:green"></main>';
        box.style='position:fixed;left:40px;top:40px;width:345px;height:250px;overflow:auto';
        document.body.append(box);scrollTo(0,0);events=[]""")
    settle(worker)
    worker.send('configure_presentation', external_clock=True,
                refresh_millihertz=60000, omit_motion_acks=True)
    result = sample(worker, 96, True, False, external=True)
    reply = evaluate(worker, 'JSON.stringify([scrollY,box.scrollTop,events])')
    state = json.loads(reply['value']['String'])
    assert state == [0, 60, [[0, 96, 0]]], state
    return dict(root=state[0], nested=state[1], notifications=result['notifications'])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--baseline', action='store_true')
    args = parser.parse_args()
    worker = Worker(args.binary.resolve(), 'delta', 'software')
    try:
        worker.send('open', tab=1, url='https://wheel.test/', html=HTML, width=640, height=480)
        worker.wait(lambda e: e['event'] == 'load' and e['status'] == 'Complete')
        settle(worker)
        results = {}
        for mode in (['direct'] if args.baseline else ['direct', 'smooth']):
            evaluate(worker, 'scrollTo(0,0);events=[];block=false')
            settle(worker)
            results[mode] = []
            expected = 0
            events = []
            for dy, block in ((96, True), (96, False), (96, False), (-96, False), (7, False)):
                evaluate(worker, 'block=' + json.dumps(block))
                smooth = mode == 'smooth' and abs(dy) >= 16
                result = sample(worker, dy, smooth, args.baseline)
                results[mode].append(result)
                events.append([0, dy, 0])
                expected += 0 if block else dy
                reply = evaluate(worker, 'JSON.stringify({events,y:scrollY})')
                state = json.loads(reply['value']['String'])
                assert state['events'] == events and state['y'] == expected, (state, expected)
                assert result['rows'][-1] == expected, result
                assert result['rows'] == sorted(result['rows'], reverse=dy < 0), result
                if block or not smooth:
                    assert len(result['rows']) == (1 if block else 2), result
        if not args.baseline:
            assert any(result['max_step'] < 96 for result in results['smooth'][1:4]), (
                'No intermediate frames')
            assert any(abs(sum(result['bands'])) == 96 and len(result['bands']) > 1
                       for result in results['smooth'][1:4]), 'No reconstructed scroll trajectory'
            assert all(abs(result['rows'][1] - result['rows'][0]) >= 48
                       for result in results['smooth'][1:4]), 'Excessive initial delay'
            evaluate(worker, 'scrollTo(0,0);events=[]')
            settle(worker)
            batch = sample(worker, 192, True, False)
            assert batch['rows'][1] >= 144 and batch['rows'][-1] == 192, batch
            results['large_notch'] = batch
            results['fractional_burst'] = fractional_burst(worker)
            results['rapid_notches'] = rapid_notches(worker)
            results['nested_external_clock'] = nested_scroll(worker)
        print(json.dumps(results))
    finally:
        worker.close()


if __name__ == '__main__':
    main()
