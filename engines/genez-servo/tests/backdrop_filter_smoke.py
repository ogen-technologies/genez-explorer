#!/usr/bin/env python3
"""Verify backdrop compositing, clipping and invalidation on native RGBA frames."""
import argparse
import json
from pathlib import Path

from delta_smoke import evaluate, settle, verify
from render_bench import Worker


WIDTH, HEIGHT = 448, 192
HTML = """<!doctype html><meta charset=utf-8><style>
html,body{margin:0;background:#191d25}
div,b{position:absolute}
#source{left:24px;top:24px;width:160px;height:120px;background:#101010}
#right{inset:0 0 0 80px;background:#f0f0f0}
#glass{left:20px;top:24px;transform:translateX(4px);width:160px;height:120px;
       background:rgb(255 255 255 / 20%);border-radius:24px;
       backdrop-filter:blur(20px) saturate(1.35)}
#glass b{left:18px;top:23px;width:20px;height:20px;background:#f06333}
#panel{left:220px;top:24px;width:192px;height:120px;background:rgb(100 120 160)}
#gray,#fade{width:96px;height:120px;top:0}
#gray{left:0;-webkit-backdrop-filter:saturate(0)}
#gray b{position:fixed;right:12px;bottom:12px;width:12px;height:12px;background:#00ff00}
#fade{right:0;opacity:.5;backdrop-filter:invert(1)}
#strip{top:152px;left:24px;width:288px;height:32px;
       background:color-mix(in srgb,#205080 25%,#60b020)}
#strip div{width:96px;height:100%}
#strip b{inset:0;backdrop-filter:invert(1)}
#transformed{transform:translateX(96px)}
#isolated{opacity:.5}
#nested{left:192px;backdrop-filter:invert(1)}
iframe{position:absolute;left:188px;top:24px;width:24px;height:120px;border:0}
</style>
<div id=source><div id=right></div></div><div id=glass><b></b></div>
<div id=panel><div id=gray><b></b></div><div id=fade></div></div>
<div id=strip><div id=isolated><b></b></div><div id=transformed><b></b></div>
<div id=nested><b></b></div></div>
<iframe srcdoc="<style>body{margin:0;backdrop-filter:invert(1);height:120px}
div{background:red;height:24px}</style><div></div>"></iframe>"""


def pixel(pixels, x, y):
    offset = 4 * (y * WIDTH + x)
    return tuple(pixels[offset:offset+3])


def expect(pixels, x, y, expected, tolerance=3):
    color = pixel(pixels, x, y)
    assert max(abs(a - b) for a, b in zip(color, expected)) <= tolerance, (
        x, y, color, expected)


def check_glass(pixels, seam):
    # A translated, rounded, translucent panel must not blur its own contents.
    expect(pixels, 25, 25, (16, 16, 16))
    expect(pixels, 52, 57, (240, 99, 51))
    expect(pixels, 23, 80, (25, 29, 37))
    # Off the boundary, a foreground fill is composited *after* filtering.
    expect(pixels, 32, 90, (64, 64, 64), 6)
    left, middle, right = [pixel(pixels, seam + dx, 90)[0] for dx in (-20, 0, 20)]
    assert 74 < left < 132 and 136 < middle < 172 and 178 < right < 236, (
        seam, left, middle, right)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--renderer", choices=("software", "auto"), default="software")
    args = parser.parse_args()
    worker = Worker(args.binary.resolve(), "delta", args.renderer)
    try:
        worker.send("open", tab=1, url="https://backdrop.test/", html=HTML,
                    width=WIDTH, height=HEIGHT)
        worker.wait(lambda e: e["event"] == "load" and e["status"] == "Complete")
        support = json.loads(evaluate(worker, """JSON.stringify([
          CSS.supports('backdrop-filter','blur(20px) saturate(1.35)'),
          CSS.supports('-webkit-backdrop-filter','saturate(0)'),
          CSS.supports('backdrop-filter','blur(-2px)'),
          getComputedStyle(document.getElementById('glass')).backdropFilter
        ])""")["value"]["String"])
        assert support[:3] == [True, True, False] and "blur(" in support[3], support

        initial = settle(worker)
        check_glass(initial, 104)
        expect(initial, 250, 78, (119, 119, 119))
        expect(initial, 298, 126, (0, 255, 0))
        # Half opacity must apply once to the inverted backdrop.
        expect(initial, 350, 78, (128, 128, 128))
        # A transparent opacity group isolates its descendants. A transform
        # alone does not. A nested backdrop may not invert its parent twice.
        expect(initial, 72, 168, (80, 152, 56))
        expect(initial, 168, 168, (175, 103, 199))
        expect(initial, 264, 168, (175, 103, 199))
        # A transparent child document may only sample its own contents.
        expect(initial, 200, 36, (255, 0, 0))
        expect(initial, 200, 90, (25, 29, 37))
        verify(worker, "backdrop-initial", initial)

        evaluate(worker, "document.getElementById('right').style.left='96px'")
        moved = settle(worker)
        check_glass(moved, 120)
        verify(worker, "backdrop-repaint", moved)

        evaluate(worker, """for(const id of ['glass','gray','fade'])
          document.getElementById(id).style.backdropFilter='none'""")
        disabled = settle(worker)
        expect(disabled, 116, 90, (64, 64, 64))
        expect(disabled, 124, 90, (243, 243, 243))
        expect(disabled, 298, 126, (100, 120, 160))
        # Removing the filter also removes the fixed descendant's containing block.
        expect(disabled, WIDTH - 18, HEIGHT - 18, (0, 255, 0))
        verify(worker, "backdrop-disabled", disabled)

        evaluate(worker, """document.getElementById('right').style.left='';
          for(const id of ['glass','gray','fade'])
            document.getElementById(id).style.backdropFilter=''""")
        restored = settle(worker)
        assert restored == initial, "Enabling backdrop filters again changed the original pixels"
        verify(worker, "backdrop-restored", restored)
        print("PASS: backdrop blur, saturation, opacity, radius, isolation, fixed descendants and updates")
    finally:
        worker.close()


if __name__ == "__main__":
    main()
