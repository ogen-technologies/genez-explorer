#!/usr/bin/env python3
"""Send native pointer events through the development worker on a local document."""

import argparse
from pathlib import Path

from delta_smoke import settle
from pointer_smoke import PointerWorker, evaluate, pointer, until


PAGE = """<!doctype html><meta charset=utf-8><title>Modal input</title>
<style>
body {margin:0;background:#eee}
dialog {position:fixed;inset:128px auto auto 160px;margin:0;padding:0;border:0}
button {display:block;width:160px;height:64px;background:#d64e49}
dialog button {background:#20955c}
#base,iframe {position:fixed;top:128px;left:240px;z-index:10;border:0}
iframe {top:32px;height:64px;width:160px}
#island {position:fixed;left:8px;top:32px;pointer-events:none}
#island button {pointer-events:all}
#cover {position:fixed;left:88px;top:32px;width:80px;height:64px;z-index:20}
</style>
<dialog><button autofocus>Modal</button></dialog>
<button id="base">Background</button>
<div id="island"><button>Action</button></div><div id="cover"></div>
<script>
window.counts = [0,0,0];
window.actionClicks = 0;
document.querySelector('#island button').onclick = () => actionClicks++;
window.panel = document.querySelector('dialog');
panel.firstChild.onclick = () => counts[0]++;
document.querySelector('#base').onclick = () => counts[1]++;
window.addEventListener('message', e => {
    if (e.source === frames[0] && e.data === 'clicked') counts[2]++;
});
</script>
<iframe srcdoc="<body style='margin:0' onclick=&quot;parent.postMessage('clicked','*')&quot;>
<button style='width:160px;height:64px'>Frame</button>"></iframe>"""


def click(worker, x, y):
    for action in ("down", "up"):
        pointer(worker, action, x=x, y=y)


def check_frame(worker, modal):
    # DOM layout can already be current while WebRender still targets an
    # earlier pipeline. Send input only once the intended frame is visible.
    pixels = settle(worker)
    offset = 4 * (480 * 140 + 280)
    assert pixels[offset:offset+3] == (b'\x20\x95\x5c' if modal else b'\xd6\x4e\x49')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    worker = PointerWorker(args.binary.resolve(), "raw", "software")
    try:
        worker.send("open", tab=1, url="https://modal.test/", html=PAGE, width=480, height=320)
        worker.wait(lambda e: e["event"] == "load" and e["status"] == "Complete")
        # Both background targets must be real and active before opening.
        check_frame(worker, False)
        # An explicit pointer-events:all restores a descendant of a
        # transparent container. A separate foreground box still wins.
        click(worker, 40, 60)
        until(worker, "actionClicks === 1")
        click(worker, 120, 60)
        click(worker, 280, 160)
        click(worker, 280, 60)
        until(worker, "JSON.stringify(counts)", [0, 1, 1])
        evaluate(worker, "panel.showModal(); true")
        until(worker, "document.elementFromPoint(280,160) === panel.firstChild")
        check_frame(worker, True)
        click(worker, 200, 160)
        click(worker, 280, 160)
        click(worker, 360, 160)
        click(worker, 280, 60)
        click(worker, 40, 60)
        until(worker, "JSON.stringify(counts)", [2, 1, 1])
        evaluate(worker, "panel.close(); true")
        until(worker, "document.elementFromPoint(280,160).id === 'base'")
        check_frame(worker, False)
        click(worker, 280, 160)
        click(worker, 280, 60)
        until(worker, "JSON.stringify(counts)", [2, 2, 2])
        assert evaluate(worker, "actionClicks === 1")
        print("OK · modal input and background iframe")
    finally:
        worker.close()


if __name__ == "__main__":
    main()
