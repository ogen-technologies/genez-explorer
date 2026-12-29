#!/usr/bin/env python3
"""Verify media selection, deferred network access and resumption on loopback."""
import argparse
import io
from pathlib import Path
import wave

from render_fixture import check_load, serve
from standard_network_smoke import FixtureHandler


HTML = """<!doctype html><meta charset=utf-8>
<style>html {background:#aa0000} body {margin:0} video {display:none}</style>
<video preload="none" src="/unused"></video>
<audio id="sound" preload="none" src="/old"></audio>
<audio id="manual" preload="none"><source src="/manual" type="audio/wav"></audio>
<audio id="eager" preload="auto" src="/eager"></audio>
<script>
window.result = "waiting";
const sound = document.querySelector("#sound");
const manual = document.querySelector("#manual");
const eager = document.querySelector("#eager");
const media = document.querySelectorAll('[preload="none"]');
let played = false;
function check() {
  if (played && manual.readyState >= 1 && eager.readyState >= 1) {
    document.documentElement.style.backgroundColor = "#20955c";
    window.result = "ready";
  }
}
manual.onloadedmetadata = eager.onloadedmetadata = check;
window.addEventListener("load", () => {
  if (![...media].every(m => m.paused && m.networkState === m.NETWORK_IDLE &&
        m.readyState === m.HAVE_NOTHING && m.currentSrc)) {
    window.result = "preloaded";
    return;
  }
  sound.src = "/latest";
  sound.onsuspend = () => {
    sound.onsuspend = null;
    if (!sound.currentSrc.endsWith("/latest")) return;
    manual.preload = "metadata";
    sound.play().then(() => {played = true; check()}).catch(e => window.result = e.name);
  };
});
</script>"""


class Media(FixtureHandler):
    def do_GET(self):
        self.server.record(self)
        if self.path == "/":
            return self.reply(HTML)
        if self.path in ("/unused", "/old", "/latest", "/manual", "/eager"):
            return self.reply(self.server.wav, "audio/wav")
        self.reply(b"", status=404)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--production", action="store_true", help="Use genez-inspect as parent")
    args = parser.parse_args()
    silence = io.BytesIO()
    with wave.open(silence, "wb") as stream:
        stream.setparams((1, 2, 16000, 0, "NONE", ""))
        stream.writeframes(bytes(16000))
    with serve(handler=Media) as server:
        server.wav = silence.getvalue()
        url = server.origin + "/"
        check_load(args.binary.resolve(), args.production, url, (480, 320), delay=1600)
        for path in ("/unused", "/old"):
            assert not server.requests(path), ("Unexpected media fetch", path)
        for path in ("/latest", "/manual", "/eager"):
            assert server.requests(path), ("Missing media fetch", path)
    print("PASS preload=none, load event, source change, play(), metadata and auto")


if __name__ == "__main__":
    main()
