#!/usr/bin/env python3
"""Compare uninterrupted retained paints to full snapshots and test DOM wheel cancellation."""
import argparse
import json
import os
from pathlib import Path
import time

from delta_smoke import evaluate, settle
from render_bench import Worker

HTML = """<!doctype html><meta charset=utf-8><style>
html,body{margin:0}body{height:4000px;background:linear-gradient(#123456,#345678)}
#pin{position:sticky;top:10px;width:40px;height:24px;background:#ffe500}
#item{position:fixed;left:300px;top:175px;width:12px;height:24px;background:#f00}
canvas{position:absolute;left:60px;top:284px}
</style><div id=pin></div><div id=item></div><canvas width=40 height=40></canvas>
<script>
let block=true, events=[];
addEventListener("wheel",e=>{events.push([e.deltaX,e.deltaY,e.deltaMode]);
if(block)e.preventDefault()},{passive:false});
</script>"""


def state(worker):
    reply = evaluate(worker, 'JSON.stringify({events, y:scrollY})')
    return json.loads(reply['value']['String'])


def check_paint(worker, action):
    worker.capture_frame()
    evaluate(worker, action)
    time.sleep(.09)
    snapshots = []
    for _ in range(3):
        frame = worker.capture_frame()[0]
        snapshots.append(frame['timings'][3])
        time.sleep(.025)
    actual = bytes(frame['_rgba_bytes'])
    assert actual == settle(worker), ('Retained pixels differ', action, snapshots)
    return snapshots


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    args = parser.parse_args()
    os.environ.update(GENEZ_PARTIAL_PAINT='1', GENEZ_RENDER_TRACE='1')
    worker = Worker(args.binary.resolve(), 'delta', 'software')
    try:
        worker.send('open', tab=1, url='https://paint.test/', html=HTML, width=1280, height=800)
        worker.wait(lambda e: e['event'] == 'load' and e['status'] == 'Complete')
        settle(worker)
        snapshots = [check_paint(worker, script) for script in [
            "item.style.background='#0d2df4'",
            "item.style.transform='translate(0.5px,32px)';item.style.opacity='.6'",
            "document.querySelector('canvas').getContext('2d').fillRect(2,2,12,24)",
            "item.remove()",
        ]]
        for blocked in (True, False):
            if not blocked:
                evaluate(worker, 'block=false')
            worker.capture_frame()
            worker.send('wheel', tab=1, x=220, y=210, dx=0, dy=96.5)
            deadline = time.monotonic() + 2
            while time.monotonic() < deadline:
                if len(state(worker)['events']) >= (1 if blocked else 2):
                    break
                time.sleep(.02)
            time.sleep(.15)
            result = state(worker)
            frame = worker.capture_frame()[0]
            assert bytes(frame['_rgba_bytes']) == settle(worker), 'Stale scroll or sticky content'
            assert len(result['events']) == (1 if blocked else 2), result
            assert result['events'][-1] == [0, 96.5, 0], result
            assert result['y'] == 0 if blocked else 95 <= result['y'] <= 98, result
        # A tall striped document has an exact vertical translation. Force
        # several turns so both the top and bottom band pass through the pipe.
        evaluate(worker, '''pin.remove();document.querySelector("canvas").remove();
          document.body.style.background="repeating-linear-gradient(#123 0px, #123 24px, #abc 24px, #abc 67px)";
          scrollTo(0,0)''')
        settle(worker)
        worker.capture_frame()
        bands = []
        for dy in (96, 96, -96, -96):
            evaluate(worker, f'scrollBy(0,{dy})')
            time.sleep(.15)
            identifier, _ = worker.send('snapshot_delta', tab=1, base_id=worker.delta_base[0],
                                        scroll_y=dy)
            event = worker.wait(lambda e: e['event'] == 'frame_delta' and e['id'] == identifier)[0]
            assert bytes(event['_rgba_bytes']) == settle(worker), 'Stale circular rows'
            bands.append(event.get('scroll_y'))
            worker.capture_frame()
        assert bands == [96, 96, -96, -96], bands
        print(json.dumps(dict(readback_bytes=snapshots, wheel=result, bands=bands, exact=True)))
    finally:
        worker.close()


if __name__ == '__main__':
    main()
