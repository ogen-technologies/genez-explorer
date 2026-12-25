#!/usr/bin/env python3
"""Check physical Flexbox positions and SVG repaint in the worker or packaged browser."""
import argparse
import io
from pathlib import Path
import time

from PIL import Image, ImageChops

from delta_smoke import settle
from render_fixture import inspect_png, serve
from render_bench import Worker


SIZE = (640, 820)
FIXTURES = Path(__file__).parent / "fixtures"


def worker_frame(binary, html, size):
    worker = Worker(binary, "raw", "software")
    try:
        worker.send("open", tab=1, url="https://layout.test/", html=html, width=size[0], height=size[1])
        worker.wait(lambda e: e["event"] == "load" and e["status"] == "Complete")
        time.sleep(.4)  # Let the fixture change CSS and SVG attributes after its first paint.
        return Image.frombytes("RGBA", size, settle(worker)).convert("RGB")
    finally:
        worker.close()


def check_grid(frame):
    # Physical positions for the 64 combinations, independently checked in Brave.
    expected = Image.new("RGB", (640, 640), "#e8edf2")
    for row in range(8):
        rtl, column, reverse = row >= 4, row % 4 >= 2, row % 2 == 1
        start = 56 if rtl and not column else 0
        flex_start = 56 - start if reverse else start
        # flex-start, flex-end, start, end, space-between, center, left, right
        offsets = (flex_start, 56 - flex_start, start, 56 - start, flex_start, 28, 0,
                   0 if column else 56)
        for col, offset in enumerate(offsets):
            x, y = 80 * col + 4, 80 * row + 4
            expected.paste("#203040", (x, y, x + 72, y + 72))
            if column:
                y += offset
                x += 56 if rtl else 0
            else:
                x += offset
            expected.paste("#00cc88", (x, y, x + 16, y + 16))
    diff = ImageChops.difference(frame.crop((0, 0, 640, 640)), expected)
    assert not diff.getbbox(), ("Incorrect flex alignment", diff.getbbox())


def check_svg(frame):
    assert frame.getpixel((0, 800)) == (0, 255, 0), "Late updates did not run"
    probes = {20: "3878bc", 60: "9c3064", 90: "9c3064", 120: "4252c8",
              200: "1c9464", 280: "7038bc", 360: "348850", 400: "fd0001",
              480: "3878bc", 520: "3878bc", 600: "9c3064"}
    for x, color in probes.items():
        rgb = frame.getpixel((x, 680))
        assert max(abs(a - b) for a, b in zip(rgb, bytes.fromhex(color))) <= 2, (x, rgb, color)
    # Test glyph presence instead of assuming a specific installed system font.
    for left in range(0, 640, 160):
        label = frame.crop((left, 720, left + 160, 800)).convert("L")
        assert sum(label.histogram()[:128]) > 50, ("Missing SVG text", left)
    end = frame.crop((428, 720, 472, 800)).convert("L")
    assert sum(end.histogram()[:128]) > 12, "textLength did not cover the whole text path"


def render(args, filename, size):
    html = (FIXTURES / filename).read_text(encoding="utf-8")
    if args.production:
        with serve({"/": html}) as server:
            data = inspect_png(args.binary.resolve(), server.origin + "/", size, delay=950)
        with Image.open(io.BytesIO(data)) as png:
            frame = png.convert("RGB")
    else:
        frame = worker_frame(args.binary.resolve(), html, size)
    assert frame.size == size, frame.size
    return frame


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--production", action="store_true", help="Use genez-inspect as parent")
    args = parser.parse_args()
    frame = render(args, "flex-and-svg.html", SIZE)
    check_grid(frame)
    check_svg(frame)
    print("PASS 64 flex positions, nested and dynamic SVG paint, repeated text and textPath")
    frame = render(args, "document-all.html", (480, 320))
    assert frame.getpixel((12, 12)) == (0, 204, 136), "Hidden custom element"
    status = frame.getpixel((100, 8))
    assert status == (0, 120, 80), ("DOM collection check failed or script interrupted", status)
    print("PASS document.all identity, indexing, calls, exceptions, names, live updates and visibility")


if __name__ == "__main__":
    main()
