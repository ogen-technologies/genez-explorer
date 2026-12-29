#!/usr/bin/env python3
"""Exercise the actual rendering path without a site, driver, or saved profile."""
import argparse
import hashlib
import json
from pathlib import Path
import time

from delta_smoke import evaluate, settle
from render_bench import Worker


HTML = """<!doctype html><meta charset=utf-8><style>
body{margin:0;background:#191e33;color:white;font:18px sans-serif}
main{display:grid;grid-template-columns:repeat(4,1fr);gap:22px;padding:24px}
article{border-radius:24px;min-height:180px;padding:20px;
background:linear-gradient(150deg,hsl(var(--h),60%,37%),#223348);
box-shadow:0 12px 24px #0008,inset 0 0 16px #abffff44}
b{display:block;height:86px;background:radial-gradient(ellipse,#effc,transparent 65%);
filter:blur(6px)}
input{position:fixed;left:8px;top:8px}
</style><main>""" + ''.join(
    f'<article style="--h:{i * 43 % 360}">Page {i}<b></b></article>'
    for i in range(96)
) + """</main><input id="draft"><script>
window.secret = 42; window.count = 0;
setInterval(() => window.count++, 100);
</script>"""


def measure(worker):
    root = Path('/proc') / str(worker.process.pid)
    data = {}
    for line in (root / 'smaps_rollup').read_text().splitlines():
        key, _, value = line.partition(':')
        if key in ('Rss', 'Pss', 'Private_Dirty'):
            data[key] = int(value.split()[0])
    try:
        for line in (root / 'io').read_text().splitlines():
            if line.startswith('write_bytes:'):
                data['disk_bytes'] = int(line.split()[1])
    except PermissionError:
        pass
    return data


def trim(worker):
    identifier, _ = worker.send('trim_hidden', tab=1)
    result = worker.wait(lambda e: e['event'] == 'trim_result' and e['id'] == identifier)[0]
    assert result['tab'] == 1
    return result['scheduled']


def visible(worker, show):
    identifier, _ = worker.send('visibility', tab=1, visible=show)
    worker.wait(lambda e: e['event'] == 'accepted' and e['id'] == identifier)
    deadline = time.monotonic() + 4
    while time.monotonic() < deadline:
        if evaluate(worker, 'document.hidden')['value']['Boolean'] != show:
            return
        time.sleep(.025)
    raise AssertionError('The page did not change visibility')


def probe(binary, cycles, baseline=False):
    worker = Worker(binary.resolve(), 'delta', 'software')
    try:
        worker.send('open', tab=1, url='https://idle.test/', html=HTML, width=1600, height=960)
        worker.wait(lambda e: e['event'] == 'load' and e['status'] == 'Complete')
        if not baseline:
            assert not trim(worker), 'Visible view accepted cache eviction'
        evaluate(worker, "draft.value='unsaved'; window.scrollTo(0,480)")
        time.sleep(.2)
        pixels = settle(worker)
        assert len(set(pixels[::97])) > 50
        measurements = []
        for _ in range(cycles):
            visible(worker, False)
            time.sleep(.35)
            evaluate(worker, 'window.startCount = window.count')
            before = measure(worker)
            if not baseline:
                assert trim(worker), 'Idle hidden renderer did not accept cache eviction'
            time.sleep(1.3)
            after = measure(worker)
            if not baseline:
                assert not trim(worker), 'One hidden period triggered two evictions'
            assert evaluate(worker, 'window.count > window.startCount')['value']['Boolean']
            visible(worker, True)
            time.sleep(.2)
            assert evaluate(worker, "draft.value==='unsaved' && scrollY===480 && secret===42")['value']['Boolean']
            # Rebuilding a blurred gradient can round an 8-bit channel
            # differently. The same variation occurs in the control worker.
            resumed = settle(worker)
            assert len(resumed) == len(pixels)
            assert all(abs(a - b) <= 1 for a, b in zip(resumed, pixels)), 'Incorrect repaint'
            measurements.append(dict(before=before, after=after, resumed=measure(worker)))
        return dict(cycles=measurements, pixels=hashlib.sha256(pixels).hexdigest())
    finally:
        worker.close()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--baseline', type=Path, help='Run the same page without idle eviction first')
    parser.add_argument('--cycles', type=int, default=1, choices=range(1, 11))
    args = parser.parse_args()
    control = probe(args.baseline, args.cycles, True) if args.baseline else None
    result = probe(args.binary, args.cycles)
    if control:
        assert result['pixels'] == control['pixels']
    print(json.dumps(dict(control=control, candidate=result)))
