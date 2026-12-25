#!/usr/bin/env python3
"""Verify the synthetic screen, CSS viewport, and live VisualViewport.

Pass a development genez-servo worker for in-memory resize and zoom checks.
Use --production /path/to/genez-inspect to exercise a packaged worker through
its normal parent with a loopback-only HTML fixture at two initial sizes.
"""

import argparse
import json
from pathlib import Path
import struct

from delta_smoke import evaluate, settle
from render_fixture import inspect_png, serve
from render_bench import Worker, png_top_left


HTML = """<!doctype html><meta charset=utf-8>
<meta name=viewport content="width=device-width,initial-scale=1">
<style>html {background:#162632} body {margin:0;height:250vh}</style>
<body><script>
const original = window.visualViewport;
let changes = 0;
if (original) original.addEventListener("resize", () => changes++);
function measure() {
  const vv = window.visualViewport;
  return {
    viewport: [innerWidth, innerHeight, devicePixelRatio],
    screen: [screen.width, screen.height, screen.availWidth, screen.availHeight],
    outer: [outerWidth, outerHeight, screenX, screenY],
    visual: vv && [vv.width, vv.height, vv.scale, vv.offsetLeft, vv.offsetTop],
    page: vv && [vv.pageLeft, vv.pageTop],
    sameObject: !!vv && vv === original,
    cssViewport: matchMedia('(width:'+innerWidth+'px) and (height:'+innerHeight+'px)').matches,
    cssResolution: matchMedia('(resolution:'+devicePixelRatio+'dppx)').matches,
    cssScreen: devicePixelRatio !== 1 ||
      matchMedia('(device-width:'+screen.width+'px) and (device-height:'+screen.height+'px)').matches
  };
}
</script>"""


def expected(width, height, zoom=100, scroll=0):
    ratio = zoom / 100
    width_css, height_css = width / ratio, height / ratio
    return dict(viewport=[width_css, height_css, ratio],
                screen=[width, height, width, height],
                outer=[width, height, 0, 0],
                visual=[width_css, height_css, 1, 0, 0], page=[0, scroll],
                sameObject=True, cssViewport=True, cssResolution=True, cssScreen=True)


def check_worker(binary):
    worker = Worker(binary, 'delta', 'software')
    try:
        worker.send('open', tab=1, url='https://viewport.test/', html=HTML, width=1360, height=820)
        worker.wait(lambda e: e['event'] == 'load' and e['status'] == 'Complete')
        previous = -1
        # Access the same visualViewport object before and after every transition.
        for width, height, zoom, operation in (
                (1360, 820, 100, 'initial'), (560, 900, 100, 'resize'),
                (560, 900, 125, 'zoom'), (1360, 820, 125, 'resize'),
                (1360, 820, 100, 'zoom')):
            if operation == 'resize':
                worker.send('resize', tab=1, width=width, height=height)
            elif operation == 'zoom':
                worker.send('tool', tab=1, action=dict(kind='zoom', percent=zoom))
            assert len(settle(worker)) == width * height * 4
            reply = evaluate(worker, 'JSON.stringify([measure(),changes])')
            actual, count = json.loads(reply['value']['String'])
            assert actual == expected(width, height, zoom), (operation, actual)
            assert count > previous, ('Missing VisualViewport resize event', operation, count)
            previous = count
        evaluate(worker, 'scrollTo(0,80)')
        settle(worker)
        actual = json.loads(evaluate(worker, 'JSON.stringify(measure())')['value']['String'])
        assert actual == expected(1360, 820, scroll=80), actual
        print('PASS worker screen, resize, 125% zoom, CSS queries and VisualViewport scroll')
    finally:
        worker.close()


def check_inspector(binary):
    sizes = [(1360, 820), (560, 900)]
    pages = {}
    for width, height in sizes:
        values = json.dumps(expected(width, height))
        pages[f'/{width}x{height}'] = HTML + """<script>
        const expected = EXPECTED;
        const measured = measure();
        const failure = Object.keys(expected).findIndex(k =>
          JSON.stringify(expected[k]) !== JSON.stringify(measured[k]));
        document.documentElement.style.backgroundColor = 'rgb('+(failure+1)+',121,82)';
        </script>""".replace('EXPECTED', values)
    with serve(pages) as server:
        for width, height in sizes:
            size = f'{width}x{height}'
            png = inspect_png(binary, server.origin + '/' + size, (width, height))
            assert struct.unpack_from('>II', png, 16) == (width, height), size
            pixel = png_top_left(png)
            assert pixel[1:] == [121, 82, 255], ('Fixture not painted', size, pixel)
            fields = list(expected(width, height))
            assert pixel[0] <= len(fields), ('Unknown failing field', size, pixel)
            assert pixel[0] == 0, (size, fields[pixel[0] - 1])
            print('PASS inspector screen, CSS queries and VisualViewport', size)
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--production', action='store_true', help='Use genez-inspect as parent')
    args = parser.parse_args()
    if args.production:
        return check_inspector(args.binary.resolve())
    check_worker(args.binary.resolve())
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
