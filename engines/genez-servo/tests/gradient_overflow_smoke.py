#!/usr/bin/env python3
"""Verify gradient interpolation and GPU row boundaries on a real Servo frame."""
import argparse
from pathlib import Path

from delta_smoke import evaluate, settle, verify
from render_bench import Worker


WIDTH, HEIGHT = 640, 160


def page():
    # Three header texels and 1021 colors fill a WebRender row. The midpoint
    # mixes the final red texel of that row with the first blue of the next.
    stops = ",".join(["red"] * 1020 + ["red 25%", "blue 75%"] +
                     ["blue"] * 75 + ["blue 90%", "lime 90%", "lime 100%"])
    return f"""<!doctype html><meta charset=utf-8><style>
    body{{margin:0;background:black;display:flex}}
    div{{width:160px;height:160px}}
    #ring{{background:conic-gradient(in oklab,
        transparent 0deg 30deg, yellow 62deg, white 84deg, yellow 98deg,
        transparent 128deg 210deg, cyan 242deg, white 264deg, cyan 278deg,
        transparent 308deg 360deg)}}
    #linear{{background:linear-gradient(135deg in srgb,{stops})}}
    #radial{{background:radial-gradient(circle 64px in srgb,{stops})}}
    #conic{{background:conic-gradient(in srgb,{stops})}}
    </style><div id=ring></div><div id=linear></div><div id=radial></div><div id=conic></div>"""


def check_pixels(pixels, rotated=False):
    def rgb(x, y):
        i = 4 * (y * WIDTH + x)
        return tuple(pixels[i:i+3])

    # The two bright lobes should rotate without changing the other gradients.
    for x, y, bright in [(80, 16, rotated), (80, 144, rotated),
                         (16, 80, not rotated), (144, 80, not rotated)]:
        assert (rgb(x, y)[1] > 220) == bright, (x, y, rgb(x, y))

    colors = [(255, 0, 0), (128, 0, 128), (0, 0, 255), (0, 255, 0)]
    samples = [
        [(15, 15), (79, 80), (131, 131), (156, 156)],
        [(88, 80), (111, 80), (132, 80), (154, 80)],
        [(96, 16), (79, 144), (32, 32), (64, 16)],
    ]
    for column, points in enumerate(samples, 1):
        for (x, y), expected in zip(points, colors):
            actual = rgb(column * 160 + x, y)
            assert max(abs(a - b) for a, b in zip(actual, expected)) <= 8, (
                column, x, y, actual, expected)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--renderer", choices=("software", "auto"), default="software")
    args = parser.parse_args()
    worker = Worker(args.binary.resolve(), "delta", args.renderer)
    try:
        worker.send("open", tab=1, url="https://gradient.test/", html=page(),
                    width=WIDTH, height=HEIGHT)
        worker.wait(lambda e: e["event"] == "load" and e["status"] == "Complete")
        for angle in (0, 90):
            if angle:
                evaluate(worker, "document.getElementById('ring').style.transform='rotate(90deg)'")
            pixels = settle(worker)
            check_pixels(pixels, rotated=angle != 0)
            verify(worker, f"gradient-{angle}", pixels)
        print("PASS: Oklab, 1100 stops, hard edges, row boundaries and rotation", worker.renderer)
    finally:
        worker.close()


if __name__ == "__main__":
    main()
