#!/usr/bin/env python3
"""Compare responsive layout, generated shapes and CSS masks in real Servo frames."""
import argparse
import base64
import json
from pathlib import Path
import struct
import zlib

from delta_smoke import evaluate, settle
from render_bench import Worker


def coverage_image():
    """Black, half-transparent cyan and transparent pixels distinguish alpha from red."""
    def chunk(tag, data):
        return (struct.pack(">I", len(data)) + tag + data +
                struct.pack(">I", zlib.crc32(tag + data)))

    row = bytes([0]) + bytes([0, 0, 0, 255]) * 12 + bytes([0, 255, 255, 128]) * 12 + bytes(48)
    image = (bytes.fromhex("89504e470d0a1a0a") +
             chunk(b"IHDR", struct.pack(">IIBBBBB", 36, 12, 8, 6, 0, 0, 0)) +
             chunk(b"IDAT", zlib.compress(row * 12)) + chunk(b"IEND", b""))
    return "data:image/png;base64," + base64.b64encode(image).decode("ascii")


HTML = """<!doctype html><meta charset=utf-8><style>
body { margin:0; background:#102030; font:16px/28px sans-serif }
body:not(:has(.active)) { --surface:quiet }
body:has(.active) { --surface:busy }
#host:has(> i) p { --child:present }
#host b:has(+ i) { --next:present }
#host { position:absolute; top:590px }
#mask,#ring,#star { position:absolute; top:0; width:120px; height:120px; background:#d06020 }
#mask { mask-image:url(MASK); mask-size:contain; mask-repeat:no-repeat; mask-position:center }
#mask i { position:absolute; inset:50px 0 0; background:inherit }
#ring { left:140px; box-sizing:border-box; padding:8px; border-radius:20px;
        -webkit-mask-image:linear-gradient(black 0 0),linear-gradient(black 0 0);
        -webkit-mask-clip:content-box,border-box; -webkit-mask-origin:content-box,border-box;
        mask-composite:exclude }
#star { left:280px; clip-path:polygon(50% 0,62% 38%,100% 50%,62% 62%,
                                     50% 100%,38% 62%,0 50%,38% 38%) }
main { padding-top:120px }
#card { width:50%; max-width:120px; aspect-ratio:3/4; overflow:hidden }
#card i { display:block; height:100% }
#box { width:100px; aspect-ratio:2; padding:4px; border:6px solid; box-sizing:border-box }
#heading { font:20px/30px monospace }
br { display:none }
@media (min-width:450px) { br { display:block } }
#inline { display:inline-flex; align-items:center }
#inline i { width:44px; height:44px }
#title,#normal { color:white; font:18px/30px monospace; width:25ch }
#title { text-wrap:balance }
#grid { display:grid; width:342px; position:absolute; top:720px }
#grid label { display:flex; gap:8px; max-width:384px; font-size:12px }
#edge { position:relative; padding:24px 12px 20px 40px; width:270px; height:60px }
#track { width:240px }
#track div { height:520px }
#track p { margin:0; height:20px; transform-origin:0 50%; transform:skewX(10deg) }
#edge i { position:absolute; right:0; bottom:0; width:50px; height:40px }
</style>
<div id=mask><i></i></div><div id=ring></div><div id=star></div>
<main><div id=card><i></i></div><div id=box></div><div id=heading>aaa <br>bbb</div>
<div id=line><span id=inline><i></i>text</span></div>
<div id=title>aaaaa bbbbb ccccc ddddd eeeee</div>
<div id=normal>aaaaa bbbbb ccccc ddddd eeeee</div></main>
<div id=host><p></p><b></b></div>
<div id=grid><article id=item><label><input type=checkbox><span>
A long label on a single flex row should wrap without widening the surrounding grid.
It has enough words to require a second line inside the available space.
</span></label></article><div id=edge><i></i></div>
<div id=track><div></div><p></p></div></div>"""


def rgb(frame, x, y, expected):
    offset = 4 * (y * 480 + x)
    actual = tuple(frame[offset:offset+3])
    assert max(abs(a - b) for a, b in zip(actual, expected)) <= 2, (x, y, actual, expected)


def run(worker):
    def js(expression):
        result = evaluate(worker, "JSON.stringify((" + expression + "))")
        return json.loads(result["value"]["String"])

    worker.send("open", tab=1, url="https://layout.test/", width=480, height=640,
                html=HTML.replace("MASK", coverage_image()))
    worker.wait(lambda e: e["event"] == "load" and e["status"] == "Complete")
    frame = settle(worker)
    background = (16, 32, 48)
    solid = (208, 96, 32)
    half = (112, 64, 40)
    for x, y, color in [(18, 12, background), (15, 60, solid), (60, 60, half),
                         (100, 60, background), (60, 108, background),
                         (142, 2, background), (200, 4, solid), (200, 40, background),
                         (340, 60, solid), (340, 20, solid), (294, 14, background)]:
        rgb(frame, x, y, color)

    sizes = js("[card.offsetHeight,card.firstChild.offsetHeight,box.offsetHeight,heading.offsetHeight,line.offsetHeight]")
    assert sizes[:4] == [160, 160, 50, 60] and 48 <= sizes[4] <= 56, sizes
    assert js("getComputedStyle(title).textWrapStyle") == "balance"
    assert js("[title.offsetHeight,normal.offsetHeight]") == [60, 60]

    def first_line_width(top):
        return max(x for y in range(top, top + 30) for x in range(290)
                   if frame[4 * (480 * y + x)] > 120)

    balanced, normal = map(first_line_width, js("[title.offsetTop,normal.offsetTop]"))
    assert balanced + 20 < normal, (balanced, normal)
    assert js("item.offsetWidth") == 342
    dimensions = js("[edge.scrollWidth,edge.scrollHeight]")
    assert dimensions == [322, 104], dimensions
    js("edge.firstChild.style.cssText='right:-12px;bottom:-6px'")
    settle(worker)
    overflow = js("[edge.scrollWidth,edge.scrollHeight]")
    assert overflow == [334, 110], overflow
    js("edge.firstChild.style.cssText=''")
    assert js("[edge.scrollWidth,edge.scrollHeight]") == [322, 104]
    skewed = js("track.scrollWidth")
    assert skewed == 242, skewed

    for change, expected in [
        ("1", ["quiet", "", ""]),
        ("host.insertAdjacentHTML('beforeend','<i></i>')", ["quiet", "present", "present"]),
        ("host.lastChild.className='active'", ["busy", "present", "present"]),
        ("host.lastChild.remove()", ["quiet", "", ""]),
    ]:
        js("(" + change + ",1)")
        state = js("""[getComputedStyle(document.body).getPropertyValue('--surface'),
            getComputedStyle(host.firstChild).getPropertyValue('--child'),
            getComputedStyle(host.children[1]).getPropertyValue('--next')]""")
        assert state == expected, (change, state)

    js("mask.style.maskImage='none'")
    rgb(settle(worker), 95, 60, solid)
    js("mask.style.removeProperty('mask-image')")
    rgb(settle(worker), 95, 60, background)
    js("mask.style.maskImage='url(data:image/png;base64,AAAA)'")
    rgb(settle(worker), 15, 60, background)

    js("star.style.transform='translateX(40px)'")
    moved = settle(worker)
    rgb(moved, 380, 60, solid)
    rgb(moved, 295, 60, background)
    js("star.style.clipPath='none'")
    rgb(settle(worker), 334, 14, solid)
    js("star.style.removeProperty('clip-path')")
    rgb(settle(worker), 334, 14, background)
    worker.send("resize", tab=1, width=216, height=640)
    settle(worker)
    assert js("[card.offsetHeight,heading.offsetHeight]") == [144, 30]
    print("PASS alpha, exclusion, polygons, responsive geometry and live relative selectors")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    engine = Worker(args.binary.resolve(), "raw", "software")
    try:
        run(engine)
    finally:
        engine.close()
