#!/usr/bin/env python3
"""Validate native MSE state, event order, object URLs and CSP without media bytes.

Each case uses a fresh real Servo worker and the native JavaScript interfaces.
No network, decoder fixture or physical audio device is required. Object URL
resolution currently belongs to its creator GlobalScope; attachment from
another document is outside this implementation's scope.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import sys
import time

sys.dont_write_bytecode = True
from render_bench import Worker
from video_smoke import evaluate


PRELUDE = r"""
window.lifecycle={done:false,failure:null,result:null,events:[],violations:[]};
window.testState=()=>lifecycle;
window.addEventListener('error',e=>fail(e.message));
function fail(error){lifecycle.failure=String(error);lifecycle.done=true}
function check(value,message){if(!value)throw new Error(message)}
function finish(result){lifecycle.result=result;lifecycle.done=true}
function nextEvent(target,type){return new Promise(resolve=>
  target.addEventListener(type,resolve,{once:true}))}
function exceptionName(fn){try{fn();return null}catch(e){return e.name}}
function snapshot(source,video){return{source:source.readyState,
  count:source.sourceBuffers.length,active:source.activeSourceBuffers.length,
  ready:video.readyState,network:video.networkState,
  error:video.error?video.error.code:null}}
async function attach(){
  check(typeof MediaSource==='function','Native MediaSource is not exposed');
  check(MediaSource.isTypeSupported('video/webm; codecs="vp8"'),'Native VP8 WebM unsupported');
  const source=new MediaSource(),video=document.createElement('video');
  video.muted=true;document.body.append(video);
  const url=URL.createObjectURL(source),opened=nextEvent(source,'sourceopen');
  source.addEventListener('sourceopen',()=>lifecycle.events.push('sourceopen'));
  source.addEventListener('sourceclose',()=>lifecycle.events.push('sourceclose'));
  video.src=url;await opened;
  check(source.readyState==='open','sourceopen must expose open state');
  return{source,video,url}
}
function buffer(source){return source.addSourceBuffer('video/webm; codecs="vp8"')}
async function emptyAppend(target,data=new Uint8Array(0)){
  const events=[];
  for(const type of ['updatestart','update','updateend','error','abort'])
    target.addEventListener(type,()=>events.push([type,target.updating]));
  const completion=nextEvent(target,'updateend');
  target.appendBuffer(data);
  const synchronouslyUpdating=target.updating;
  await completion;
  check(synchronouslyUpdating,'appendBuffer must set updating before returning');
  check(JSON.stringify(events)===JSON.stringify([
    ['updatestart',true],['update',false],['updateend',false]
  ]),'Unexpected empty append events: '+JSON.stringify(events));
  check(!target.updating,'updateend must expose an idle SourceBuffer');
  return{synchronouslyUpdating,events}
}
"""

CASES = {
    'empty-append': r"""
      const {source,video}=await attach(),target=buffer(source);
      const identity=source.sourceBuffers===source.sourceBuffers&&
                     source.activeSourceBuffers===source.activeSourceBuffers;
      check(identity,'SourceBufferList must retain SameObject identity');
      const appended=await emptyAppend(target);
      finish({identity,appended,state:snapshot(source,video)});
    """,
    'detached-arraybuffer': r"""
      const {source,video}=await attach(),target=buffer(source);
      const transfer=new MessageChannel(),bytes=new Uint8Array([0x1a,0x45,0xdf,0xa3]);
      const detached=bytes.buffer;
      transfer.port1.postMessage(detached,[detached]);
      transfer.port1.close();transfer.port2.close();
      check(bytes.byteLength===0&&detached.byteLength===0,
            'The transfer did not detach its ArrayBuffer');
      // WebIDL get-buffer-source-copy returns an empty byte sequence for a
      // detached source. MSE appendBuffer adds no separate TypeError condition.
      const viewAppend=await emptyAppend(target,bytes);
      const bufferAppend=await emptyAppend(target,detached);
      finish({detached:true,viewAppend,bufferAppend,state:snapshot(source,video)});
    """,
    'append-quota': r"""
      const {source,video}=await attach(),target=buffer(source),events=[];
      const listeners=[];
      for(const type of ['updatestart','update','updateend','error','abort']){
        const listener=()=>events.push(type);listeners.push([type,listener]);
        target.addEventListener(type,listener)
      }
      const payload=new Uint8Array(8*1024*1024+1);
      const exception=exceptionName(()=>target.appendBuffer(payload));
      check(exception==='QuotaExceededError','Oversized append must throw quota: '+exception);
      check(!target.updating,'Quota rejection left updating true');
      await new Promise(resolve=>setTimeout(resolve,60));
      check(events.length===0&&!target.updating,'Quota rejection queued media events');
      for(const [type,listener] of listeners)target.removeEventListener(type,listener);
      const recovery=await emptyAppend(target);
      finish({bytes:payload.byteLength,exception,rejectedEvents:events,recovery,
              state:snapshot(source,video)});
    """,
    'blob-url-compatibility': r"""
      const expected='Genez: été 🦊\n';
      const blob=new Blob([expected],{type:'text/plain;charset=utf-8'});
      const url=URL.createObjectURL(blob),response=await fetch(url);
      const text=await response.text();
      check(response.ok&&text===expected,'Blob object URL changed its UTF-8 contents');
      URL.revokeObjectURL(url);
      let rejected=false,exception=null;
      try{await fetch(url)}catch(error){rejected=true;exception=error.name}
      check(rejected,'A revoked Blob URL remained fetchable');
      finish({status:response.status,text,rejectedAfterRevoke:rejected,exception});
    """,
    'url-revoked-before-attach': r"""
      check(typeof MediaSource==='function','Native MediaSource is not exposed');
      const source=new MediaSource(),video=document.createElement('video');
      document.body.append(video);
      let opens=0;
      source.addEventListener('sourceopen',()=>{opens++;fail('Revoked URL attached')});
      const url=URL.createObjectURL(source);URL.revokeObjectURL(url);
      const failed=nextEvent(video,'error');video.src=url;await failed;
      check(opens===0&&source.readyState==='closed','Revoked URL reopened source');
      check(video.error&&video.error.code===4,'Revoked URL must fail resource selection');
      finish({opens,state:snapshot(source,video)});
    """,
    'url-revoked-after-attach': r"""
      const {source,video,url}=await attach(),target=buffer(source);
      URL.revokeObjectURL(url);
      const appended=await emptyAppend(target);
      check(source.readyState==='open'&&!video.error,'Revocation stopped attached source');
      const other=document.createElement('video');document.body.append(other);
      const failed=nextEvent(other,'error');other.src=url;await failed;
      check(other.error&&other.error.code===4,'Revoked URL allowed later attachment');
      check(source.readyState==='open'&&source.sourceBuffers[0]===target,
            'Later URL failure detached existing player');
      finish({appended,lateAttachmentError:other.error.code,state:snapshot(source,video)});
    """,
    'detach': r"""
      const {source,video}=await attach(),target=buffer(source);
      const lists={all:source.sourceBuffers,active:source.activeSourceBuffers};
      await emptyAppend(target);
      const closed=nextEvent(source,'sourceclose');
      video.removeAttribute('src');video.load();await closed;
      const exception=exceptionName(()=>target.buffered);
      check(exception==='InvalidStateError','Detached buffer remains usable: '+exception);
      check(source.readyState==='closed'&&lists.all.length===0&&lists.active.length===0,
            'Detach retained native SourceBuffers');
      check(source.sourceBuffers===lists.all&&source.activeSourceBuffers===lists.active,
            'Detach changed SourceBufferList identity');
      check(lifecycle.events.filter(e=>e==='sourceclose').length===1,'Duplicate sourceclose');
      finish({exception,state:snapshot(source,video)});
    """,
    'csp-media-denied': r"""
      check(typeof MediaSource==='function','Native MediaSource is not exposed');
      const source=new MediaSource(),video=document.createElement('video');
      document.body.append(video);let opens=0;
      source.addEventListener('sourceopen',()=>{opens++;fail('CSP media-src bypassed')});
      document.addEventListener('securitypolicyviolation',event=>{
        lifecycle.violations.push({directive:event.effectiveDirective,
          blocked:event.blockedURI,disposition:event.disposition});completeIfBlocked()
      });
      function completeIfBlocked(){
        if(!video.error||!lifecycle.violations.length)return;
        check(opens===0&&source.readyState==='closed','CSP-blocked source attached');
        check(video.error.code===4,'Unexpected CSP resource selection error');
        check(lifecycle.violations.some(v=>v.directive==='media-src'&&
          v.disposition==='enforce'),'Missing enforced media-src violation');
        finish({opens,state:snapshot(source,video)})
      }
      video.addEventListener('error',completeIfBlocked);
      video.src=URL.createObjectURL(source);
    """,
    'csp-blob-allowed': r"""
      const {source,video}=await attach(),target=buffer(source);
      const appended=await emptyAppend(target);
      check(!video.error&&source.readyState==='open','CSP blob: allow-list blocked source');
      finish({appended,state:snapshot(source,video)});
    """,
}


def document(script):
    return ('<!doctype html><meta charset=utf-8><title>Native MSE lifecycle</title>'
            '<body><script>' + PRELUDE + '(async()=>{\n' + script +
            '\n})().catch(fail);</script>')


def run_case(binary, name, timeout):
    worker = Worker(binary, 'raw', 'software')
    try:
        headers = []
        if name.startswith('csp-'):
            media = "'none'" if name == 'csp-media-denied' else 'blob:'
            headers = [('Content-Security-Policy',
                        "default-src 'none'; script-src 'unsafe-inline'; media-src " + media)]
        html = document(CASES[name])
        worker.send('open', tab=1, url='https://mse-lifecycle.test/' + name,
                    html=html, headers=headers, width=320, height=240)
        worker.wait(lambda event: event['event'] == 'frame' and event.get('tab') == 1)
        deadline = time.monotonic() + timeout
        state = None
        while time.monotonic() < deadline:
            state = evaluate(worker, "typeof testState==='function'?JSON.stringify(testState()):'null'")
            if state and state['done']:
                return dict(case=name, result='FAIL' if state['failure'] else 'PASS',
                            fixture_sha256=hashlib.sha256(html.encode()).hexdigest(), state=state)
            time.sleep(.02)
        return dict(case=name, result='FAIL', failure='Native lifecycle deadline exceeded', state=state)
    finally:
        worker.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--case', choices=tuple(CASES), action='append', dest='cases')
    parser.add_argument('--timeout', type=float, default=12)
    parser.add_argument('--observe', action='store_true')
    args = parser.parse_args()
    binary, results = args.binary.resolve(), []
    for name in args.cases or CASES:
        try:
            result = run_case(binary, name, args.timeout)
        except Exception as error:
            result = dict(case=name, result='FAIL', failure=f'{type(error).__name__}: {error}')
        results.append(result)
        print(name + ': ' + result['result'], flush=True)
    report = dict(result='PASS' if all(c['result'] == 'PASS' for c in results) else 'FAIL',
                  binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                  selected_audio_sink=os.environ.get('GENEZ_AUDIO_SINK', 'autoaudiosink'),
                  scope=__doc__, cases=results)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + '\n')
    if not args.observe:
        assert report['result'] == 'PASS', 'Native MSE lifecycle failure; see report'


if __name__ == '__main__':
    main()
