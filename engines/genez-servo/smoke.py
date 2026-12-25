#!/usr/bin/env python3
"""A real-engine integration probe. Requires the compiled Servo binary.

Reads fixture files as a trusted broker, sends bytes with HTTPS origins, then
asserts module/DOM/CSSOM behavior and captures a rendered PNG. No local server.
"""
import base64
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import threading
import time

ROOT = Path(__file__).resolve().parent
binary = sys.argv[1] if len(sys.argv) > 1 else str(ROOT / 'target/debug/genez-servo')
output = Path(sys.argv[2]) if len(sys.argv) > 2 else Path('/tmp/genez-servo-standards.png')
# This probe intentionally exercises the optional restricted memory engine.
settings = dict(profile='Strict', https_only=True, block_third_party=True,
                javascript=True, javascript_network='SameOriginRead', storage='RejectAll',
                send_dnt=True, send_gpc=True, user_agent='Genez/Standards-Smoke',
                blocked_domains=[], cookies='RejectAll')
environment = dict(os.environ, GENEZ_SERVO_SETTINGS=json.dumps(settings))
process = subprocess.Popen([binary, '--broker-worker'], stdin=subprocess.PIPE,
                           stdout=subprocess.PIPE, text=True, env=environment)
events = queue.Queue()


def read_events():
    for line in process.stdout:
        try:
            events.put(json.loads(line))
        except json.JSONDecodeError:
            events.put({'event': 'invalid_jsonl', 'line': line})
    events.put({'event': 'eof'})


threading.Thread(target=read_events, daemon=True).start()
seen = []


def send(command):
    process.stdin.write(json.dumps(command) + '\n')
    process.stdin.flush()


def wait_for(predicate, timeout=45):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            event = events.get(timeout=max(0.01, deadline - time.monotonic()))
        except queue.Empty:
            break
        seen.append(event)
        if event.get('event') in ('eof', 'invalid_jsonl'):
            raise AssertionError(event)
        if event.get('event') == 'error':
            raise AssertionError(event)
        if predicate(event):
            return event
    raise TimeoutError('Servo event did not arrive: ' + repr(seen[-10:]))


try:
    ready = wait_for(lambda event: event.get('event') == 'ready')
    assert ready['network'] == 'policy-broker' and not ready['native_network'], ready
    resources = [
        {'url': '/style.css', 'content_type': 'text/css; charset=utf-8', 'body': (ROOT / 'fixtures/style.css').read_text()},
        {'url': '/app.js', 'content_type': 'text/javascript', 'body': (ROOT / 'fixtures/app.js').read_text()},
        {'url': '/module.js', 'content_type': 'text/javascript', 'body': (ROOT / 'fixtures/module.js').read_text()},
    ]
    send({'id': 1, 'command': 'open', 'tab': 1, 'url': 'https://fixture.test/', 'html': (ROOT / 'fixtures/standards.html').read_text(), 'resources': resources, 'width': 800, 'height': 600})
    wait_for(lambda event: event.get('event') == 'load' and event.get('tab') == 1 and event.get('status') == 'Complete')
    script = "JSON.stringify({module:document.documentElement.dataset.module,display:getComputedStyle(document.querySelector('#grid')).display,width:getComputedStyle(document.querySelector('#counter')).width,color:getComputedStyle(document.querySelector('#counter')).color})"
    send({'id': 2, 'command': 'evaluate', 'tab': 1, 'script': script})
    result = wait_for(lambda event: event.get('event') == 'evaluation' and event.get('id') == 2)
    state = json.loads(result['value']['String'])
    assert state == {'module': 'module-ready', 'display': 'grid', 'width': '160px', 'color': 'rgb(12, 34, 56)'}, state
    send({'id': 3, 'command': 'evaluate', 'tab': 1, 'script': "document.querySelector('#counter').click(); document.querySelector('#counter').textContent"})
    result = wait_for(lambda event: event.get('event') == 'evaluation' and event.get('id') == 3)
    assert result['value'] == {'String': '1'}, result
    send({'id': 30, 'command': 'evaluate', 'tab': 1, 'script': "JSON.stringify({origin:self.origin,cookie:(()=>{try{document.cookie='probe=1';return document.cookie}catch(error){return error.name}})(),storage:(()=>{try{localStorage.setItem('probe','1');return 'allowed'}catch(error){return error.name}})()})"})
    privacy = wait_for(lambda event: event.get('event') == 'evaluation' and event.get('id') == 30)
    assert json.loads(privacy['value']['String']) == {'origin': 'https://fixture.test', 'cookie': '', 'storage': 'SecurityError'}, privacy
    # Paint the document before interacting with it: a real embedding presents
    # a frame first, which also installs WebRender's hit-test information.
    send({'id': 3001, 'command': 'screenshot', 'tab': 1})
    wait_for(lambda event: event.get('event') == 'screenshot' and event.get('id') == 3001)
    send({'id': 31, 'command': 'pointer', 'tab': 1, 'x': 40, 'y': 40, 'action': 'down'})
    wait_for(lambda event: event.get('event') == 'accepted' and event.get('id') == 31)
    send({'id': 32, 'command': 'pointer', 'tab': 1, 'x': 40, 'y': 40, 'action': 'up'})
    wait_for(lambda event: event.get('event') == 'accepted' and event.get('id') == 32)
    # `accepted` acknowledges enqueueing input, not its asynchronous DOM dispatch.
    # Observe completion without sending the pointer again or accepting bad counts.
    pointer_deadline = time.monotonic() + 5
    pointer_probe_id = 3300
    while True:
        send({'id': pointer_probe_id, 'command': 'evaluate', 'tab': 1, 'script': "document.querySelector('#counter').textContent"})
        result = wait_for(
            lambda event: event.get('event') == 'evaluation' and event.get('id') == pointer_probe_id,
            timeout=max(0.01, pointer_deadline - time.monotonic()),
        )
        assert result['value'] in ({'String': '1'}, {'String': '2'}), result
        if result['value'] == {'String': '2'}:
            break
        assert time.monotonic() < pointer_deadline, 'Pointer input did not update the counter: ' + repr(result)
        pointer_probe_id += 1
        time.sleep(0.02)
    send({'id': 4, 'command': 'screenshot', 'tab': 1})
    screenshot = wait_for(lambda event: event.get('event') == 'screenshot' and event.get('id') == 4)
    png = base64.b64decode(screenshot['png_base64'], validate=True)
    assert png.startswith(b'\x89PNG\r\n\x1a\n')
    assert (screenshot['width'], screenshot['height']) == (800, 600)
    output.write_bytes(png)
    assert any(event.get('event') == 'resource' and 'tracker.invalid' in event.get('url', '') and not event['allowed'] for event in seen), seen
    send({'id': 40, 'command': 'resize', 'tab': 1, 'width': 900, 'height': 650})
    wait_for(lambda event: event.get('event') == 'accepted' and event.get('id') == 40)
    send({'id': 41, 'command': 'screenshot', 'tab': 1})
    resized = wait_for(lambda event: event.get('event') == 'screenshot' and event.get('id') == 41)
    assert (resized['width'], resized['height']) == (900, 650), resized
    send({'id': 42, 'command': 'open', 'tab': 2, 'url': 'https://second.test/', 'html': '<title>Second</title><script>document.title += " JS"</script>', 'width': 400, 'height': 300})
    wait_for(lambda event: event.get('event') == 'load' and event.get('tab') == 2 and event.get('status') == 'Complete')
    send({'id': 43, 'command': 'evaluate', 'tab': 2, 'script': 'document.title'})
    result = wait_for(lambda event: event.get('event') == 'evaluation' and event.get('id') == 43)
    assert result['value'] == {'String': 'Second JS'}, result
    send({'id': 44, 'command': 'evaluate', 'tab': 1, 'script': "document.querySelector('#counter').textContent"})
    result = wait_for(lambda event: event.get('event') == 'evaluation' and event.get('id') == 44)
    assert result['value'] == {'String': '2'}, result
    send({'id': 45, 'command': 'close', 'tab': 2})
    wait_for(lambda event: event.get('event') == 'closed' and event.get('tab') == 2)
    send({'id': 5, 'command': 'close', 'tab': 1})
    wait_for(lambda event: event.get('event') == 'closed' and event.get('tab') == 1)
    send({'id': 6, 'command': 'shutdown'})
    process.wait(timeout=10)
    assert process.returncode == 0
    print(f'Servo DOM, ES modules/TLA, CSS Grid/CSSOM, click/pointer, native cookie/storage denial, cookie/storage rejection, blocked third party, resize, two tabs and PNG: OK ({output})')
finally:
    if process.poll() is None:
        process.kill()
        process.wait()
