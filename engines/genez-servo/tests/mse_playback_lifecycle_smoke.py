#!/usr/bin/env python3
"""Native SourceBuffer cancellation/replacement and MediaSource reattachment.

The same MediaSource is attached twice. The first append is aborted immediately
before a replacement is submitted, so queued callbacks from the cancelled
operation must not finish its replacement. No DOM or media API is substituted.
"""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import sys
import time

sys.dont_write_bytecode = True
from render_bench import Worker
from mse_smoke import fixtures
from video_smoke import evaluate, video_capture


def document(encoded):
    return '''<!doctype html><meta charset=utf-8><title>MSE lifecycle</title>
<style>html,body{margin:0;background:#070d13}button{position:absolute;left:20px;top:20px;width:200px;height:48px}
video{position:absolute;left:20px;top:88px;width:320px;height:192px;background:#070d13}</style>
<button id=start>Play reattached video</button><video id=video playsinline></video><script>
const video=document.getElementById('video'),media=new MediaSource();
const bytes=Uint8Array.from(atob(DATA),c=>c.charCodeAt(0));
window.errors=[];window.opened=0;window.completed=0;window.events=[];window.operationObservations=[];window.openObservations=[];
window.oldBuffer=null;window.activeBuffer=null;window.oldRejected=false;window.clicked=0;window.playResolved=false;
window.objectURLs=[];
video.onerror=()=>errors.push('media:'+video.error.code);
window.addEventListener('error',e=>errors.push(String(e.message)));
function ranges(value){return Array.from({length:value.length},(_,i)=>[value.start(i),value.end(i)])}
function bufferState(){
 if(!activeBuffer)return null;
 try{return{updating:activeBuffer.updating,buffered:ranges(activeBuffer.buffered)}}
 catch(e){if(e.name!=='InvalidStateError')throw e;return{removed:true,updating:activeBuffer.updating,buffered:[]}}
}
function state(){return{errors,opened,completed,events,operationObservations,openObservations,oldRejected,clicked,playResolved,
 sourceState:media.readyState,sourceCount:media.sourceBuffers.length,activeCount:media.activeSourceBuffers.length,
 time:video.currentTime,paused:video.paused,ready:video.readyState,width:video.videoWidth,height:video.videoHeight,
 buffered:ranges(video.buffered),buffer:bufferState()}}
window.lifecycleState=state;
media.onsourceopen=()=>{
 opened++;if(opened>2)return;
 try{
  const initialDuration=media.duration,initialSeekable=ranges(video.seekable);
  openObservations.push({attachment:opened,durationIsNaN:Number.isNaN(initialDuration),seekable:initialSeekable});
  if(opened===2){
   if(!Number.isNaN(initialDuration))throw new Error('Reattached MediaSource retained its previous duration');
   if(initialSeekable.length)throw new Error('Reattached MediaSource retained its previous live seekable range');
  }else{media.duration=5;media.setLiveSeekableRange(1,4);}
  const buffer=media.addSourceBuffer('video/webm;codecs="vp8"');activeBuffer=buffer;
  const attachment=opened;
  let replacementAdmitted=false;
  for(const type of ['updatestart','update','updateend','abort','error'])
   buffer.addEventListener(type,()=>events.push({attachment,type,updating:buffer.updating}));
  buffer.addEventListener('error',()=>errors.push('SourceBuffer decode error'));
  buffer.addEventListener('updateend',()=>{
   if(!replacementAdmitted)return;
   if(buffer.updating)return; // The previous abort event can precede the new completion.
   try{
    const buffered=ranges(buffer.buffered);
    operationObservations.push({attachment,buffered,updating:buffer.updating});
    if(!buffered.length){errors.push('Replacement completed before actual media was buffered');return;}
    if(completed<attachment){completed=attachment;media.endOfStream();}
   }catch(e){errors.push(String(e))}
  });
  if(attachment===1){
   oldBuffer=buffer;buffer.appendBuffer(bytes.subarray(0,64));
   if(!buffer.updating)throw new Error('Initial append must report updating');
   buffer.abort();if(buffer.updating)throw new Error('Abort must clear updating');
  }
  buffer.appendBuffer(bytes);
  replacementAdmitted=true;
  if(!buffer.updating)throw new Error('Replacement must report updating until its own completion');
 }catch(e){errors.push(String(e))}
};
window.detach=()=>{video.removeAttribute('src');video.load()};
window.reattach=()=>{try{
 try{oldBuffer.appendBuffer(bytes.subarray(0,64))}catch(e){oldRejected=e.name==='InvalidStateError'}
 const url=URL.createObjectURL(media);objectURLs.push(url);video.src=url;
}catch(e){errors.push(String(e))}};
document.getElementById('start').onclick=()=>{clicked++;video.play().then(()=>playResolved=true).catch(e=>errors.push(String(e)))};
const url=URL.createObjectURL(media);objectURLs.push(url);video.src=url;
</script>'''.replace('DATA', json.dumps(base64.b64encode(encoded).decode('ascii')))


def state(worker):
    return evaluate(worker, "typeof lifecycleState==='function'?JSON.stringify(lifecycleState()):'null'")


def until(worker, predicate, timeout=15):
    deadline=time.monotonic()+timeout
    current=None
    while time.monotonic()<deadline:
        current=state(worker)
        if current:
            assert not current['errors'], current
            if predicate(current):return current
        time.sleep(.015)
    raise AssertionError(f'Native MSE lifecycle deadline exceeded: {current}')


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary',type=Path)
    parser.add_argument('--output',type=Path,required=True)
    arguments=parser.parse_args()
    if os.environ.get('GENEZ_AUDIO_SINK')!='fakesink':
        parser.error('Select GENEZ_AUDIO_SINK=fakesink explicitly for this unattended test')
    encoded=fixtures()['video']
    worker=Worker(arguments.binary.resolve(),'raw','software')
    report=dict(result='FAIL',binary_sha256=hashlib.sha256(arguments.binary.read_bytes()).hexdigest(),
                fixture_sha256=hashlib.sha256(encoded).hexdigest(),renderer=worker.renderer,
                scope=__doc__,network_allowed=False,physical_audio_verified=False)
    try:
        worker.send('open',tab=1,url='https://mse-lifecycle.test/',html=document(encoded),width=400,height=320)
        worker.wait(lambda e:e['event']=='frame' and e.get('tab')==1)
        first=until(worker,lambda s:s['completed']==1 and s['width']==160 and s['ready']>=2)
        assert first['sourceCount']==1 and first['buffer']['buffered'],first
        evaluate(worker,'detach();JSON.stringify(true)')
        detached=until(worker,lambda s:s['sourceState']=='closed' and s['sourceCount']==0)
        evaluate(worker,'reattach();JSON.stringify(true)')
        reattached=until(worker,lambda s:s['opened']==2 and s['completed']==2 and s['width']==160 and s['ready']>=2)
        assert reattached['oldRejected'] and reattached['sourceCount']==1,reattached
        for action in('down','up'):worker.send('pointer',tab=1,x=80,y=40,action=action)
        playing=until(worker,lambda s:s['clicked']==1 and s['playResolved'] and s['time']>.1)
        captures=[]
        for _ in range(10):
            captures.append(video_capture(worker,dict(x=20,y=88,width=320,height=192)))
            time.sleep(.045)
        assert len({c['video_sha256'] for c in captures})>=3,captures
        report.update(result='PASS',first=first,detached=detached,reattached=reattached,playing=playing,
                      distinct_video_frames=len({c['video_sha256'] for c in captures}))
    except BaseException as error:
        report['error']=str(error)
        try:report['last_state']=state(worker)
        except BaseException as state_error:report['state_error']=str(state_error)
        raise
    finally:
        arguments.output.parent.mkdir(parents=True,exist_ok=True)
        arguments.output.write_text(json.dumps(report,indent=2)+'\n')
        worker.close()
    print('Native MSE abort/replacement, reattachment and new rendered frames: PASS')


if __name__=='__main__':main()
