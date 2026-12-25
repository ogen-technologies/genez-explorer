#!/usr/bin/env python3
"""Compare the two WebRender paths pixel for pixel on offline documents."""
import argparse
import base64
import hashlib
import io
import os
from pathlib import Path

from PIL import Image, ImageDraw

from delta_smoke import evaluate, settle
from render_bench import Worker


def page():
    texture = Image.new("RGBA", (640, 540))
    draw = ImageDraw.Draw(texture)
    draw.ellipse((239, 157, 410, 390), outline="#c0dede", width=28)
    draw.rectangle((392, 214, 413, 237), fill="#3900aa")
    data = io.BytesIO()
    texture.save(data, format="PNG")
    uri = "data:image/png;base64," + base64.b64encode(data.getvalue()).decode()
    return f"""<!doctype html><meta charset=utf-8><style>
    body{{margin:0;background:#163858;overflow:hidden}}
    #clip{{position:absolute;left:40px;top:15px;width:718px;height:578px;overflow:hidden;border-radius:20px}}
    #box{{transform:translate(1px,1px);width:720px;height:570px}}
    #ring{{transform:rotate(3deg);position:absolute;top:0;left:20px}}
    #row{{position:absolute;left:0;top:10px;width:680px;height:235px;
       background:url({uri}) repeat-x;background-size:128px 108px;background-position:5px 75px}}
    #label{{position:absolute;left:400px;top:320px;color:white}}
    </style><div id="clip"><div id="box"><img id="ring" src="{uri}">
    <div id="row"></div><span id="label">alpha</span></div></div>"""


STEPS = [
    "void 0",
    "box.style.transform='translate3d(-17px,8px,0)'",
    "ring.style.transform='rotate(37deg)'",
    "row.style.backgroundPosition='-39px 75px'",
    "row.style.backgroundPosition='89px 75px'",
    "box.style.transform='translate(8.35px,-5.7px)'",
    "box.style.transform='scale(1.13)'",
    "label.textContent='beta';label.style.color='yellow'",
    "ring.style.transform='perspective(630px) rotateY(25deg)'",
    "box.style.transform='none';ring.style.transform='rotate(5deg)'",
    "row.remove();ring.remove()",
]


def run(binary, enabled):
    os.environ["GENEZ_DYNAMIC_SCENE"] = "1" if enabled else "0"
    worker = Worker(binary.resolve(), "raw", "software")
    try:
        worker.send("open", tab=1, url="https://scene.test/", html=page(),
                    width=800, height=620, resources=[])
        worker.wait(lambda e: e["event"] == "load" and e["status"] == "Complete")
        frames = []
        for script in STEPS:
            evaluate(worker, script)
            frames.append(settle(worker))
        return frames
    finally:
        worker.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--reference", type=Path)
    args = parser.parse_args()
    reference = run(args.binary, False)
    frames = run(args.binary, True)
    if args.reference:
        # Transparent-margin clipping changes interpolation rounding on
        # llvmpipe by at most one channel level on a few edge samples.
        baseline = run(args.reference, False)
        for i, (old, new) in enumerate(zip(baseline, reference, strict=True)):
            delta = [abs(x-y) for x, y in zip(old, new, strict=True) if x != y]
            assert max(delta, default=0) <= 1, (STEPS[i], max(delta))
            assert len(delta) <= len(new) // 10_000, (STEPS[i], len(delta))
            assert old[3::4] == new[3::4], STEPS[i]
    for i, (expected, actual) in enumerate(zip(reference, frames, strict=True)):
        difference = sum(x != y for x, y in zip(expected, actual, strict=True))
        print(i, hashlib.sha256(actual).hexdigest()[:12], difference)
        assert not difference, (STEPS[i], difference)
        if i and i != 4:
            assert actual != frames[i-1], STEPS[i]
    assert frames[3] == frames[4], "repeat-x lost its phase at the tile boundary"
