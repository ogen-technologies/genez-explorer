#!/usr/bin/env python3
"""Compare reconstructed delta frames to native full RGBA, pixel for pixel.

The page has no animation or network. Mutations settle through native paint
before comparison. This checks the actual binary pipe, not a mocked codec.
"""
import argparse
import hashlib
import json
from pathlib import Path
import time

from render_bench import Worker


HTML = '''<!doctype html><meta charset=utf-8><style>
html,body{margin:0;background:#102030;overflow:hidden}
#a,#b{position:fixed;width:12px;height:12px;background:#19cda9}
#a{left:2px;top:2px}#b{right:2px;bottom:2px}
</style><div id=a></div><div id=b></div>'''


def evaluate(worker, script):
    identifier, _ = worker.send('evaluate', tab=1, script=script)
    return worker.wait(lambda e: e['event'] == 'evaluation' and e['id'] == identifier)[0]


def raw(worker):
    identifier, _ = worker.send('snapshot_raw', tab=1)
    event = worker.wait(lambda e: e['event'] == 'frame_raw' and e['id'] == identifier)[0]
    return bytes(event['_rgba_bytes'])


def settle(worker):
    deadline = time.monotonic() + 5
    previous = None
    while time.monotonic() < deadline:
        time.sleep(.035)
        current = raw(worker)
        if current == previous and current[:4] != b'\xff\xff\xff\xff':
            return current
        previous = current
    raise AssertionError('Static native document did not settle')


def verify(worker, name, expected, force_stale=False, require_full=False):
    if force_stale:
        identifier, started = worker.send('snapshot_delta', tab=1, base_id=2**64 - 1)
        event, received, _, wire = worker.wait(
            lambda e: e['event'] == 'frame_delta' and e['id'] == identifier)
        latency = (received - started) * 1000
    else:
        event, _, latency, _, wire = worker.capture_frame()
    actual = bytes(event['_rgba_bytes'])
    assert actual == expected, f'{name}: reconstructed pixels differ from native RAW'
    if require_full:
        assert event['base_id'] is None, f'{name}: expected a full recovery frame'
    return dict(case=name, exact=True, width=event['width'], height=event['height'],
                full=event['base_id'] is None, rectangles=len(event['rects']),
                payload_bytes=event['byte_len'], wire_bytes=wire,
                raw_bytes=len(actual), capture_ms=round(latency, 3),
                rgba_sha256=hashlib.sha256(actual).hexdigest())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    arguments = parser.parse_args()
    worker = Worker(arguments.binary.resolve(), 'delta', 'software')
    cases = []
    try:
        worker.send('open', tab=1, url='https://delta.test/', html=HTML,
                    width=960, height=768,
                    resources=[dict(url='/next', content_type='text/html',
                                    body=HTML.replace('#102030', '#203040'))])
        worker.wait(lambda e: e['event'] == 'load' and e['status'] == 'Complete')
        cases.append(verify(worker, 'initial', settle(worker), require_full=True))
        cases.append(verify(worker, 'unchanged', raw(worker)))
        assert cases[-1]['payload_bytes'] == 0, 'Unchanged image sent pixel bytes'
        for index, script in enumerate((
            "a.style.background='#fa2070'; b.style.background='#7351de'",
            "a.style.opacity='.35'; b.style.transform='translate(-23px,-41px)'",
            "document.body.style.background='linear-gradient(35deg,#456789,#abcdef)';"
            "document.body.style.height='100vh'",
            "document.body.style.background='#102030'; a.remove(); b.remove()",
        )):
            evaluate(worker, script)
            cases.append(verify(worker, f'mutation-{index}', settle(worker)))
        assert cases[2]['payload_bytes'] < cases[2]['raw_bytes'] // 2
        cases.append(verify(worker, 'stale-base', raw(worker), force_stale=True,
                            require_full=True))
        worker.send('resize', tab=1, width=1024, height=800)
        cases.append(verify(worker, 'resize', settle(worker), require_full=True))
        for visible in (False, True):
            identifier, _ = worker.send('visibility', tab=1, visible=visible)
            worker.wait(lambda e: e['event'] == 'accepted' and e['id'] == identifier)
        cases.append(verify(worker, 'visibility', settle(worker), require_full=True))
        worker.send('navigate', tab=1, url='https://delta.test/next')
        worker.wait(lambda e: e['event'] == 'load' and e['status'] == 'Complete')
        cases.append(verify(worker, 'navigation', settle(worker), require_full=True))
        report = dict(benchmark='genez-exact-delta-native-v1',
                      binary_sha256=hashlib.sha256(arguments.binary.read_bytes()).hexdigest(),
                      renderer=worker.renderer, scope=__doc__, cases=cases,
                      passed=all(case['exact'] for case in cases))
        arguments.output.parent.mkdir(parents=True, exist_ok=True)
        arguments.output.write_text(json.dumps(report, indent=2) + '\n')
        print(json.dumps(report))
    finally:
        worker.close()


if __name__ == '__main__':
    main()
