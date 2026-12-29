#!/usr/bin/env python3
"""Measure discrete input to real DOM handlers, separately from GPU display."""
import argparse
import json
from pathlib import Path
import time

from pointer_smoke import evaluate, until
from render_bench import Worker, distribution


HTML = """<!doctype html><meta charset=utf-8><title>Input</title>
<style>body{margin:0}button{width:128px;height:80px}</style>
<button id=target>Test</button><script>
const log = [];
let clicks = 0, keys = 0;
for (const type of ['mousedown', 'mouseup', 'click', 'keydown', 'keyup']) {
  target.addEventListener(type, e => {
    log.push(e.type);
    if (type === 'click') console.log('genez-click-' + (++clicks));
    if (type === 'keyup') console.log('genez-key-' + (++keys));
  });
}
</script>"""


def measure(binary, count):
    worker = Worker(binary, 'raw', 'software')
    try:
        worker.send('open', tab=1, url='https://input.test/', html=HTML,
                    width=400, height=300)
        worker.wait(lambda e: e['event'] == 'frame', timeout=5)
        until(worker, "document.readyState==='complete' && typeof log==='object'")
        worker.capture_frame()
        samples = []
        for n in range(1, count + 5):
            # Vary the phase of the first command relative to the render clock.
            time.sleep(.001 * (n * 7 % 17))
            _, sent = worker.send('pointer', tab=1, x=42, y=40, action='down',
                                  button='primary', modifiers={})
            worker.send('pointer', tab=1, x=42, y=40, action='up',
                        button='primary', modifiers={})
            clicked = worker.wait(lambda e: e['event'] == 'console' and
                                  e['message'] == f'genez-click-{n}', timeout=3)[1]
            _, pressed = worker.send('key', tab=1, key='x', down=True,
                                     repeat=False, modifiers={})
            worker.send('key', tab=1, key='x', down=False, repeat=False, modifiers={})
            released = worker.wait(lambda e: e['event'] == 'console' and
                                   e['message'] == f'genez-key-{n}', timeout=3)[1]
            worker.capture_frame()
            if n > 4:
                samples.append({'click_ms': (clicked - sent) * 1000,
                                'key_ms': (released - pressed) * 1000})
        request, _ = worker.send('evaluate', tab=1, script='JSON.stringify(log)')
        value = worker.wait(lambda e: e['event'] == 'evaluation' and e['id'] == request)[0]['value']
        assert json.loads(value['String']) == [
            'mousedown', 'mouseup', 'click', 'keydown', 'keyup'
        ] * (count + 4)
        # Outside the timed samples, check that a microtask queued by a click
        # reaches an actual frame. A console acknowledgement alone is insufficient.
        evaluate(worker, """JSON.stringify((()=>{
            target.addEventListener('click', () => queueMicrotask(() => {
                document.body.style.backgroundColor = 'rgb(25,75,125)';
            }), {once:true});
            return true;
        })())""")
        for action in ('down', 'up'):
            worker.send('pointer', tab=1, x=42, y=40, action=action,
                        button='primary', modifiers={})
        pixel = 4 * (180 * 400 + 200)
        deadline = time.monotonic() + 3
        while True:
            frame = worker.capture_frame()[0]['_rgba_bytes']
            if frame[pixel:pixel + 4] == bytes([25, 75, 125, 255]):
                break
            assert time.monotonic() < deadline, 'Missing click feedback in the rendered page'
            time.sleep(.005)
        return {'renderer': worker.renderer, 'samples': samples,
                'metrics': {k: distribution([row[k] for row in samples]) for k in samples[0]}}
    finally:
        worker.close()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--samples', type=int, default=64)
    args = parser.parse_args()
    if not 1 <= args.samples <= 400:
        parser.error('Choose 1 to 400 samples')
    print(json.dumps(measure(args.binary.resolve(), args.samples)))
