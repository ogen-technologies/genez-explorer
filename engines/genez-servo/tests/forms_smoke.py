#!/usr/bin/env python3
"""Native HTML form submission through the real Servo JSONL worker.

No HTTP request is made: a successful GET must return its fully encoded URL to
the trusted browser. POST, frames, page CSP and domain policy stay fail-closed.
"""
import base64
import json
import os
import queue
import subprocess
import sys
import threading
import time
from urllib.parse import urlencode


settings = dict(profile='Strict', https_only=True, block_third_party=True,
                javascript=True, javascript_network='SameOriginRead', storage='RejectAll',
                send_dnt=True, send_gpc=True, user_agent='Genez/Forms-Smoke',
                blocked_domains=[], cookies='RejectAll')
environment = dict(os.environ, GENEZ_SERVO_SETTINGS=json.dumps(settings))
process = subprocess.Popen([sys.argv[1], '--broker-worker'], stdin=subprocess.PIPE,
                           stdout=subprocess.PIPE, text=True, env=environment)
events = queue.Queue()
seen = []
identifier = 1000
origin = 'https://fixture.test'
expected_errors = set()


def read():
    for line in process.stdout:
        events.put(json.loads(line))
    events.put(dict(event='eof'))


threading.Thread(target=read, daemon=True).start()


def send(value):
    process.stdin.write(json.dumps(value) + '\n')
    process.stdin.flush()


def receive(timeout):
    event = events.get(timeout=timeout)
    seen.append(event)
    assert event['event'] != 'eof', event
    assert event['event'] != 'error' or event.get('id') in expected_errors, event
    # There is no request-body port. Even a form submission must never escape
    # as an ordinary resource fetch, including GET to a forbidden domain.
    assert event['event'] != 'resource_request', event
    return event


def wait(predicate, timeout=10):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            event = receive(max(.01, deadline - time.monotonic()))
        except queue.Empty as error:
            raise TimeoutError(repr(seen[-12:])) from error
        if predicate(event):
            return event
    raise TimeoutError(repr(seen[-12:]))


def evaluate(tab, code):
    global identifier
    identifier += 1
    send(dict(id=identifier, command='evaluate', tab=tab, script=code))
    return wait(lambda e: e['event'] == 'evaluation' and e['id'] == identifier)['value']


def open_tab(tab, html, headers=(), page_settings=None, frame=False):
    send(dict(id=tab, command='open', tab=tab, url=origin + '/start', brokered=True,
              settings=page_settings or settings, headers=list(headers), width=640, height=480,
              html='<!doctype html><meta charset=utf-8><title>Native forms</title>' + html))
    wait(lambda e: e['event'] == ('frame' if frame else 'load') and e.get('tab') == tab
         and (frame or e['status'] == 'Complete'))
    if frame:
        # An early compositor invalidation can precede the body parser and the
        # creation/name registration of a child browsing context. Activating a
        # target=child form at that point would test its provisional inherited
        # about:blank document before the initial refused navigation commits.
        # This fixture reaches parent Complete after that child bootstrap;
        # require it and the actual named WindowProxy, without reading any
        # cross-origin child document or weakening the navigation assertions.
        deadline = time.monotonic() + 5
        ready = '''(() => {
          const child = document.querySelector('iframe[name="child"]');
          const form = document.querySelector('form[target="child"]');
          return document.readyState === 'complete' && form !== null &&
            child !== null && child.contentWindow !== null &&
            window.frames.length === 1 && window.frames.child === child.contentWindow;
        })()'''
        while evaluate(tab, ready) != {'Boolean': True}:
            if time.monotonic() >= deadline:
                state = evaluate(tab, '''JSON.stringify({ready:document.readyState,
                  frames:window.frames.length,
                  iframe:!!document.querySelector('iframe[name="child"]'),
                  named:!!window.frames.child})''')
                raise AssertionError(f'Named child context did not become ready: {state}')
            time.sleep(.01)


def close(tab):
    send(dict(id=5000 + tab, command='close', tab=tab))
    wait(lambda e: e['event'] == 'closed' and e['tab'] == tab)


def submit(tab, expected_url=None, code="document.querySelector('button').click();true"):
    marker = len(seen)
    assert evaluate(tab, code) == {'Boolean': True}
    if expected_url is not None:
        navigation = next((e for e in seen[marker:] if e['event'] == 'navigation_requested'), None)
        if navigation is None:
            navigation = wait(lambda e: e['event'] == 'navigation_requested' and e['tab'] == tab)
        assert navigation == dict(event='navigation_requested', tab=tab, url=expected_url), navigation
    else:
        # Keep draining the actual native event loop after the synchronous DOM
        # activation; a submission may be scheduled as a later navigation task.
        deadline = time.monotonic() + .5
        while time.monotonic() < deadline:
            try:
                receive(max(.01, deadline - time.monotonic()))
            except queue.Empty:
                break
        assert not any(e['event'] == 'navigation_requested' and e.get('tab') == tab
                       for e in seen[marker:]), seen[marker:]
    close(tab)


try:
    wait(lambda e: e['event'] == 'ready')
    search = '''<form method=get action="/search?discard=1" accept-charset=utf-8>
      <input name=q value="café ⚡"><input name=mode value=web>
      <input disabled name=ignored value=no><button name=source value=Genez>Rechercher</button>
    </form>'''
    open_tab(1, search)
    submit(1, origin + '/search?q=caf%C3%A9+%E2%9A%A1&mode=web&source=Genez')

    # A top-level navigation may change host even when third-party resources
    # are blocked. The trusted host receives the new URL and reopens it.
    open_tab(2, '<form action="https://search.test/search"><input name=q value=Rust><button>Go</button></form>')
    submit(2, 'https://search.test/search?q=Rust')

    blocked = dict(settings, blocked_domains=['search.test'])
    open_tab(3, '<form action="https://search.test/search"><input name=q value=Rust><button>Go</button></form>', page_settings=blocked)
    submit(3)
    assert any(e['event'] == 'resource' and e.get('tab') == 3
               and not e['allowed'] and 'blocage' in e['reason'] for e in seen)

    # Both target variants matter: the current document URL must not receive
    # the original memory HTML as an accidental successful POST response.
    for tab, action in ((4, '/post'), (5, '/start')):
        open_tab(tab, f'<form method=post action="{action}"><input name=secret value=private><button>Send</button></form>')
        submit(tab)
        assert any(e['event'] == 'resource' and e.get('tab') == tab
                   and not e['allowed'] and 'GET only' in e['reason'] for e in seen)
        allowed = [e for e in seen if e['event'] == 'resource' and e.get('tab') == tab
                   and e['url'] == origin + action and e['allowed']]
        assert len(allowed) == int(action == '/start'), allowed

    open_tab(6, '<form action=/prevented onsubmit="event.preventDefault()"><button>Go</button></form>')
    submit(6)

    # The submit button's action overrides its owner form's action, and is the
    # URL to which the submitting document's CSP must apply.
    override = '<form action=/allowed><button formaction="https://search.test/override" name=button value=yes>Go</button></form>'
    open_tab(7, override)
    submit(7, 'https://search.test/override?button=yes')
    open_tab(8, override, [('Content-Security-Policy', "form-action 'self'")])
    submit(8)
    open_tab(9, search, [('Content-Security-Policy', "form-action 'none'"),
                         ('Content-Security-Policy', 'form-action https:')])
    submit(9)
    open_tab(10, search, [('Content-Security-Policy', "form-action 'self'")])
    submit(10, origin + '/search?q=caf%C3%A9+%E2%9A%A1&mode=web&source=Genez')
    open_tab(11, search, [('Content-Security-Policy-Report-Only', "form-action 'none'")])
    submit(11, origin + '/search?q=caf%C3%A9+%E2%9A%A1&mode=web&source=Genez')

    # A server's independent sandbox must continue to prohibit forms when its
    # own allow-forms token is absent, despite the browser allowing GET forms.
    open_tab(12, search, [('Content-Security-Policy', 'sandbox allow-scripts allow-same-origin')])
    submit(12)

    open_tab(13, '<iframe hidden name=child src="https://frame.test/"></iframe><form action=/child target=child><button>Go</button></form>', frame=True)
    submit(13)
    assert not any(e['event'] == 'navigation_requested' and e.get('tab') == 13 for e in seen)

    # Servo upgrades this navigation from an HTTPS document before the
    # interception point. Only that final HTTPS URL may reach the host.
    open_tab(14, '<form action="http://fixture.test/insecure"><button>Go</button></form>')
    submit(14, origin + '/insecure?')
    assert not any(e['event'] == 'navigation_requested' and e.get('tab') == 14
                   and e['url'].startswith('http:') for e in seen)

    open_tab(15, '<form action=/wrong><input name=q><button name=source value=keyboard formaction=/keyboard>Go</button></form>')
    assert evaluate(15, "document.querySelector('input').focus();true") == {'Boolean': True}
    # Both byte and scalar limits reject the entire batch before any key event.
    # Non-BMP characters exceed the byte limit with fewer than 4096 scalars.
    for request_id, text in ((7001, 'x' * 4097), (7002, '🌍' * 2049)):
        expected_errors.add(request_id)
        send(dict(id=request_id, command='text', tab=15, text=text))
        rejection = wait(lambda e: e['event'] == 'error' and e['id'] == request_id)
        assert 'Text input exceeds' in rejection['message'], rejection
        assert evaluate(15, "document.querySelector('input').value") == {'String': ''}
    pasted = 'café Rust 2026 ⚡🌍 et navigateur moderne'
    send(dict(id=7003, command='text', tab=15, text=pasted))
    wait(lambda e: e['event'] == 'accepted' and e['id'] == 7003)
    send(dict(id=6001, command='key', tab=15, key='Enter', down=True))
    send(dict(id=6002, command='key', tab=15, key='Enter', down=False))
    navigation = wait(lambda e: e['event'] == 'navigation_requested' and e['tab'] == 15)
    assert navigation['url'] == origin + '/keyboard?' + urlencode([('q', pasted), ('source', 'keyboard')]), navigation
    close(15)

    # A real pointer gesture must submit an HTML GET form even with JavaScript
    # disabled; this cannot use evaluate or a page-injected submission helper.
    open_tab(16, '<form action=/without-js><input type=hidden name=q value="Rust safe"><button style="position:absolute;left:24px;top:24px;width:120px;height:50px">Go</button></form>',
             page_settings=dict(settings, javascript=False))
    send(dict(id=6003, command='pointer', tab=16, x=50, y=40, action='down'))
    send(dict(id=6004, command='pointer', tab=16, x=50, y=40, action='up'))
    navigation = wait(lambda e: e['event'] == 'navigation_requested' and e['tab'] == 16)
    assert navigation['url'] == origin + '/without-js?q=Rust+safe', navigation
    close(16)

    # The browser may decode a separate Unicode copy for its own inventory,
    # but Servo must receive original bytes to retain the document encoding.
    # A hidden `ie` field is a common legacy search-engine convention.
    legacy = (b'<!doctype html><meta charset=windows-1252><title>caf\xe9</title>'
              b'<form action=/legacy><input type=hidden name=ie value=ISO-8859-1>'
              b'<input name=q value="caf\xe9"><button>Search</button></form>')
    for tab, headers in ((17, [['Content-Type', 'text/html; charset=ISO-8859-1']]),
                         (18, [])):
        send(dict(id=tab, command='open', tab=tab, url=origin + '/start', brokered=True,
                  settings=settings, headers=headers, width=640, height=480,
                  body_base64=base64.b64encode(legacy).decode()))
        wait(lambda e: e['event'] == 'load' and e.get('tab') == tab and e['status'] == 'Complete')
        assert evaluate(tab, 'document.title') == {'String': 'café'}
        assert evaluate(tab, "document.querySelector('[name=q]').value") == {'String': 'café'}
        submit(tab, origin + '/legacy?ie=ISO-8859-1&q=caf%E9')

    send(dict(id=9999, command='shutdown'))
    process.wait(timeout=5)
    assert process.returncode == 0
    print('Servo native forms: UTF-8 GET search, cross-domain and blocked domain, POST body rejection without GET conversion, preventDefault, submitter override, enforced/report-only CSP intersection, server sandbox, child-frame isolation, Enter key, pointer submission without JavaScript, original legacy HTML bytes with HTTP/meta charset and matching query encoding: OK')
finally:
    if process.poll() is None:
        process.kill()
        process.wait()
