#!/usr/bin/env python3
"""Exercise native cookie/WebStorage policies and native Fetch/CORS semantics.

The broker is deterministic; every script, fetch and storage operation executes
inside the real Servo runtime. No JavaScript API replacement is injected.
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

binary = sys.argv[1]
settings = dict(profile='Balanced', https_only=True, block_third_party=False,
                javascript=True, javascript_network='CorsRead', storage='PageMemory',
                send_dnt=True, send_gpc=True, user_agent='Genez/Privacy-Smoke',
                blocked_domains=[], cookies='RejectAll')


def probe(storage, origin='https://fixture.test', storage_only=False):
    active = dict(settings, storage=storage)
    environment = dict(os.environ, GENEZ_SERVO_SETTINGS=json.dumps(active))
    process = subprocess.Popen([binary, '--broker-worker'], stdin=subprocess.PIPE,
                               stdout=subprocess.PIPE, text=True, env=environment)
    events = queue.Queue()
    seen = []
    counter = 10_000

    def read():
        for line in process.stdout:
            events.put(json.loads(line))
        events.put(dict(event='eof'))

    threading.Thread(target=read, daemon=True).start()

    def send(value):
        process.stdin.write(json.dumps(value) + '\n')
        process.stdin.flush()

    def broker(event):
        nonlocal counter
        counter += 1
        headers = dict((k.lower(), v) for k, v in event['headers'])
        url = event['url']
        response_headers = [['Content-Type', 'application/json'], ['Set-Cookie', 'server=private']]
        status = 200
        body = b'{"value":42}'
        if event['method'] == 'OPTIONS':
            assert headers.get('origin') == origin, event
            assert headers.get('access-control-request-method') == 'GET', event
            response_headers += [['Access-Control-Allow-Origin', origin],
                                 ['Access-Control-Allow-Methods', 'GET'],
                                 ['Access-Control-Allow-Headers', 'x-probe']]
            status, body = 204, b''
        elif url.startswith('https://cors.test/'):
            assert headers.get('origin') == origin, event
            response_headers += [['Access-Control-Allow-Origin', origin],
                                 ['Access-Control-Allow-Credentials', 'true']]
        elif url.startswith('https://denied.test/'):
            assert headers.get('origin') == origin, event
            # Missing ACAO must stay missing and reject the native fetch.
        assert 'cookie' not in headers, event
        send(dict(id=counter, command='resource_response', tab=event['tab'], request=event['request'],
                  status=status, url=url, headers=response_headers,
                  body_base64=base64.b64encode(body).decode()))

    def wait(predicate, timeout=12):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                event = events.get(timeout=max(.01, deadline - time.monotonic()))
            except queue.Empty as error:
                raise TimeoutError(repr(seen[-15:])) from error
            seen.append(event)
            assert event['event'] not in ('error', 'eof'), event
            if event['event'] == 'resource_request':
                broker(event)
            if predicate(event):
                return event
        raise TimeoutError(repr(seen[-15:]))

    def evaluate(identifier, code, tab=1):
        send(dict(id=identifier, command='evaluate', tab=tab, script=code))
        return wait(lambda e: e['event'] == 'evaluation' and e['id'] == identifier)['value']

    def storage_snapshot(identifier, clear=False):
        send(dict(id=identifier, command='clear_storage' if clear else 'inspect_storage', tab=1))
        return wait(lambda e: e['event'] == 'storage' and e['tab'] == 1 and e['cleared'] == clear)

    def open_page(tab):
        send(dict(id=tab, command='open', tab=tab, url=origin + '/privacy',
                  html='<title>Native privacy</title><p id=status>ready</p>', brokered=True,
                  settings=active, width=400, height=300))
        wait(lambda e: e['event'] == 'load' and e.get('tab') == tab and e['status'] == 'Complete')

    try:
        wait(lambda e: e['event'] == 'ready')
        open_page(1)
        privacy = json.loads(evaluate(100, "JSON.stringify({origin:self.origin,cookies:navigator.cookieEnabled,cookie:(document.cookie='client=private',document.cookie),indexed:typeof indexedDB,cache:typeof caches,storageManager:typeof navigator.storage})")['String'])
        assert privacy == dict(origin=origin, cookies=False, cookie='', indexed='undefined', cache='undefined', storageManager='undefined'), privacy
        if storage == 'PageMemory':
            assert evaluate(101, "localStorage.setItem('private-key','private-value');sessionStorage.setItem('session-key','session-value'); 'stored'") == {'String': 'stored'}
            snapshot = storage_snapshot(102)
            assert snapshot['sites'] == [dict(site=origin.removeprefix('https://'), local=True, session=True)], snapshot
            assert not any('private' in json.dumps(e) or 'session-value' in json.dumps(e) for e in seen if e['event'] == 'storage')
            assert storage_snapshot(103, True)['sites'] == []
            assert json.loads(evaluate(104, "JSON.stringify({local:localStorage.getItem('private-key'),session:sessionStorage.getItem('session-key')})")['String']) == dict(local=None, session=None)
        else:
            denied = json.loads(evaluate(101, "JSON.stringify({local:(()=>{try{localStorage.setItem('x','y');return 'allowed'}catch(e){return e.name}})(),session:(()=>{try{sessionStorage.setItem('x','y');return 'allowed'}catch(e){return e.name}})()})")['String'])
            assert denied == dict(local='SecurityError', session='SecurityError'), denied
            assert storage_snapshot(102)['sites'] == []
        if storage_only:
            # A rejected write must leave both stores unchanged. Use a value
            # beyond the native 5 MiB per-origin quota, then inspect and purge.
            quota = evaluate(105, "(()=>{try{localStorage.setItem('oversized','x'.repeat(6*1024*1024));return 'accepted'}catch(error){return error.name}})()")
            assert quota == {'String': 'QuotaExceededError'}, quota
            assert evaluate(106, "String(localStorage.getItem('oversized')===null)") == {'String': 'true'}
            assert evaluate(107, "localStorage.setItem('after-quota','value');sessionStorage.setItem('after-quota','value');'stored'") == {'String': 'stored'}
            assert storage_snapshot(108)['sites'] == [dict(site=origin.removeprefix('https://'), local=True, session=True)]
            assert storage_snapshot(109, True)['sites'] == []
            assert evaluate(110, "String(localStorage.length + sessionStorage.length)") == {'String': '0'}
            send(dict(id=999, command='shutdown'))
            process.wait(timeout=5)
            assert process.returncode == 0
            print(f'Servo native local-host storage ({origin}): metadata, quota rejection and ordered purge acknowledgment: OK')
            return
        code = """window.results={};
        const read=async(name,url,options)=>{try{const response=await fetch(url,options);results[name]={status:response.status,value:(await response.json()).value}}catch(error){results[name]={error:error.name}}};
        Promise.all([read('same','/api'),read('cors','https://cors.test/api'),read('denied','https://denied.test/api'),read('preflight','https://cors.test/preflight',{headers:{'X-Probe':'1'}}),read('post','/forbidden',{method:'POST',body:'do-not-send'})]).then(()=>{results.done=true}); 'started'"""
        evaluate(200, code)
        for identifier in range(201, 401):
            result = json.loads(evaluate(identifier, 'JSON.stringify(results)')['String'])
            if result.get('done'):
                break
            time.sleep(.02)
        else:
            raise AssertionError('Native Fetch promises did not settle')
        for name in ('same', 'cors', 'preflight'):
            assert result[name] == dict(status=200, value=42), result
        for name in ('denied', 'post'):
            assert result[name] == dict(error='TypeError'), result
        assert any(e['event'] == 'resource_request' and e['method'] == 'OPTIONS' for e in seen)
        assert not any(e['event'] == 'resource_request' and e['method'] == 'POST' for e in seen)
        assert evaluate(402, 'document.cookie') == {'String': ''}
        send(dict(id=499, command='close', tab=1))
        wait(lambda e: e['event'] == 'closed' and e['tab'] == 1)
        open_page(2)
        if storage == 'PageMemory':
            assert evaluate(500, 'String(localStorage.length + sessionStorage.length)', tab=2) == {'String': '0'}
        send(dict(id=999, command='shutdown'))
        process.wait(timeout=5)
        assert process.returncode == 0
        print(f'Servo native privacy/CORS ({storage}): real origin, cookie rejection, native storage policy/metadata/clear, same-origin fetch, allowed/denied CORS, preflight, POST rejection: OK')
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()


probe('RejectAll')
probe('PageMemory')

probe('PageMemory', 'https://127.0.0.1', storage_only=True)
probe('PageMemory', 'https://localhost', storage_only=True)
probe('PageMemory', 'https://[::1]', storage_only=True)
