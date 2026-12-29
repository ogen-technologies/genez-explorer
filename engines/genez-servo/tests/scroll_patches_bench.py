#!/usr/bin/env python3
"""Measure mixed scroll deltas in Servo and verify every frame against raw RGBA.

The timer starts at snapshot dispatch and ends after Python reconstructs the
image. The independent raw pass and wheel settling are outside this interval.
"""
import argparse
import json
import os
from pathlib import Path
import time

from delta_smoke import raw, settle
from render_bench import Worker, distribution


HTML = """<!doctype html><style>
body{margin:0}div{height:1px}
header,aside{position:fixed;top:0;left:0}
header{height:48px;width:100%;background:linear-gradient(#124,#478)}
aside{width:72px;height:100%;background:repeating-linear-gradient(#234,#abc 61px)}
aside.right{left:auto;right:0;width:96px;background:repeating-linear-gradient(#592,#126 39px)}
</style><body><script>
for(let y=0;y<2400;y++){
  let row=document.createElement('div');
  row.style.backgroundColor='rgb('+(y%256)+',56,79)';
  document.body.append(row);
}
</script>"""


def measure(binary, width, height, samples, sticky, legacy, both=False, require_split=False):
    worker = Worker(binary, 'delta', 'software')
    try:
        extra = {} if legacy else {'scroll_patches': True}
        if extra and not worker.scroll_patches:
            raise RuntimeError('Worker without scroll_patches, use --legacy')
        html = HTML
        if sticky:
            html += '<aside></aside>'
            if both:
                html += '<aside class="right"></aside>'
            html += '<header></header>'
        worker.send('open', tab=1, url='https://scroll.test/', html=html,
                    width=width, height=height)
        worker.wait(lambda e: e['event'] == 'load' and e['status'] == 'Complete')
        # A raw paint invalidates the retained target. Record every reference
        # position before timing so consecutive samples keep the real target.
        expected = {0: settle(worker)}
        for dy in [32] * 4 + [-32] * 4:
            worker.send('wheel', tab=1, x=200, y=150, dx=0, dy=dy, smooth=False)
            time.sleep(.05)
            if dy > 0:
                expected[len(expected) * dy] = raw(worker)
        assert raw(worker) == expected[0]
        worker.capture_frame()
        records = []
        position = 0
        for index in range(samples + 4):
            dy = 32 if index % 8 < 4 else -32
            position += dy
            worker.send('wheel', tab=1, x=200, y=150, dx=0, dy=dy, smooth=False)
            time.sleep(.05)
            key, start = worker.send('snapshot_delta', tab=1, base_id=worker.delta_base[0],
                                     scroll_y=dy, **extra)
            event, end, _, wire = worker.wait(
                lambda e: e['event'] == 'frame_delta' and e['id'] == key)
            pixels = bytes(event['_rgba_bytes'])
            assert pixels[(height // 2 * width + width // 2) * 4] == (position + height // 2) % 256, (
                'Unexpected scroll position', index, position)
            assert pixels == expected[position], ('Reconstruction differs from native RGBA', index)
            if extra and sticky and (not both or require_split):
                assert event.get('scroll_y') == dy and len(event['rects']) > 1, (
                    'Expected mixed delta', index, event.get('scroll_y'), event['rects'])
            if index >= 4:
                records.append(dict(capture_ms=(end - start) * 1000, wire_bytes=wire,
                                    delivery_ms=(event['_payload_received'] - start) * 1000,
                                    paint_us=event['timings'][0], read_us=event['timings'][1],
                                    encode_us=event['timings'][2], payload_bytes=event['byte_len'],
                                    rectangles=len(event['rects'])))
        return dict(width=width, height=height, sticky=sticky, both=both, legacy=legacy,
                    renderer=worker.renderer, exact_frames=samples + 4,
                    metrics={k: distribution([row[k] for row in records]) for k in records[0]},
                    samples=records)
    finally:
        worker.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--legacy', action='store_true', help='Request single-band scroll only')
    parser.add_argument('--both', action='store_true',
                        help='Measure a page with two fixed rails and a fixed header')
    parser.add_argument('--require-split', action='store_true',
                        help='Fail if any two-rail frame falls back to ordinary damage')
    parser.add_argument('--samples', type=int, default=24)
    args = parser.parse_args()
    if args.require_split and (not args.both or args.legacy):
        parser.error('--require-split needs --both and mixed scroll support')
    if args.samples < 1:
        parser.error('At least one sample is required')
    os.environ.update(GENEZ_RENDER_TRACE='1', GENEZ_PARTIAL_PAINT='1', GENEZ_DYNAMIC_SCENE='1')
    for width, height in [(1280, 720), (1920, 1080)]:
        for sticky in ((True,) if args.both else (False, True)):
            result = measure(args.binary.resolve(), width, height, args.samples,
                             sticky, args.legacy, args.both, args.require_split)
            print(json.dumps(result), flush=True)


if __name__ == '__main__':
    main()
