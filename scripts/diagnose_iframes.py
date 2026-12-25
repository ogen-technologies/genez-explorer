#!/usr/bin/env python3
"""Reproduce embedded widget rendering with two loopback servers and no external SDK."""
import argparse
import io
from pathlib import Path
import subprocess
import sys

from PIL import Image

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "engines/genez-servo/tests"))
from render_fixture import inspect_png, serve


CASES = (
    ("Same origin", "same", "fixed"),
    ("Same origin, revealed", "same", "hidden"),
    ("Other port, revealed", "port", "hidden"),
    ("Other host", "host", "fixed"),
    ("Other host, revealed", "host", "hidden"),
    ("Other host, widened", "host", "narrow"),
)
LABELS = ("layout", "visual viewport", "intersection", "rootBounds", "offscreen")
GREEN = (22, 139, 88)
RED = (177, 42, 43)

# The child paints its own results. The parent never reads a foreign document.
# Read visualViewport before the reveal to exercise previously cached metrics.
CHILD = """<!doctype html><meta charset="utf-8">
<style>
body {margin:0; padding-top:2px; color:white; font:12px sans-serif; overflow:hidden}
div {display:flex; width:300px; height:30px}
span {width:60px; line-height:30px; text-align:center; background:#666}
main {margin:4px; height:36px; line-height:36px; text-align:center; background:#168b58}
aside {position:absolute; top:900px; width:32px; height:32px}
</style>
<div><span>Layout</span><span>Visual</span><span>In view</span><span>Privacy</span><span>Clipped</span></div>
<main hidden>Widget</main><aside></aside>
<script>
const viewport = window.visualViewport;
const cells = document.querySelectorAll('span');
const widget = document.querySelector('main');
let visible;
function mark(index, pass) {
    cells[index].style.background = pass ? '#168b58' : '#b12a2b';
}
function update() {
    mark(0, innerWidth === 304);
    mark(1, viewport?.width === 304);
    widget.hidden = !(visible && viewport?.width === 304);
}
new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting && entry.intersectionRatio > 0;
    mark(2, visible);
    mark(3, (entry.rootBounds === null) === (location.hash === '#foreign'));
    update();
}, {threshold:[0, 0.01]}).observe(document.querySelector('div'));
new IntersectionObserver(([entry]) => {
    mark(4, !entry.isIntersecting && entry.intersectionRatio === 0);
}).observe(document.querySelector('aside'));
window.addEventListener('resize', update);
viewport?.addEventListener('resize', update);
update();
// Also sample after layout if the engine missed both resize events.
setTimeout(update, 800);
</script>"""


def page(origins):
    rows = []
    for label, site, mode in CASES:
        fragment = "local" if site == "same" else "foreign"
        rows.append(f'<section><b>{label}</b><iframe class="{mode}" '
                    f'src="{origins[site]}/widget#{fragment}"></iframe></section>')
    return """<!doctype html><meta charset="utf-8"><title>Genez • Frame diagnostics</title>
<style>
body {margin:0; background:#edf2f6; color:#152332; font:15px sans-serif}
section {display:flex; height:88px}
b {box-sizing:border-box; width:240px; padding:14px}
iframe {border:0; width:304px; height:78px; background:white}
.hidden {display:none} .narrow {width:30px}
</style>""" + "".join(rows) + """
<script>
window.addEventListener('load', () => setTimeout(() => {
    for (const frame of document.querySelectorAll('iframe')) frame.className = '';
}, 120));
</script>"""


def check(png):
    with Image.open(io.BytesIO(png)) as image:
        frame = image.convert("RGB")
    passed = True
    for row, (label, _, _) in enumerate(CASES):
        x, y = 240, row * 88
        failures = []
        for column, name in enumerate(LABELS):
            pixel = frame.getpixel((x + column * 60 + 4, y + 5))
            if pixel != GREEN:
                failures.append(name if pixel == RED else f"{name} unavailable")
        if frame.getpixel((x + 12, y + 45)) != GREEN:
            failures.append("widget absent")
        print(f"{label:<24} {', '.join(failures) or 'OK'}")
        passed &= not failures
    return 0 if passed else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/genez-inspect")
    parser.add_argument("--serve", action="store_true", help="Display the local URL for manual comparison")
    args = parser.parse_args()
    with serve() as primary, serve() as peer:
        origins = dict(same=primary.origin, port=peer.origin, host=primary.cross_origin)
        primary.pages.update({"/": page(origins), "/widget": CHILD})
        peer.pages["/widget"] = CHILD
        if args.serve:
            print(primary.origin, flush=True)
            try:
                input("Press Enter to stop the local servers. ")
            except (EOFError, KeyboardInterrupt):
                pass
            return 0
        try:
            png = inspect_png(args.binary.resolve(), primary.origin, (580, 540), 2000)
        except (OSError, subprocess.SubprocessError, AssertionError) as error:
            print(f"Capture failed ({type(error).__name__})", file=sys.stderr)
            return 2
        return check(png)


if __name__ == "__main__":
    sys.exit(main())
