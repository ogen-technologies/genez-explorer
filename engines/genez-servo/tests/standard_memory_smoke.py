#!/usr/bin/env python3
"""Exercise the real Standard runtime with supplied HTTP fixtures, without sockets.

This complements standard_network_smoke.py, whose real servers require TCP.
No JavaScript DOM, cookie, storage, form, worker or frame API is replaced.
"""
import json
import os
import queue
import subprocess
import sys
import threading
import time


binary = sys.argv[1]
origin = 'https://standard.test'


class Worker:
    def __init__(self, settings=None):
        environment = dict(os.environ)
        environment.pop('GENEZ_SERVO_SETTINGS', None)
        if settings is not None:
            environment['GENEZ_SERVO_SETTINGS'] = json.dumps(settings)
        self.process = subprocess.Popen([binary, '--broker-worker'], stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, text=True, env=environment)
        self.events = queue.Queue()
        self.seen = []
        self.identifier = 10_000

        def read():
            for line in self.process.stdout:
                self.events.put(json.loads(line))
            self.events.put(dict(event='eof'))

        threading.Thread(target=read, daemon=True).start()
        try:
            ready = self.wait(lambda e: e['event'] == 'ready')
            assert ready['native_network'] and ready['native_navigation'], ready
        except BaseException:
            self.process.kill()
            self.process.wait()
            raise

    def send(self, command, **fields):
        self.identifier += 1
        self.process.stdin.write(json.dumps(dict(id=self.identifier, command=command, **fields)) + '\n')
        self.process.stdin.flush()
        return self.identifier

    def wait(self, predicate, timeout=12):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                event = self.events.get(timeout=max(.01, deadline - time.monotonic()))
            except queue.Empty as error:
                raise TimeoutError(repr(self.seen[-15:])) from error
            self.seen.append(event)
            assert event['event'] not in ('error', 'eof', 'resource_request', 'navigation_requested'), event
            if predicate(event):
                return event
        raise TimeoutError(repr(self.seen[-15:]))

    def evaluate(self, code, tab=1):
        identifier = self.send('evaluate', tab=tab, script=code)
        return self.wait(lambda e: e['event'] == 'evaluation' and e['id'] == identifier)['value']

    def open(self, html, resources=(), headers=(), tab=1):
        self.send('open', tab=tab, url=origin + '/start#route', html=html,
                  resources=list(resources), headers=list(headers), width=640, height=480)
        self.wait(lambda e: e['event'] == 'load' and e.get('tab') == tab and e['status'] == 'Complete')

    def title(self, expected, tab=1):
        for _ in range(100):
            if self.evaluate('document.title', tab) == {'String': expected}:
                return
            time.sleep(.02)
        raise AssertionError(f'Expected title {expected!r}')

    def close(self):
        if self.process.poll() is None:
            self.send('shutdown')
            try:
                self.process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
                raise
        assert self.process.returncode == 0


worker = Worker()
try:
    resources = [dict(url=path, content_type='text/html; charset=utf-8', body=body) for path, body in (
        ('/next', '<title>Next</title><p>Second native document</p>'),
        ('/third', '<title>Third</title><p>Third native document</p>'),
        ('/posted', '<title>Posted</title><p>Native POST completed</p>'),
        ('/frame', '<script>parent.postMessage("ordinary-frame","*")</script>'),
        ('/opaque', '<script>parent.postMessage("opaque-frame","*")</script>'),
    )]
    html = '''<!doctype html><title>Standard</title><script>
      window.messages=[]; onmessage=event=>messages.push({value:event.data,origin:event.origin});
      document.cookie='visible=session; Path=/';
      localStorage.setItem('saved','local'); sessionStorage.setItem('saved','session');
      window.workerResult=null;
      const worker = new Worker(URL.createObjectURL(new Blob(['postMessage(42)'],{type:'text/javascript'})));
      worker.onmessage=event=>{workerResult=event.data;worker.terminate()};
    </script><iframe src=/frame></iframe><iframe sandbox=allow-scripts src=/opaque></iframe>
    <form method=post action=/posted><input name=secret value=private><button>Send</button></form>'''
    worker.open(html, resources, [('Set-Cookie', 'hidden=server; HttpOnly; Path=/; Secure')])
    state = json.loads(worker.evaluate("JSON.stringify({hash:location.hash,origin:self.origin,cookies:navigator.cookieEnabled,cookie:document.cookie,local:localStorage.getItem('saved'),session:sessionStorage.getItem('saved'),eval:Function('return 42')(),indexed:typeof indexedDB})")['String'])
    assert state == dict(hash='#route', origin=origin, cookies=True, cookie='visible=session',
                         local='local', session='session', eval=42, indexed='undefined'), state
    # If the server's HttpOnly cookie had been silently discarded, this script
    # would create a visible cookie instead of being denied by the native jar.
    cookie = worker.evaluate("document.cookie='hidden=script; Path=/; Secure';document.cookie")['String']
    assert 'hidden=' not in cookie, cookie
    for _ in range(100):
        result = json.loads(worker.evaluate('JSON.stringify({worker:workerResult,messages})')['String'])
        if result['worker'] == 42 and len(result['messages']) == 2:
            break
        time.sleep(.02)
    else:
        raise AssertionError(result)
    assert dict(value='ordinary-frame', origin=origin) in result['messages'], result
    assert dict(value='opaque-frame', origin='null') in result['messages'], result

    worker.evaluate("document.querySelector('button').click();true")
    worker.title('Posted')
    assert worker.evaluate('location.pathname') == {'String': '/posted'}
    assert worker.evaluate("localStorage.getItem('saved')+':'+sessionStorage.getItem('saved')") == {'String': 'local:session'}
    assert worker.evaluate('document.cookie') == {'String': 'visible=session'}

    worker.send('navigate', tab=1, url=origin + '/next')
    worker.title('Next')
    worker.send('navigate', tab=1, url=origin + '/third')
    worker.title('Third')
    worker.send('back', tab=1)
    worker.title('Next')
    worker.send('forward', tab=1)
    worker.title('Third')
    worker.send('reload', tab=1)
    worker.title('Third')
    assert worker.evaluate("localStorage.getItem('saved')+':'+sessionStorage.getItem('saved')+':'+document.cookie") == {'String': 'local:session:visible=session'}
    identifier = worker.send('stop', tab=1)
    worker.wait(lambda e: e['event'] == 'accepted' and e['id'] == identifier)
    histories = [e for e in worker.seen if e['event'] == 'history']
    assert histories and all(len(e['entries']) <= 128 and 0 <= e['current'] < len(e['entries']) for e in histories), histories
    assert any(e['entries'][e['current']] == origin + '/next' for e in histories), histories

    worker.open('<title>Server CSP</title><script>document.title="CSP-BYPASS"</script>',
                headers=[('Content-Security-Policy', "script-src 'none'")], tab=2)
    assert worker.evaluate('document.title', 2) == {'String': 'Server CSP'}
    assert not any(e['event'] in ('resource_request', 'navigation_requested') for e in worker.seen)
    print('Standard native memory: default profile, initial fragment, real cookies/HttpOnly, local/session storage across POST/navigation/history/reload, opaque sandbox and ordinary frames, Blob Worker, eval, server CSP, and bounded native history: OK')
finally:
    worker.close()


worker = Worker()
try:
    worker.send('open', tab=1, url='https://genez.local/welcome', local=True,
                html='''<title>Local isolated</title><script>
                  fetch('https://outside.invalid/fetch').catch(()=>{});
                  try { new Worker('https://genez.local/worker.js') } catch(error) {}
                  try { new Worker(URL.createObjectURL(new Blob(['fetch("https://outside.invalid/worker")'],{type:'text/javascript'}))) } catch(error) {}
                  window.attacksScheduled=true;
                </script><iframe src="https://outside.invalid/frame"></iframe>
                <img src="https://outside.invalid/image.png">''', width=640, height=480)
    worker.wait(lambda e: e['event'] == 'frame' and e['tab'] == 1)
    for _ in range(100):
        if worker.evaluate('window.attacksScheduled === true') == {'Boolean': True}:
            break
        time.sleep(.02)
    else:
        raise AssertionError('Local document did not execute its supplied inline fixture')
    # Drain scheduled worker/frame work without waiting for Complete: Servo can
    # keep that status pending for a child frame refused by CSP.
    for _ in range(10):
        worker.evaluate('0')
        time.sleep(.02)
    allowed = [e for e in worker.seen if e['event'] == 'resource' and e['allowed']
               and e['url'] != 'https://genez.local/welcome']
    assert not allowed, allowed
    assert not any(e['event'] in ('resource_request', 'navigation_requested') for e in worker.seen)
    print('Standard built-in local document: fetch, frames, images and HTTP/Blob worker attempts never authorize outbound networking: OK')
finally:
    worker.close()


disabled = dict(profile='Standard', https_only=False, block_third_party=False,
                javascript=False, javascript_network='CorsRead', storage='PageMemory',
                send_dnt=False, send_gpc=False, user_agent='Genez/Standard-JS-Off',
                blocked_domains=[], cookies='Session')
worker = Worker(disabled)
try:
    worker.open('''<title>JavaScript disabled</title><script>document.title='JS-BYPASS'</script>
      <form method=post action=/posted><button style="position:absolute;left:24px;top:24px;width:120px;height:50px">Go</button></form>''',
                [dict(url='/posted', content_type='text/html', body='<title>POST without JavaScript</title>')])
    worker.send('pointer', tab=1, x=50, y=40, action='down')
    worker.send('pointer', tab=1, x=50, y=40, action='up')
    worker.wait(lambda e: e['event'] == 'title' and e.get('title') == 'POST without JavaScript')
    assert not any(e['event'] == 'title' and e.get('title') == 'JS-BYPASS' for e in worker.seen)
    print('Standard native JavaScript-off: page scripts disabled natively, pointer HTML POST remains functional: OK')
finally:
    worker.close()
