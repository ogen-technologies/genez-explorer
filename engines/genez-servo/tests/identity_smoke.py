#!/usr/bin/env python3
"""Check real native Window/Worker identity and optional HTTP wire parity.

No DOM API is replaced. Supplied local HTML and a genuine Blob Worker exercise
native bindings without network. --http additionally uses a bounded localhost
server to observe request headers; exit 77 means local sockets were unavailable,
so that additional HTTP check did not pass. Every profile uses a fresh worker.
"""
import argparse
from collections import deque
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import threading
import time


IDENTITY_JS = """function readIdentity(){return{
 userAgent:navigator.userAgent,language:navigator.language,languages:[...navigator.languages],
 platform:navigator.platform,hardwareConcurrency:navigator.hardwareConcurrency,
 frozenLanguages:Object.isFrozen(navigator.languages)}}"""

HTML = """<!doctype html><meta charset=utf-8><title>Native profile identity</title><script>
IDENTITY_JS
window.workerIdentity=null;window.identityError=null;window.windowHeaders=null;
window.identityDescriptors={};
for(const name of ['doNotTrack','globalPrivacyControl']){
 const descriptor=Object.getOwnPropertyDescriptor(Navigator.prototype,name);
 identityDescriptors[name]={present:!!descriptor,readonly:!!descriptor&&!descriptor.set,
 nativeGetter:!!descriptor&&String(descriptor.get).includes('[native code]')};
}
const endpoint=ENDPOINT;
const source=IDENTITY_SOURCE+`;async function run(){try{
 const result=readIdentity();
 if(WORKER_ENDPOINT)result.headers=await(await fetch(WORKER_ENDPOINT)).json();
 postMessage({value:result});
}catch(error){postMessage({error:String(error)})}}run();`
 .replaceAll('WORKER_ENDPOINT',JSON.stringify(endpoint));
const workerURL=URL.createObjectURL(new Blob([source],{type:'text/javascript'}));
const identityWorker=new Worker(workerURL);
identityWorker.onmessage=event=>{if(event.data.error)identityError=event.data.error;
 else workerIdentity=event.data.value;identityWorker.terminate();URL.revokeObjectURL(workerURL)};
identityWorker.onerror=event=>{identityError=String(event.message||event.type);identityWorker.terminate()};
if(endpoint)fetch(endpoint,{headers:{'Accept-Language':'zz-ZZ','User-Agent':'forged-UA',
 DNT:'0','Sec-GPC':'0'}}).then(response=>response.json()).then(value=>windowHeaders=value)
 .catch(error=>identityError=String(error));
function identityProbe(){return{window:readIdentity(),worker:workerIdentity,
 doNotTrack:navigator.doNotTrack,globalPrivacyControl:navigator.globalPrivacyControl,
 descriptors:identityDescriptors,windowHeaders,error:identityError}}
</script>"""


class FixtureServer(ThreadingHTTPServer):
    daemon_threads = True
    block_on_close = False
    allow_reuse_address = False


class FixtureHandler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path != '/headers':
            self.send_error(404)
            return
        # Observe identity metadata only; no cookies, credentials or unrelated
        # request headers are copied into this validation report.
        body = json.dumps({key: self.headers.get(key) for key in (
            'User-Agent', 'Accept-Language', 'DNT', 'Sec-GPC')}).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(body)))
        self.send_header('Cache-Control', 'no-store')
        self.end_headers()
        self.wfile.write(body)


class Worker:
    def __init__(self, binary, settings, renderer):
        environment = dict(os.environ)
        environment.pop('GENEZ_SERVO_SETTINGS', None)
        environment['GENEZ_SERVO_RENDERER'] = renderer
        if settings is not None:
            environment['GENEZ_SERVO_SETTINGS'] = json.dumps(settings)
        for key in ('http_proxy', 'https_proxy', 'all_proxy', 'HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY'):
            environment.pop(key, None)
        environment['NO_PROXY'] = 'localhost,127.0.0.1'
        self.process = subprocess.Popen([str(binary), '--broker-worker'], env=environment,
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=subprocess.PIPE, text=True, encoding='utf-8')
        self.events = queue.Queue(maxsize=256)
        self.recent = deque(maxlen=12)
        self.errors = deque(maxlen=12)
        self.sequence = 0

        def read():
            try:
                for line in self.process.stdout:
                    self.events.put(json.loads(line))
            except (ValueError, OSError) as error:
                self.events.put(dict(event='invalid_json', message=str(error)))
            finally:
                self.events.put(dict(event='eof'))

        def read_errors():
            for line in self.process.stderr:
                self.errors.append(line.rstrip()[:400])

        threading.Thread(target=read, daemon=True).start()
        threading.Thread(target=read_errors, daemon=True).start()
        try:
            self.ready = self.wait(lambda event: event['event'] == 'ready')
            assert self.ready.get('native_network'), 'Standard native networking absent'
        except BaseException:
            self.process.kill()
            self.process.wait()
            raise

    def send(self, command, **fields):
        self.sequence += 1
        self.process.stdin.write(json.dumps(dict(id=self.sequence, command=command, **fields)) + '\n')
        self.process.stdin.flush()
        return self.sequence

    def wait(self, predicate, timeout=12):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                event = self.events.get(timeout=max(.01, deadline - time.monotonic()))
            except queue.Empty as error:
                raise TimeoutError(dict(events=list(self.recent), stderr=list(self.errors))) from error
            self.recent.append(event)
            assert event['event'] not in ('error', 'eof', 'invalid_json', 'resource_request'), event
            if predicate(event):
                return event
        raise TimeoutError(dict(events=list(self.recent), stderr=list(self.errors)))

    def state(self):
        identifier = self.send('evaluate', tab=1, script='JSON.stringify(identityProbe())')
        value = self.wait(lambda event: event['event'] == 'evaluation' and event['id'] == identifier)['value']
        return json.loads(value['String'])

    def close(self):
        if self.process.poll() is None:
            self.send('shutdown')
            try:
                self.process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
                raise
        assert self.process.returncode == 0, self.process.returncode


def configured(signals):
    return dict(profile='Standard', https_only=False, block_third_party=False,
                javascript=True, javascript_network='CorsRead', storage='PageMemory',
                send_dnt=signals, send_gpc=signals, user_agent='Genez/Identity-Smoke',
                blocked_domains=[], cookies='Session',
                identity=dict(languages=['fr-FR', 'en-US'], platform='Linux x86_64',
                              hardware_concurrency=4))


def check(binary, settings, renderer, origin, http):
    endpoint = origin + '/headers' if http else None
    html = HTML.replace('IDENTITY_JS', IDENTITY_JS).replace('IDENTITY_SOURCE', json.dumps(IDENTITY_JS))
    html = html.replace('ENDPOINT', json.dumps(endpoint), 1)
    worker = Worker(binary, settings, renderer)
    try:
        worker.send('open', tab=1, url=origin + '/start', html=html, width=400, height=240)
        worker.wait(lambda event: event['event'] == 'load' and event.get('tab') == 1
                    and event['status'] == 'Complete')
        deadline = time.monotonic() + 8
        while True:
            state = worker.state()
            assert not state['error'], state
            if state['worker'] is not None and (not http or state['windowHeaders'] is not None):
                break
            assert time.monotonic() < deadline, state
            time.sleep(.03)
        main = state['window']
        child = state['worker']
        for key in ('userAgent', 'language', 'languages', 'platform', 'hardwareConcurrency', 'frozenLanguages'):
            assert main[key] == child[key], (key, state)
        assert main['frozenLanguages'] and main['language'] == main['languages'][0], state
        assert 1 <= main['hardwareConcurrency'], state
        assert all(value == dict(present=True, readonly=True, nativeGetter=True)
                   for value in state['descriptors'].values()), state
        signals = bool(settings and settings['send_dnt'])
        assert state['doNotTrack'] == ('1' if signals else None), state
        assert state['globalPrivacyControl'] is signals, state
        if settings:
            identity = settings['identity']
            assert main['userAgent'] == settings['user_agent'], state
            assert main['languages'] == identity['languages'], state
            assert main['platform'] == identity['platform'], state
            assert main['hardwareConcurrency'] == identity['hardware_concurrency'], state
        if http:
            languages = ','.join(language + (f';q=0.{10-index}' if index else '')
                                 for index, language in enumerate(main['languages']))
            expected = {'User-Agent': main['userAgent'], 'Accept-Language': languages,
                        'DNT': '1' if signals else None, 'Sec-GPC': '1' if signals else None}
            assert state['windowHeaders'] == expected, state
            assert child['headers'] == expected, state
        return state
    finally:
        worker.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--renderer', choices=('auto', 'software'), default='software')
    parser.add_argument('--http', action='store_true', help='also verify genuine localhost HTTP headers')
    parser.add_argument('--output', type=Path)
    arguments = parser.parse_args()
    binary = arguments.binary.resolve()
    report = dict(binary=str(binary), binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                  renderer=arguments.renderer, native_bindings=True, javascript_api_overrides=False,
                  http_requested=arguments.http, http_verified=False)
    server = None
    socket_error = None
    try:
        if arguments.http:
            try:
                server = FixtureServer(('127.0.0.1', 0), FixtureHandler)
                threading.Thread(target=server.serve_forever, daemon=True).start()
            except PermissionError as error:
                socket_error = str(error)
        origin = f'http://127.0.0.1:{server.server_port}' if server else 'https://identity-smoke.test'
        report['cases'] = {
            label: check(binary, settings, arguments.renderer, origin, server is not None)
            for label, settings in [('defaults', None), ('configured_off', configured(False)),
                                    ('configured_on', configured(True))]
        }
        report['http_verified'] = server is not None
        if socket_error:
            report.update(result='PARTIAL', http_unavailable=socket_error)
        else:
            report['result'] = 'PASS'
    except BaseException as error:
        report.update(result='FAIL', error=repr(error))
        raise
    finally:
        if server:
            server.shutdown()
            server.server_close()
        if arguments.output:
            arguments.output.parent.mkdir(parents=True, exist_ok=True)
            arguments.output.write_text(json.dumps(report, indent=2) + '\n')
        print(json.dumps(report, indent=2))
    return 77 if socket_error else 0


if __name__ == '__main__':
    sys.exit(main())
