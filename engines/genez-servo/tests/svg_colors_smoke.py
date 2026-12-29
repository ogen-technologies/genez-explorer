#!/usr/bin/env python3
"""Verify that inline SVGs use the document's computed colors and stale images are evicted."""
import argparse
import json
import time
from pathlib import Path

from delta_smoke import evaluate, raw, settle, verify
from render_bench import Worker


WIDTH, HEIGHT = 448, 96
HTML = """<!doctype html><meta charset=utf-8><style>
body{margin:0;background:#101010;color:#40a080}
svg{display:block;float:left;width:64px;height:64px}
.css-fill{fill:currentColor;color:#6684ee}
.css-stroke{stroke:color-mix(in srgb,currentColor 50%,#4080c0);fill:none}
body.changed{color:#c04040}
body.changed .css-fill{fill:#2080dd}
#animated{position:absolute;left:8px;top:68px;width:56px;height:24px;color:#40a080}
body.animate #animated{transition:color .45s linear;color:#c04040}
body.alpha #animated{color:rgb(64 160 128 / 50%)}
body.two-inks #animated{fill:#11aacc;stroke:#dd5522}
</style>
<svg viewBox="0 0 64 64" fill="currentColor"><rect width="64" height="64"/></svg>
<svg viewBox="0 0 64 64" stroke="currentColor" fill="none">
  <path d="M0 32H64" stroke-width="12"/>
</svg>
<svg viewBox="0 0 64 64" fill="currentColor" color="#66aa5580">
  <rect width="64" height="64"/>
</svg>
<svg viewBox="0 0 64 64" class="css-fill"><rect width="64" height="64"/></svg>
<svg viewBox="0 0 64 64" fill="url(#tone)">
  <defs><linearGradient id="tone">
    <stop stop-color="#ff0000"/><stop offset="1" stop-color="#0000ff"/>
  </linearGradient></defs>
  <rect width="64" height="64"/>
</svg>
<svg viewBox="0 0 64 64">
  <g color="#bb2266"><path fill="currentColor" d="M0 0H64V64H0Z"/></g>
</svg>
<svg viewBox="0 0 64 64" class="css-stroke">
  <path d="M0 32H64" stroke-width="12"/>
</svg>
<svg id="animated" viewBox="0 0 56 24" fill="currentColor" stroke-width="4">
  <rect width="36" height="24"/><rect x="20" width="36" height="24"/>
</svg>"""


def pixel(pixels, x, y):
    offset = 4 * (WIDTH * y + x)
    return tuple(pixels[offset:offset+3])


def check_colors(pixels, expected):
    for i, target in enumerate(expected):
        actual = pixel(pixels, 64 * i + 32, 32)
        assert max(abs(a - b) for a, b in zip(target, actual)) <= 3, (i, target, actual)


def check_transition(worker, initial):
    # A repaint-only animation must not show unpainted frames while a
    # replacement image is being decoded or rasterized.
    start = pixel(initial, 16, 80)
    assert start == (64, 160, 128), start
    end = (192, 64, 64)
    evaluate(worker, "document.body.className='animate'")
    deadline = time.monotonic() + 2
    samples = []
    while time.monotonic() < deadline:
        color = pixel(raw(worker), 16, 80)
        samples.append(color)
        assert min(color) >= 48 and max(color) <= 210, samples
        if color == end:
            break
        time.sleep(.015)
    assert samples[-1] == end and len(set(samples) - {start, end}) > 0, samples
    verify(worker, "svg-transition", settle(worker))

    # Semitransparent overlapping paths must blend separately. A mask tinted
    # as a single layer would have the same color at both points.
    evaluate(worker, "document.body.className='alpha'")
    alpha = settle(worker)
    for x, target in ((16, (40, 88, 72)), (36, (52, 124, 100))):
        actual = pixel(alpha, x, 80)
        assert max(abs(a - b) for a, b in zip(actual, target)) <= 2, (x, actual)
    verify(worker, "svg-alpha", alpha)

    evaluate(worker, "document.body.className='two-inks'")
    colored = settle(worker)
    assert pixel(colored, 16, 80) == (17, 170, 204), pixel(colored, 16, 80)
    assert pixel(colored, 28, 80) == (221, 85, 34), pixel(colored, 28, 80)
    verify(worker, "svg-two-inks", colored)
    evaluate(worker, "document.body.className=''")
    restored = settle(worker)
    assert restored == initial, "Returning from multiple inks left a stale image"
    verify(worker, "svg-reenable-tint", restored)


def check(worker):
    worker.send("open", tab=1, url="https://inline-svg.test/", html=HTML,
                width=WIDTH, height=HEIGHT)
    worker.wait(lambda e: e["event"] == "load" and e["status"] == "Complete")
    initial = settle(worker)
    parent = (64, 160, 128)
    explicit = (59, 93, 51)
    gradient = (126, 0, 129)
    local = (187, 34, 102)
    check_colors(initial, (parent, parent, explicit, (102, 132, 238),
                           gradient, local, (64, 144, 160)))
    verify(worker, "svg-initial", initial)

    evaluate(worker, "document.body.className='changed'")
    changed = settle(worker)
    parent = (192, 64, 64)
    check_colors(changed, (parent, parent, explicit, (32, 128, 221),
                           gradient, local, (128, 96, 128)))
    verify(worker, "svg-repaint", changed)

    evaluate(worker, "document.body.className=''")
    restored = settle(worker)
    assert restored == initial, "Inline SVG did not return to its initial colors"
    verify(worker, "svg-restored", restored)
    check_transition(worker, initial)
    # Only the private clone may be changed by serialization.
    attrs = evaluate(worker, """JSON.stringify(Array.from(document.querySelectorAll('svg'),
        e => [e.getAttribute('color'),e.getAttribute('fill'),e.getAttribute('stroke')]))""")
    attrs = json.loads(attrs["value"]["String"])
    assert attrs[0] == [None, "currentColor", None] and attrs[3] == [None] * 3, attrs
    print("PASS: SVG currentColor, alpha, gradients, CSS fill and stroke, transitions and updates")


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
