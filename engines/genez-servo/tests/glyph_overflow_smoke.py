#!/usr/bin/env python3
"""Check real glyph coverage, baseline stability and author clipping in Servo."""
import argparse
import base64
import json
from pathlib import Path

from delta_smoke import evaluate, settle, verify
from render_bench import Worker


WIDTH, HEIGHT = 480, 200
# Original test face, one H with straight stems spanning [-350, 750] units.
# At 80 px/em its ink is 88 px tall, but ascent + descent only cover 48 px.
FONT = Path(__file__).with_name("fixtures") / "glyph-overflow.ttf"


def page():
    data = base64.b64encode(FONT.read_bytes()).decode("ascii")
    return f"""<!doctype html><meta charset=utf-8><style>
    @font-face{{font-family:Ink;src:url(data:font/ttf;base64,{data}) format("truetype")}}
    body{{margin:0;background:#101010}}
    section{{position:absolute;top:80px;width:90px;height:40px;
             font:80px/40px Ink;color:white;transform-origin:0 50%}}
    i{{display:inline-block;width:4px;height:1px;background:red;vertical-align:baseline}}
    #title{{left:10px;text-shadow:0 0 10px black}}
    #zoom{{left:130px;transform:translate3d(0,0,0) scale(1.25)}}
    #clip{{left:270px;overflow:hidden}}
    #small{{left:380px;font-size:40px}}
    </style><section id=title><i></i><span>H</span></section><section id=zoom>H</section>
    <section id=clip>H</section><section id=small>H</section>"""


def bounds(pixels, start, end):
    rows = [y for y in range(HEIGHT)
            if max(pixels[4 * (y * WIDTH + start) + 1:4 * (y * WIDTH + end):4]) >= 128]
    assert rows, f"No glyph at x={start}"
    return rows[0], rows[-1] + 1


def check(worker):
    worker.send("open", tab=1, url="https://ink.test/", html=page(), width=WIDTH, height=HEIGHT)
    worker.wait(lambda e: e["event"] == "load" and e["status"] == "Complete")
    pixels = settle(worker)
    geometry = evaluate(worker, """JSON.stringify(Array.from(document.querySelectorAll('section, i'),
        e => {const r = e.getBoundingClientRect();return [r.top,r.bottom]}))""")
    title, marker, zoom, clip, small = json.loads(geometry["value"]["String"])
    assert title == small == clip == [80, 120] and zoom == [75, 125], (title, zoom, clip, small)
    baseline = marker[1]
    measured = [bounds(pixels, *span) for span in [(15, 100), (130, 250), (270, 360), (380, 470)]]
    expected = [(baseline - 60, baseline + 28), (45, 155), (80, 120), (78, 122)]
    for name, actual, target in zip(("shadow", "zoom", "hidden", "small"), measured, expected):
        assert all(abs(a - b) <= 1 for a, b in zip(actual, target)), (name, actual, target, measured)
    verify(worker, "ink", pixels)
    evaluate(worker, "document.querySelector('#title').style.transform='translateY(-13px)'")
    moved = settle(worker)
    assert bounds(moved, 15, 100) == tuple(y - 13 for y in measured[0])
    verify(worker, "moved", moved)
    print("PASS: shadow, zoom, overflow:hidden, font sizes and delta update", measured)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--renderer", choices=("software", "auto"), default="software")
    args = parser.parse_args()
    worker = Worker(args.binary.resolve(), "delta", args.renderer)
    try:
        print(worker.renderer_backend, worker.renderer)
        check(worker)
    finally:
        worker.close()


if __name__ == "__main__":
    main()
