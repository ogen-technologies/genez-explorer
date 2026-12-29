#!/usr/bin/env python3
"""Probe interactive controls and bounded script pauses with a confined Genez on loopback."""

import argparse
import io
import json
from pathlib import Path
import subprocess
import sys
import time

from PIL import Image

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "engines/genez-servo/tests"))
from render_fixture import inspect_png, serve
from standard_network_smoke import FixtureHandler


SIZE = (480, 320)
GREEN = (32, 149, 92)
BEHIND = (214, 78, 73)
CHECKS = ("script", "modal focus", "modal hit", "focus restored", "fixed hit",
          "resize", "scroll + intersection", "history")

# Each check paints a separate 32px cell. The dialog closes before capture.
UI = """<!doctype html><meta charset=utf-8><title>Local UI</title>
<style>
body {margin:0}
#checks {display:flex}
#checks i {width:32px;height:24px;background:#d64e49}
#feed {height:64px;width:120px;overflow:auto}
#tail {height:16px;margin-top:220px}
#card,#choice {position:fixed;left:160px;top:128px;width:160px;height:64px;
               border:0;background:#d64e49;z-index:3}
#choice {background:#20955c;z-index:4}
dialog {padding:0;border:0;margin:auto}
dialog button {display:block;width:160px;height:64px}
</style>
<div id="checks"></div>
<div id="feed"><div id="tail">end</div></div>
<dialog><button autofocus>Close</button></dialog>
<button id="choice">Choice</button><div id="card"></div>
<script>
const bar = document.querySelector('#checks');
for (let i=0; i<CELLS; i++) bar.append(document.createElement('i'));
function pass(i) { bar.children[i].style.background = '#20955c'; }
pass(0);
const choice = document.querySelector('#choice');
const dialog = document.querySelector('dialog');
const inner = dialog.querySelector('button');
const hit = () => document.elementFromPoint(240,160);
const feed = document.querySelector('#feed');
const tail = document.querySelector('#tail');
try {
    const resize = new ResizeObserver(() => {
        if (feed.clientWidth === 132) { pass(5); resize.disconnect(); }
    });
    resize.observe(feed);
    requestAnimationFrame(() => { feed.style.width = '132px'; });
} catch {}
try {
    let moved = false;
    const observer = new IntersectionObserver(([entry]) => {
        if (!moved && !entry.isIntersecting) {
            moved = true;
            feed.scrollTop = feed.scrollHeight;
        } else if (moved && feed.scrollTop > 0 && entry.intersectionRatio > 0) {
            pass(6);
            observer.disconnect();
        }
    }, {root:feed});
    observer.observe(tail);
} catch {}
try {
    history.pushState({item:1}, '', '#item');
    if (location.hash === '#item' && history.state.item === 1) pass(7);
} catch {}
choice.focus();
try { dialog.showModal(); } catch {}
requestAnimationFrame(() => requestAnimationFrame(() => {
    if (dialog.open) {
        if (document.activeElement === inner) pass(1);
        if (hit() === inner) pass(2);
        dialog.close();
        if (document.activeElement === choice) pass(3);
    }
    requestAnimationFrame(() => { if (hit() === choice) pass(4); });
}));
</script>""".replace("CELLS", str(len(CHECKS)))

# Keep the modal open. A fixed sibling covers just its right half if the
# dialog is missing from the top layer. Compare both halves of one button.
MODAL = """<!doctype html><meta charset=utf-8><title>Local dialog</title>
<style>
body {margin:0}
dialog {position:fixed;inset:128px auto auto 160px;margin:0;padding:0;border:0}
dialog::backdrop {background:transparent}
button {display:block;width:160px;height:64px;border:0;background:#20955c}
#behind {position:fixed;left:240px;top:128px;z-index:4;background:#d64e49}
i {display:inline-block;width:32px;height:24px;background:#888}
</style>
<dialog><button autofocus aria-label="Front"></button></dialog>
<button id="behind" aria-label="Behind"></button>
<i></i><i></i><i></i><i></i>
<script>
const dialog = document.querySelector('dialog');
const front = dialog.querySelector('button');
const behind = document.querySelector('#behind');
function target(i, node) {
    if (node === front || node === behind)
        document.querySelectorAll('i')[i].style.background = node === front ? '#20955c' : '#d64e49';
}
dialog.showModal();
requestAnimationFrame(() => requestAnimationFrame(() => {
    const r = front.getBoundingClientRect();
    if (r.left <= 200 && r.right > 280 && r.top <= 160 && r.bottom > 160) target(0, front);
    target(1, document.elementFromPoint(200, 160));
    target(2, document.elementFromPoint(280, 160));
    behind.focus();
    target(3, document.activeElement);
}));
</script>"""

LAYER_CHECKS = ("opening order", "focus trap", "restore lower modal",
                "remove open", "detach", "non-modal")
LAYERS = """<!doctype html><meta charset=utf-8><title>Local layers</title>
<style>
body {margin:0}
dialog {position:fixed;inset:128px auto auto 160px;margin:0;padding:0;border:0;z-index:-1}
button {display:block;width:160px;height:64px}
#base {position:fixed;left:160px;top:128px;z-index:2147483647}
i {display:inline-block;width:32px;height:24px;background:#d64e49}
</style>
<dialog><button autofocus>Top</button></dialog>
<dialog><button autofocus>Lower</button></dialog>
<button id="base">Base</button>
<script>
const [topmost, lower] = document.querySelectorAll('dialog');
const base = document.querySelector('#base');
const atCenter = () => document.elementFromPoint(240,160);
const check = ok => {
    const cell = document.createElement('i');
    if (ok) cell.style.background = '#20955c';
    document.body.append(cell);
};
requestAnimationFrame(() => {
    base.focus();
    lower.showModal();
    topmost.showModal();
    check(atCenter() === topmost.firstChild);
    base.focus();
    check(document.activeElement === topmost.firstChild);
    topmost.close();
    check(atCenter() === lower.firstChild && document.activeElement === lower.firstChild);
    lower.removeAttribute('open');
    base.focus();
    check(atCenter() === base && document.activeElement === base);
    topmost.showModal();
    topmost.remove();
    base.focus();
    check(atCenter() === base && document.activeElement === base);
    lower.show();
    check(atCenter() === base);
});
</script>"""

# Independent stylesheets exercise native connections and the filtered broker.
STYLES = 64
BURST = ('<!doctype html><meta charset=utf-8><title>Local styles</title>' +
         ''.join(f'<link rel="stylesheet" href="/style/{i}">' for i in range(STYLES)) +
         """<body style="background:#d64e49"><script>
addEventListener('load', () => {
    const style = getComputedStyle(document.body);
    for (let i=0; i<COUNT; i++)
        if (style.getPropertyValue('--sheet'+i).trim() !== '1') return;
    document.body.style.background = '#20955c';
});
</script>""".replace("COUNT", str(STYLES)))

# Exercise the same feature detection as sites that use a fallback when a
# secure context has no service worker implementation. Never register one.
FEATURES = """<!doctype html><meta charset=utf-8><title>Capability check</title>
<body style="background:#d64e49"><script>
if (isSecureContext) {
    if ('serviceWorker' in navigator) {
        const ready = navigator.serviceWorker.ready;
        ready.then(() => {});
        if (ready === navigator.serviceWorker.ready && ready instanceof Promise)
            document.body.style.background = '#20955c';
    } else {
        document.body.style.background = '#20955c';
    }
}
</script>"""

CONTROLS = """<!doctype html><meta charset=utf-8><title>Local buttons</title>
<style>
body {margin:0}
[role=dialog] {position:fixed;inset:30px;pointer-events:none}
button {display:block;width:120px;height:60px;pointer-events:all}
#cover {position:fixed;top:90px;left:30px;width:120px;height:60px;background:#d64e49;z-index:5}
</style>
<div role=dialog><button>A</button><button>B</button></div><div id=cover></div>"""

# The HTTP server sleeps. Neither the page nor the test spins a CPU core.
WAIT = """<!doctype html><meta charset=utf-8><title>Local pause</title>
<body style="background:#d64e49"><script>
setTimeout(() => {
    const xhr = new XMLHttpRequest();
    xhr.open('GET', '/delay', ASYNC);
    xhr.onload = () => {
        if (xhr.status === 200 && xhr.responseText === 'done')
            document.body.style.background = '#20955c';
    };
    xhr.send();
}, 450);
</script>"""

# (server delay in seconds, extra time for the CLI to settle in ms)
CASES = {
    "ui": (0, 1800), "modal": (0, 1800), "layers": (0, 1800),
    "burst": (0, 2200), "features": (0, 1000), "short": (1, 2800),
    "async": (8, 9800), "sync": (8, 9800),
}


class Handler(FixtureHandler):
    protocol_version = "HTTP/1.0"

    def do_POST(self):
        self.reply("", status=405)

    def do_OPTIONS(self):
        self.reply("", status=405)

    def do_GET(self):
        if self.headers.get("Host") != f"127.0.0.1:{self.server.server_port}":
            return self.reply("", status=403)
        if self.path == "/":
            return self.reply(self.server.page)
        if self.path.startswith("/style/") and self.server.page == BURST:
            index = self.path[7:]
            if index.isdecimal() and len(index) <= 2 and int(index) < STYLES:
                time.sleep(.035)
                return self.reply(f"body{{--sheet{index}:1}}", "text/css")
        if self.path == "/delay" and self.server.delay:
            time.sleep(self.server.delay)
            return self.reply("done", "text/plain")
        self.reply("", status=404)


def check_controls(args):
    """Check the probe against one modal and one partially obscured CSS panel."""
    binary = args.binary.resolve()
    diagnostics = subprocess.run([binary, "--diagnostics"], check=True, capture_output=True, timeout=20)
    report = json.loads(diagnostics.stdout)
    assert report["production"] and report["protection"] == "Active" and report["navigation"]
    with serve(handler=Handler) as server:
        server.delay = 0
        for page, count in [(MODAL, 1), (CONTROLS, 2)]:
            server.page = page
            result = subprocess.run(
                [binary, "--servo", "--protection", args.protection, "--size", "480x320",
                 "--wait-ms", "1400", "--web-health", server.origin],
                capture_output=True, check=True, timeout=25)
            targets = json.loads(result.stdout).get("dialog_buttons")
            if targets != {"sampled": count, "in_view": count, "center_hit": 1}:
                return ["unexpected button targets"]
    return []


def run(args, case):
    if case == "controls":
        return check_controls(args)
    delay, settle = CASES[case]
    with serve(handler=Handler) as server:
        if case == "burst":
            server.socket.listen(STYLES)
        fixtures = {"ui": UI, "modal": MODAL, "layers": LAYERS, "burst": BURST,
                    "features": FEATURES}
        server.page = fixtures.get(case, WAIT.replace("ASYNC", str(case == "async").lower()))
        server.delay = delay
        # Older inspectors only have the default Standard mode.
        protection = None if args.protection == "standard" else args.protection
        png = inspect_png(args.binary.resolve(), server.origin, SIZE, settle, protection=protection)
    with Image.open(io.BytesIO(png)) as image:
        frame = image.convert("RGB")
    if case == "modal":
        checks = ("geometry", "left hit", "right hit", "focus")
        pixels = (("left paint", 200, 160), ("right paint", 280, 160))
    elif case == "ui":
        checks = CHECKS
        pixels = (("fixed paint", 180, 148),)
    elif case == "layers":
        checks = LAYER_CHECKS
        pixels = ()
    else:
        return [] if frame.getpixel((8, 8)) == GREEN else ["response not painted"]
    cells = [(label, 16 + i * 32, 12) for i, label in enumerate(checks)]
    missing = []
    for label, x, y in [*cells, *pixels]:
        color = frame.getpixel((x, y))
        if color != GREEN:
            background = case == "modal" and color == BEHIND
            missing.append(label + (" (background button)" if background else ""))
    return missing


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/genez-inspect")
    parser.add_argument("--case", choices=(*CASES, "controls"),
                        help="Default: all rendering cases. Use controls to test --web-health separately.")
    parser.add_argument("--protection", choices=("standard", "balanced"), default="standard")
    args = parser.parse_args()
    failed = False
    for case in [args.case] if args.case else CASES:
        print(f"Running {case}", flush=True)
        try:
            missing = run(args, case)
        except subprocess.CalledProcessError as error:
            if "--render-png" not in error.cmd:
                print("diagnostics failed")
                return 2
            missing = ["capture failed"]
        except (OSError, subprocess.SubprocessError, AssertionError, ValueError) as error:
            print(f"diagnostic unavailable ({type(error).__name__})")
            return 2
        print("FAILED · " + ", ".join(missing) if missing else "OK", flush=True)
        failed |= bool(missing)
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
