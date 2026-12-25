#!/usr/bin/env python3
"""Check CSS media rules and matchMedia on a direct-color sRGB desktop.

Pass a development worker, or use --production /path/to/genez-inspect to run
the same page through the packaged browser and its normal sandbox.
"""

import argparse
import json
from pathlib import Path

from delta_smoke import evaluate, settle, verify
from render_fixture import inspect_png, serve
from render_bench import Worker, png_top_left


QUERIES = {
    "(color)": True,
    "(color: 8)": True,
    "(color: 24)": False,
    "(min-color: 8)": True,
    "(max-color: 7)": False,
    "(7 < color <= 8)": True,
    "(color > 8)": False,
    "(color-index)": False,
    "(color-index: 0)": True,
    "(min-color-index: 1)": False,
    "(monochrome)": False,
    "(monochrome: 0)": True,
    "(monochrome >= 1)": False,
    "(grid)": False,
    "(grid: 0)": True,
    "(grid: 1)": False,
    "(grid: 2)": False,
    "(color-gamut)": True,
    "(COLOR-GAMUT: sRGB)": True,
    "(color-gamut: p3)": False,
    "(color-gamut: rec2020)": False,
    "(min-color-gamut: srgb)": False,
    "(forced-colors)": False,
    "(forced-colors: none)": True,
    "(forced-colors: active)": False,
    "(display-mode)": True,
    "(display-mode: browser)": True,
    "(display-mode: fullscreen)": False,
    "(display-mode: minimal-ui)": False,
    "(display-mode: standalone)": False,
    "not (display-mode: standalone)": True,
}

# The green and blue channels test CSS rule evaluation and cascade. The red
# channel identifies a failing JS query (one-based), even through the CLI.
HTML = """<!doctype html><meta charset=utf-8><style>
html { background:#bd1313 }
@media screen and (color:8) and (color-gamut:srgb) and (forced-colors:none)
  and (display-mode:browser) and (grid:0) and (monochrome:0) and (color-index:0) {
    html { background:rgb(var(--error,255),119,89) }
}
@media (min-color:9), (color-gamut:p3), (forced-colors:active), (display-mode:standalone) {
    html { background:#da1818 }
}
</style><body><script>
const cases = Object.entries(QUERIES);
const failure = cases.findIndex(([query,expected]) => matchMedia(query).matches !== expected);
document.documentElement.style.setProperty('--error', String(failure + 1));
</script>""".replace("QUERIES", json.dumps(QUERIES))


def check_pixel(pixel):
    assert pixel[1:] == [119, 89, 255], ("Unexpected CSS media rule", pixel)
    if pixel[0]:
        assert pixel[0] <= len(QUERIES), ("JS fixture did not run", pixel)
        query = list(QUERIES)[pixel[0] - 1]
        raise AssertionError((query, "expected", QUERIES[query]))


def check_worker(binary):
    worker = Worker(binary, "delta", "software")
    try:
        worker.send("open", tab=1, url="https://media-features.test/", html=HTML,
                    width=640, height=360)
        worker.wait(lambda e: e["event"] == "load" and e["status"] == "Complete")
        for width in (640, 360):
            if width == 360:
                worker.send("resize", tab=1, width=width, height=360)
            pixels = settle(worker)
            assert len(pixels) == width * 360 * 4
            check_pixel(list(pixels[:4]))
            reply = evaluate(worker, """JSON.stringify([
                screen.colorDepth, matchMedia('(color: 8) and (min-width: 500px)').matches
            ])""")
            assert json.loads(reply["value"]["String"]) == [24, width >= 500], reply
            verify(worker, f"media-features-{width}", pixels)
    finally:
        worker.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--production", action="store_true", help="Use genez-inspect as parent")
    args = parser.parse_args()
    if args.production:
        with serve({"/": HTML}) as server:
            data = inspect_png(args.binary.resolve(), server.origin + "/", (640, 360))
            check_pixel(png_top_left(data))
    else:
        check_worker(args.binary.resolve())
    print(f"PASS CSS desktop media rules and {len(QUERIES)} matchMedia checks")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
