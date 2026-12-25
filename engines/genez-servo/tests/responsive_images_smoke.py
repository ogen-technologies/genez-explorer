#!/usr/bin/env python3
"""Check responsive images on loopback with genez-servo or genez-inspect --production."""
import argparse
import io
from pathlib import Path

from PIL import Image

from delta_smoke import settle
from render_fixture import inspect_png, serve
from render_bench import Worker
from standard_network_smoke import FixtureHandler


SIZE = (400, 160)
GREEN, BLUE = (30, 198, 120), (50, 113, 222)
SVG = """<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32">
<rect width="32" height="32" fill="#3271de"/></svg>"""
HTML = """<!doctype html><meta charset=utf-8>
<link imagesrcset="blue.svg 2x, green.webp 1x">
<style>
body { display:flex; margin:0 }
img,div { display:block; width:40px; height:40px; background:red }
#svg { background-image:image-set(url(bad) type("image/x-unknown"),
         url(blue.svg) type("IMAGE/SVG+XML; charset=utf-8"), url(green.webp) 2x) }
#webp { background-image:image-set(url(green.webp) type("Image/WebP"), url(blue.svg) 2x) }
</style>
<img srcset="blue.svg 2x, green.webp 1x, blue.svg 1x">
<img srcset="blue.svg 2x, green.webp 1.5x, blue.svg .75x">
<img srcset="blue.svg .25x, green.webp .75x">
<img sizes="32px" srcset="blue.svg 64w, green.webp 32w">
<picture><source type="image/x-unknown" srcset="bad">
<source id=valid type=" Image/WebP ; x=1" srcset="green.webp 1x, blue.svg 2x">
<img src="blue.svg"></picture>
<div id=svg></div><div id=webp></div><div id=idl></div><div id=selected></div>
<script>
addEventListener('load', () => {
  const fields = [['img','srcset'], ['#valid','srcset'], ['link','imageSrcset']];
  if (fields.every(([selector, key]) => {
    const el = document.querySelector(selector);
    const copy = document.createElement(el.localName);
    if (copy[key] !== '') return false;
    copy[key] = el[key];
    return copy.getAttribute(key) === el.getAttribute(key);
  })) document.getElementById('idl').style.background = 'lime';
  if (Array.from(document.images).every(i => i.complete && i.naturalWidth > 0 &&
      i.currentSrc === location.origin + '/green.webp'))
    document.getElementById('selected').style.background = 'lime';
});
</script>"""


class Images(FixtureHandler):
    def do_GET(self):
        self.server.record(self)
        if self.path == "/":
            return self.reply(HTML)
        if self.path == "/blue.svg":
            return self.reply(SVG, "image/svg+xml")
        if self.path == "/green.webp":
            return self.reply(self.server.webp, "image/webp")
        self.reply(b"", status=404)


def snapshot(binary, url, production):
    if production:
        data = inspect_png(binary, url, SIZE, delay=1200)
        with Image.open(io.BytesIO(data)) as frame:
            return frame.convert("RGB")
    worker = Worker(binary, "raw", "software")
    try:
        worker.send("open", tab=1, url=url, native_navigation=True, width=SIZE[0], height=SIZE[1])
        worker.wait(lambda e: e["event"] == "load" and e["status"] == "Complete")
        return Image.frombytes("RGBA", SIZE, settle(worker)).convert("RGB")
    finally:
        worker.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--production", action="store_true", help="Use the production genez-inspect")
    args = parser.parse_args()
    webp = io.BytesIO()
    Image.new("RGB", (32, 32), GREEN).save(webp, "WEBP", lossless=True)
    with serve(handler=Images) as server:
        server.webp = webp.getvalue()
        image = snapshot(args.binary.resolve(), server.origin + "/", args.production)
        assert not server.requests("/bad"), "Requested an unsupported image type"
    expected = [GREEN] * 5 + [BLUE, GREEN] + [(0, 255, 0)] * 2
    actual = [image.getpixel((40 * i + 20, 20)) for i in range(len(expected))]
    assert actual == expected, (actual, expected)
    print("PASS responsive images, IDL, currentSrc, densities, sizes, picture and CSS image-set")


if __name__ == "__main__":
    raise SystemExit(main())
