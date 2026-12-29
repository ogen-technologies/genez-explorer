#!/usr/bin/env python3
"""Verify variable web font selection, shaping and rasterization without a network."""
import argparse
import base64
import json
from pathlib import Path

from delta_smoke import evaluate, settle, verify
from render_bench import Worker


WIDTH, ROW = 224, 88
FONT = (Path(__file__).resolve().parents[3] / "apps/genez-desktop/assets/design-system"
        / "fonts/source/manrope-latin-wght-normal.woff2")


def page():
    data = base64.b64encode(FONT.read_bytes()).decode("ascii")
    return f"""<!doctype html><meta charset=utf-8><style>
    @font-face{{font-family:Axes;font-weight:200 800;
        src:url(data:font/woff2;base64,{data}) format("woff2-variations")}}
    body{{margin:0;background:black;color:white}}
    div{{font:200 64px/{ROW}px Axes,monospace;font-synthesis:none;width:max-content}}
    #heavy{{font-weight:800}}
    #axis{{font-variation-settings:"wght" 800}}
    </style>
    <div>HHHH</div><div id=heavy>HHHH</div><div id=axis>HHHH</div>"""


def check(worker):
    worker.send("open", tab=1, url="https://variable-fonts.test/", html=page(),
                width=WIDTH, height=3 * ROW)
    worker.wait(lambda e: e["event"] == "load" and e["status"] == "Complete")
    pixels = settle(worker)
    measure = """JSON.stringify(Array.from(document.querySelectorAll('div'),
        e => e.getBoundingClientRect().width))"""
    widths = json.loads(evaluate(worker, measure)["value"]["String"])
    # Manrope H advances at 64px are 42.24 and 46.976px at wght 200 and 800.
    # Allow for per-glyph hinting and rounding in the shaping backend.
    for actual, expected in zip(widths, (169, 188, 188)):
        assert abs(actual - expected) < 3, widths
    stride = 4 * WIDTH * ROW
    ink = [sum(pixels[i:i+stride:4]) for i in range(0, 3 * stride, stride)]
    assert 0 < 2 * ink[0] < ink[1] and abs(ink[2] - ink[1]) < .02 * ink[1], ink
    verify(worker, "font-axes", pixels)

    evaluate(worker, """document.getElementById('axis').style.fontVariationSettings='"wght" 200'""")
    changed = settle(worker)
    widths = json.loads(evaluate(worker, measure)["value"]["String"])
    assert widths[2] == widths[0], widths
    assert changed[:2*stride] == pixels[:2*stride]
    assert changed[2*stride:] == changed[:stride], "Stale glyphs after a weight change"
    verify(worker, "font-axes-update", changed)

    # A white glyph on black with a single coverage value must have neutral
    # edges. Check inherited styling, invalidation and restoration of the
    # renderer default without assuming that LCD subpixel AA is available.
    prop = "-webkit-font-smoothing"
    value = evaluate(worker, f"""
        document.body.style.setProperty('{prop}','antialiased');
        getComputedStyle(document.getElementById('heavy')).getPropertyValue('{prop}')
    """)["value"]["String"]
    assert value == "antialiased", value
    gray = settle(worker)
    assert gray[0::4] == gray[1::4] == gray[2::4], "Colored edges in grayscale glyphs"
    assert any(0 < level < 255 for level in gray[0::4]), "No antialiased glyphs"
    verify(worker, "grayscale-glyphs", gray)
    evaluate(worker, f"document.body.style.removeProperty('{prop}')")
    assert settle(worker) == changed, "Stale glyphs after restoring font smoothing"
    print("PASS: WOFF2 variations, font-weight, explicit axis, smoothing and repaint")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--renderer", choices=("software", "auto"), default="software")
    args = parser.parse_args()
    worker = Worker(args.binary.resolve(), "delta", args.renderer)
    try:
        check(worker)
    finally:
        worker.close()


if __name__ == "__main__":
    main()
