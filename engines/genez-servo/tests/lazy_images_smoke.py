#!/usr/bin/env python3
"""Exercise image visibility, source changes and the lazy loading policy over HTTP."""
import argparse
import io
from pathlib import Path

from PIL import Image

from render_fixture import check_load, serve
from standard_network_smoke import FixtureHandler


HTML = """<!doctype html><meta charset=utf-8>
<style>
  html { background: #fa1818 }
  body { margin: 0; height: 9000px }
  img { position: absolute; width: 40px; height: 40px; left: 80px }
</style>
<img id=near loading=LAZY src="/near" style="top:120px">
<img id=far loading=lazy src="/obsolete" style="top:3500px">
<img id=force loading=lazy src="/forced" style="top:7600px">
<img id=remove loading=lazy src="/removed" style="top:8000px">
<img id=last loading=lazy src="/unseen" style="top:8200px">
<script>
window.result = "waiting";
const image = id => document.getElementById(id);
const loaded = img => img.complete && img.naturalWidth === 12;
const near = image("near"), far = image("far"), force = image("force");
const last = image("last");
window.onload = async () => {
  const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
  const until = async predicate => {
    for (let n = 0; n < 60 && !predicate(); n++) await wait(25);
    return predicate();
  };
  if (!await until(() => loaded(near))) return window.result = "near";
  if (near.loading !== "lazy" || far.complete || force.complete || last.complete)
    return window.result = "unexpected load";
  image("remove").remove();
  far.srcset = "/visible 1x, /large 2x";
  force.loading = "eager";
  if (!await until(() => loaded(force))) return window.result = "forced";
  if (far.complete) return window.result = "premature";
  window.scrollTo(0, 3300);
  if (!await until(() => loaded(far))) return window.result = "scroll";
  if (!far.currentSrc.endsWith("/visible") || last.complete) return window.result = "selection";
  document.documentElement.style.backgroundColor = "#20955c";
  window.result = "ready";
};
</script>"""


class Images(FixtureHandler):
    def do_GET(self):
        self.server.record(self)
        if self.path == "/":
            return self.reply(HTML)
        if self.path == "/favicon.ico":
            return self.reply(b"", status=404)
        self.reply(self.server.png, "image/png")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--production", action="store_true", help="Use genez-inspect as parent")
    args = parser.parse_args()
    buf = io.BytesIO()
    Image.new("RGB", (12, 12), "blue").save(buf, "PNG")
    with serve(handler=Images) as server:
        server.png = buf.getvalue()
        url = server.origin + "/"
        check_load(args.binary.resolve(), args.production, url, (640, 360), delay=2100)
        for path in ("/obsolete", "/unseen", "/removed", "/large"):
            assert not server.requests(path), ("Unexpected speculative or lazy image fetch", path)
        for path in ("/near", "/forced", "/visible"):
            assert server.requests(path), ("Missing image", path)
    print("PASS lazy images, scrolling, eager override, detach, srcset and request filtering")


if __name__ == "__main__":
    main()
