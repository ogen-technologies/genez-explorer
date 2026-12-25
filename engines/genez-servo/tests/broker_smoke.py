#!/usr/bin/env python3
"""Real Servo JSONL integration with a fake trusted HTTP broker, no HTTP server.

Exercises final response URLs, binary bodies, modules, CSP, navigation, scrolling,
heartbeat responsiveness, resource cancellation, and the pending-request limit.
"""
import base64
import json
import os
from pathlib import Path
import queue
import struct
import subprocess
import sys
import threading
import time
import zlib

binary = sys.argv[1]
output = Path(sys.argv[2]) if len(sys.argv) > 2 else Path('.tooling/validation/servo-broker.png')
settings = dict(profile='Strict', https_only=True, block_third_party=True,
                javascript=True, send_dnt=True, send_gpc=True,
                user_agent='Genez/Broker-Smoke', blocked_domains=[], cookies='RejectAll')
environment = dict(os.environ, GENEZ_SERVO_SETTINGS=json.dumps(settings))
process = subprocess.Popen([binary, '--broker-worker'], stdin=subprocess.PIPE,
                           stdout=subprocess.PIPE, text=True, env=environment)
events = queue.Queue()
seen = []
expected_errors = set()
response_id = 10_000


def read_events():
    for line in process.stdout:
        try:
            events.put(json.loads(line))
        except json.JSONDecodeError:
            events.put(dict(event='invalid_jsonl', line=line))
    events.put(dict(event='eof'))


threading.Thread(target=read_events, daemon=True).start()


def chunk(kind, data):
    return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))


png = (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', 2, 2, 8, 6, 0, 0, 0))
       + chunk(b'IDAT', zlib.compress(b'\x00' + b'\xff\x00\x00\xff' * 2
                                    + b'\x00' + b'\xff\x00\x00\xff' * 2))
       + chunk(b'IEND', b''))
resources = {
    '/assets/theme.css': ('/assets/theme.css', 'text/css',
                   b'body{margin:0}#target{width:173px;height:1700px;background-image:url(tile.png)}'),
    '/app.js': ('/app.js', 'text/javascript',
                b"import {answer} from './math.js'; class Result{static #n=answer;static value(){return this.#n}}; await Promise.resolve(); document.querySelector('#status').textContent='module:'+Result.value(); fetch('/blocked-fetch').catch(()=>{});"),
    '/math.js': ('/math.js', 'text/javascript', b'export const answer=42;'),
    '/pixel.png': ('/pixel.png', 'image/png', png),
    '/assets/tile.png': ('/assets/tile.png', 'image/png', png),
    '/wrong.js': ('/wrong.js', 'text/plain', b"document.querySelector('#status').textContent='MIME-BYPASS'"),
}


def send(command):
    process.stdin.write(json.dumps(command) + '\n')
    process.stdin.flush()


def broker(event):
    global response_id
    assert event['method'] == 'GET', event
    assert event['kind'] in ('Style', 'Script', 'Image', 'Font'), event
    path = event['url'].removeprefix('https://fixture.test')
    if path.startswith('/hold'):
        return
    response_id += 1
    response = dict(id=response_id, command='resource_response', tab=event['tab'],
                    request=event['request'], status=200, url=event['url'], headers=[])
    if path == '/deny.png':
        response['url'] = 'https://tracker.invalid/denied.png'
        response['body_base64'] = base64.b64encode(png).decode()
        expected_errors.add(response_id)
    elif path == '/theme.css':
        response.update(status=302, headers=[['Location', '/assets/theme.css']], body_base64='')
    elif path in resources:
        final, mime, body = resources[path]
        response.update(url='https://fixture.test' + final,
                        headers=[['Content-Type', mime], ['Set-Cookie', 'discard=secret']],
                        body_base64=base64.b64encode(body).decode())
    else:
        response['error'] = 'Resource intentionally absent from smoke broker'
    send(response)


def wait_for(predicate, timeout=45):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            event = events.get(timeout=max(.01, deadline - time.monotonic()))
        except queue.Empty as error:
            raise TimeoutError(repr(seen[-25:])) from error
        seen.append(event)
        if event['event'] in ('eof', 'invalid_jsonl'):
            raise AssertionError(event)
        if event['event'] == 'error' and event.get('id') not in expected_errors:
            raise AssertionError(event)
        if event['event'] == 'resource_request':
            broker(event)
        if predicate(event):
            return event
    raise TimeoutError(repr(seen[-15:]))


def evaluate(identifier, script, tab=1):
    send(dict(id=identifier, command='evaluate', tab=tab, script=script))
    return wait_for(lambda e: e['event'] == 'evaluation' and e['id'] == identifier)['value']


def open_tab(tab, html, headers=(), page_settings=None):
    send(dict(id=tab, command='open', tab=tab, url='https://fixture.test/start', html=html,
              brokered=True, settings=page_settings or settings, headers=list(headers), width=800, height=600))
    if tab == 1:
        wait_for(lambda e: e['event'] == 'frame' and e['tab'] == tab)
        send(dict(id=98, command='screenshot', tab=tab, live=True))
        live = wait_for(lambda e: e['event'] == 'screenshot' and e['id'] == 98, timeout=2)
        assert (live['width'], live['height']) == (800, 600)
    # Servo0.7 can keep Complete pending for a CSP-blocked child frame.
    # Its live frame is still available; browser painting must not wait on it.
    if tab != 1 and not any(e['event'] == 'load' and e.get('tab') == tab and e['status'] == 'Complete' for e in seen):
        wait_for(lambda e: e['event'] == 'load' and e.get('tab') == tab and e['status'] == 'Complete')


try:
    wait_for(lambda e: e['event'] == 'ready')
    send(dict(id=99, command='ping'))
    wait_for(lambda e: e['event'] == 'pong' and e['id'] == 99)
    html = '''<!doctype html><title>Broker réel</title><link rel=stylesheet href=/theme.css>
    <script type=module src=/app.js></script><p id=status>initial</p><img id=image src=/pixel.png>
    <a id=next href=/next>Next</a><a id=fragment href=#section>Fragment</a>
    <div id=target><span id=section>Scroll target</span></div><iframe hidden src=https://embed.invalid/frame></iframe>'''
    open_tab(1, html, [('Content-Type', 'text/html; charset=utf-8')])
    for identifier in range(1000, 1100):
        ready = evaluate(identifier, "document.querySelector('#status')?.textContent === 'module:42'")
        if ready == {'Boolean': True}:
            break
        time.sleep(.02)
    else:
        raise AssertionError('Brokered modules did not execute')
    state = json.loads(evaluate(101, "JSON.stringify({status:document.querySelector('#status').textContent,width:getComputedStyle(document.querySelector('#target')).width,image:document.querySelector('#image').naturalWidth,background:getComputedStyle(document.querySelector('#target')).backgroundImage,ua:navigator.userAgent,origin:self.origin})")['String'])
    assert state['status'] == 'module:42', state
    assert state['width'] == '173px' and state['image'] == 2, state
    assert 'https://fixture.test/assets/tile.png' in state['background'], state
    assert state['ua'] == settings['user_agent'] and state['origin'] == 'https://fixture.test', state
    if not any(e['event'] == 'resource_request' and e['url'].endswith('/assets/tile.png') for e in seen):
        wait_for(lambda e: e['event'] == 'resource_request' and e['url'].endswith('/assets/tile.png'), timeout=5)
    assert not any(e['event'] == 'resource_request' and e['url'].endswith('/blocked-fetch') for e in seen)
    privacy = json.loads(evaluate(102, "JSON.stringify({cookie:(()=>{try{document.cookie='probe=1';return document.cookie}catch(e){return e.name}})(),storage:(()=>{try{localStorage.setItem('probe','1');return 'allowed'}catch(e){return e.name}})()})")['String'])
    assert privacy == dict(cookie='', storage='SecurityError'), privacy
    send(dict(id=103, command='scroll', tab=1, x=100, y=300, dx=0, dy=200))
    wait_for(lambda e: e['event'] == 'accepted' and e['id'] == 103)
    scroll_deadline = time.monotonic() + 5
    for identifier in range(104, 150):
        scroll = evaluate(identifier, 'window.scrollY')
        if next(iter(scroll.values())) > 0:
            break
        assert time.monotonic() < scroll_deadline, scroll
        time.sleep(.02)
    else:
        raise AssertionError('Scroll did not reach the real rendering surface')
    assert not any(e['event'] == 'navigation_requested' for e in seen), 'A child frame must never navigate the parent'
    evaluate(151, "document.querySelector('#fragment').click(); true")
    assert evaluate(152, 'location.hash') == {'String': '#section'}
    send(dict(id=155, command='screenshot', tab=1, live=True))
    capture = wait_for(lambda e: e['event'] == 'screenshot' and e['id'] == 155)
    rendered = base64.b64decode(capture['png_base64'], validate=True)
    assert rendered.startswith(b'\x89PNG') and (capture['width'], capture['height']) == (800, 600)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_bytes(rendered)
    evaluate(153, "document.querySelector('#next').click(); true")
    navigation = next((e for e in seen if e['event'] == 'navigation_requested' and e['tab'] == 1), None)
    if navigation is None:
        navigation = wait_for(lambda e: e['event'] == 'navigation_requested' and e['tab'] == 1)
    assert navigation['url'] == 'https://fixture.test/next', navigation
    assert not any(e['event'] == 'resource_request' and e['url'] == navigation['url'] for e in seen)
    send(dict(id=156, command='close', tab=1))
    wait_for(lambda e: e['event'] == 'closed' and e['tab'] == 1)
    restrictive = [('Content-Security-Policy', "script-src 'none'"),
                   ('Content-Security-Policy', "script-src 'unsafe-inline' https:")]
    open_tab(2, "<p id=status>unchanged</p><script>document.querySelector('#status').textContent='CSP-BYPASS'</script><script src=/app.js type=module></script>", restrictive)
    assert evaluate(201, "document.querySelector('#status').textContent", tab=2) == {'String': 'unchanged'}
    open_tab(3, "<p id=status>unchanged</p><script src=/wrong.js></script>")
    assert evaluate(301, "document.querySelector('#status').textContent", tab=3) == {'String': 'unchanged'}
    open_tab(4, '<img src=/deny.png>')
    assert any(e['event'] == 'error' and e.get('id') in expected_errors and 'denied' in e['message'].lower() for e in seen)
    # 65 unfulfilled requests: 64 retained safely, the excess is cancelled.
    send(dict(id=5, command='open', tab=5, url='https://fixture.test/start', brokered=True,
              settings=settings, html=''.join(f'<img src=/hold{n}.png>' for n in range(65)), width=800, height=600))
    wait_for(lambda e: e['event'] == 'resource' and e.get('tab') == 5 and 'pending resource limit' in e['reason'], timeout=10)
    send(dict(id=501, command='ping'))
    wait_for(lambda e: e['event'] == 'pong' and e['id'] == 501, timeout=2)
    wait_for(lambda e: e['event'] == 'load' and e.get('tab') == 5 and e['status'] == 'Complete', timeout=20)
    held = [e for e in seen if e['event'] == 'resource_request' and e['tab'] == 5]
    expired = [e for e in seen if e['event'] == 'resource' and e.get('tab') == 5 and 'deadline exceeded' in e['reason']]
    assert len(held) == len(expired) == 64, (len(held), len(expired))
    disabled = dict(settings, javascript=False)
    open_tab(6, '<script src=/app.js></script><p>JavaScript disabled</p>', page_settings=disabled)
    assert not any(e['event'] == 'resource_request' and e['tab'] == 6 and e['kind'] == 'Script' for e in seen)
    expected_errors.add(601)
    send(dict(id=601, command='evaluate', tab=6, script='1'))
    wait_for(lambda e: e['event'] == 'error' and e.get('id') == 601)
    open_tab(8, '<title>safe</title><a id=file href="file:///etc/passwd">file</a><a id=data href="data:text/html,forbidden">data</a><a id=about href="about:blank">about</a>')
    for identifier, element in enumerate(('file', 'data', 'about'), start=810):
        evaluate(identifier, f"document.querySelector('#{element}').click(); true", tab=8)
        assert evaluate(identifier + 100, 'location.href', tab=8) == {'String': 'https://fixture.test/start'}
    assert not any(e['event'] == 'navigation_requested' and e['tab'] == 8 for e in seen)
    expected_errors.add(701)
    send(dict(id=701, command='open', tab=7, url='https://fixture.test/', html='', brokered=True,
              settings=dict(settings, user_agent='Different-UA')))
    wait_for(lambda e: e['event'] == 'error' and e.get('id') == 701 and 'User-Agent' in e['message'])
    locked = dict(settings, profile='LockedDown', javascript=False)
    send(dict(id=9, command='open', tab=9, url='https://genez.local/welcome', local=True,
              brokered=True, settings=locked, width=800, height=600,
              html='<title>Local laboratoire</title><p style="color:red">Hors ligne</p><script>document.title="JS-BYPASS"</script><img src="https://genez.local/pixel.png"><link rel=stylesheet href="/forbidden.css">'))
    wait_for(lambda e: e['event'] == 'title' and e.get('tab') == 9 and e.get('title') == 'Local laboratoire')
    send(dict(id=901, command='screenshot', tab=9, live=True))
    local_capture = wait_for(lambda e: e['event'] == 'screenshot' and e['id'] == 901, timeout=2)
    assert (local_capture['width'], local_capture['height']) == (800, 600)
    assert not any(e['event'] == 'resource_request' and e['tab'] == 9 for e in seen)
    assert not any(e['event'] == 'title' and e.get('tab') == 9 and e.get('title') == 'JS-BYPASS' for e in seen)
    expected_errors.add(902)
    send(dict(id=902, command='open', tab=10, url='https://other.test/welcome', html='', local=True, settings=locked))
    wait_for(lambda e: e['event'] == 'error' and e.get('id') == 902 and 'Local documents' in e['message'])
    send(dict(id=999, command='shutdown'))
    process.wait(timeout=10)
    assert process.returncode == 0
    print(f'Servo broker: binary PNG, redirected CSS base URL, ES modules/TLA, custom UA, CSP intersection, MIME/nosniff, privacy, navigation, fragment, scroll, ping, 64-resource bound/15s cancellation JavaScript policy and LockedDown local laboratory: OK ({output})')
finally:
    if process.poll() is None:
        process.kill()
        process.wait()
