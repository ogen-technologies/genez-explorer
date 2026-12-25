#!/usr/bin/env python3
"""Exercise native MSE with independent WebM audio/video, real pointer and pixels.

No JavaScript media API is substituted. Sources are locally generated, and
only native rendered video pixels establish changing presentation. Select
GENEZ_AUDIO_SINK=fakesink explicitly for unattended tests without an audio device.
"""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from render_bench import Worker
from video_smoke import evaluate, video_capture


def fixtures():
    result = {}
    with tempfile.TemporaryDirectory(prefix='genez-mse-fixtures-') as directory:
        for kind, source in (
            ('video', ['videotestsrc', 'num-buffers=60', 'pattern=ball',
                       'foreground-color=0xfff02060', 'background-color=0xff102030', '!',
                       'video/x-raw,width=160,height=96,framerate=12/1', '!',
                       'vp8enc', 'deadline=1', 'keyframe-max-dist=12']),
            ('audio', ['audiotestsrc', 'num-buffers=250', 'samplesperbuffer=960',
                       'wave=sine', 'freq=440', 'volume=0.02', '!',
                       'audio/x-raw,rate=48000,channels=1', '!', 'opusenc']),
        ):
            path = Path(directory) / f'{kind}.webm'
            subprocess.run(['gst-launch-1.0', '-q', *source, '!', 'webmmux',
                            'streamable=true', 'max-cluster-duration=500000000', '!',
                            'filesink', f'location={path}'], check=True, timeout=25,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            result[kind] = path.read_bytes()
    return result


def document(data):
    encoded = {k: base64.b64encode(v).decode('ascii') for k, v in data.items()}
    return '''<!doctype html><meta charset=utf-8><title>Native adaptive media</title>
<style>html,body{margin:0;background:#070d13}button{position:absolute;left:20px;top:20px;width:200px;height:48px}
video{position:absolute;left:20px;top:88px;width:320px;height:192px;background:#070d13}</style>
<button id=start>Play native segmented video</button><video id=video playsinline></video>
<script>
window.errors=[];window.events=[];window.buffers=[];window.appended=false;window.opened=0;
window.playResolved=false;window.clicks=0;window.ended=false;window.seeked=false;
window.operations=[];window.removed=false;window.aborted=false;
const video=document.getElementById('video'), media=new MediaSource();
const url=URL.createObjectURL(media);window.objectURL=url;
const encoded=ENCODED;
function ranges(r){return Array.from({length:r.length},(_,i)=>[r.start(i),r.end(i)])}
function state(){return{errors,events,opened,appended,playResolved,clicks,ended,domEnded:video.ended,seeked,
 sourceState:media.readyState,buffered:ranges(video.buffered),ready:video.readyState,
 time:video.currentTime,duration:Number.isFinite(video.duration)?video.duration:null,
 paused:video.paused,width:video.videoWidth,height:video.videoHeight,removed,aborted,
 audioTracks:video.audioTracks.length,videoTracks:video.videoTracks.length,
 sourceCount:media.sourceBuffers.length,activeCount:media.activeSourceBuffers.length,
 buffers:buffers.map(b=>{try{return{updating:b.updating,buffered:ranges(b.buffered)}}
   catch(e){return{detachedError:e.name}}}),operations}}
window.mediaState=state;
video.onerror=()=>errors.push('media:'+video.error.code);
video.onended=()=>{ended=true};video.onseeked=()=>{seeked=true};
window.addEventListener('error',e=>errors.push(String(e.message)));
function operation(buffer, fn){return new Promise((resolve,reject)=>{
 function cleanup(){buffer.removeEventListener('updateend',done);buffer.removeEventListener('error',fail)}
 function done(){cleanup();resolve()};function fail(){cleanup();reject(new Error('native SourceBuffer error'))}
 buffer.addEventListener('updateend',done);buffer.addEventListener('error',fail);
 try{fn()}catch(e){cleanup();reject(e)}
})}
async function append(buffer, bytes){
 for(let offset=0;offset<bytes.length;offset+=701){
   const chunk=bytes.subarray(offset,offset+701),padded=new Uint8Array(chunk.length+17);
   padded.fill(0xa5);padded.set(chunk,7);
   await operation(buffer,()=>buffer.appendBuffer(padded.subarray(7,7+chunk.length)));
 }
}
media.onsourceopen=async()=>{
 opened++;
 if(opened!==1)return;
 try{
   for(const kind of ['video','audio']){
     const mime=kind==='video'?'video/webm; codecs="vp8"':'audio/webm; codecs="opus"';
     if(!MediaSource.isTypeSupported(mime))throw new Error('Missing native support '+mime);
     const buffer=media.addSourceBuffer(mime);buffers.push(buffer);
     for(const type of ['updatestart','update','updateend','abort','error'])
       buffer.addEventListener(type,()=>events.push(kind+':'+type));
   }
   await Promise.all(buffers.map((b,i)=>append(b,Uint8Array.from(atob(encoded[i===0?'video':'audio']),c=>c.charCodeAt(0)))));
   media.duration=5;media.endOfStream();appended=true;
 }catch(e){errors.push(String(e))}
};
document.getElementById('start').onclick=()=>{clicks++;video.play().then(()=>playResolved=true).catch(e=>errors.push(String(e)))};
video.src=url;
window.removeRange=async()=>{try{
 video.pause();const before=buffers.map(b=>ranges(b.buffered));
 await Promise.all(buffers.map(b=>operation(b,()=>b.remove(1.1,1.4))));
 operations.push({type:'remove',before,after:buffers.map(b=>ranges(b.buffered))});removed=true;
}catch(e){errors.push(String(e))}};
window.abortIdle=()=>{try{buffers[0].abort();aborted=true}catch(e){errors.push(String(e))}};
</script>'''.replace('ENCODED', json.dumps(encoded))


def get(worker):
    return evaluate(worker, "typeof mediaState==='function'?JSON.stringify(mediaState()):'null'")


def until(worker, predicate, timeout=15):
    deadline = time.monotonic() + timeout
    current = None
    while time.monotonic() < deadline:
        current = get(worker)
        if current:
            assert not current['errors'], current
            if predicate(current):
                return current
        time.sleep(.02)
    raise AssertionError(current)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    arguments = parser.parse_args()
    data = fixtures()
    worker = Worker(arguments.binary.resolve(), 'raw', 'software')
    try:
        worker.send('open',tab=1,url='https://mse.test/',html=document(data),width=400,height=320)
        worker.wait(lambda e:e['event']=='frame' and e.get('tab')==1)
        loaded=until(worker,lambda s:s['appended'] and s['ready']>=2 and s['width']==160)
        assert loaded['sourceCount']==loaded['activeCount']==2, loaded
        assert loaded['audioTracks']==loaded['videoTracks']==1, loaded
        assert len(loaded['buffered']) and all(b['buffered'] for b in loaded['buffers']),loaded
        assert abs(loaded['duration']-5)<.15,loaded
        for kind in ('audio','video'):
            stream=[e.split(':')[1] for e in loaded['events'] if e.startswith(kind+':')]
            assert stream and len(stream)%3==0,stream
            assert all(stream[i:i+3]==['updatestart','update','updateend'] for i in range(0,len(stream),3)),stream
        rectangle=dict(x=20,y=88,width=320,height=192)
        initial=video_capture(worker,rectangle)
        for action in ('down','up'):worker.send('pointer',tab=1,x=80,y=40,action=action)
        playing=until(worker,lambda s:s['clicks']==1 and s['playResolved'] and s['time']>.1)
        evaluate(worker,'video.play().catch(e=>errors.push(String(e)));JSON.stringify(true)')
        repeated_play=until(worker,lambda s:not s['paused'] and s['time']>playing['time']+.15)
        captures=[]
        for _ in range(12):
            captures.append(video_capture(worker,rectangle));time.sleep(.04)
        assert len({c['video_sha256'] for c in captures})>=4,captures
        evaluate(worker,'video.pause();video.currentTime=3;JSON.stringify(true)')
        seeked=until(worker,lambda s:s['paused'] and s['seeked'] and abs(s['time']-3)<.15)
        evaluate(worker,'playResolved=false;JSON.stringify(true)')
        for action in ('down','up'):worker.send('pointer',tab=1,x=80,y=40,action=action)
        finished=until(worker,lambda s:s['clicks']==2 and s['playResolved'] and s['ended'] and s['domEnded'] and s['paused'] and abs(s['time']-5)<.15)
        evaluate(worker,'removeRange();JSON.stringify(true)')
        removed=until(worker,lambda s:s['removed'])
        for operation in removed['operations']:
            for before,after in zip(operation['before'],operation['after']):
                assert before!=after,operation
                assert not any(start<=1.2<end for start,end in after),operation
        evaluate(worker,'abortIdle();JSON.stringify(true)')
        aborted=until(worker,lambda s:s['aborted'])
        evaluate(worker,'URL.revokeObjectURL(objectURL);JSON.stringify(true)')
        revoked=get(worker)
        assert revoked['sourceState']=='open' and revoked['sourceCount']==2,revoked
        evaluate(worker,"video.removeAttribute('src');video.load();JSON.stringify(true)")
        detached=until(worker,lambda s:s['sourceState']=='closed' and s['sourceCount']==0)
        assert all(b.get('detachedError')=='InvalidStateError' for b in detached['buffers']),detached
        report=dict(result='PASS',binary_sha256=hashlib.sha256(arguments.binary.read_bytes()).hexdigest(),
                    renderer=worker.renderer,selected_audio_sink=os.environ.get('GENEZ_AUDIO_SINK','autoaudiosink'),
                    fixtures={k:dict(bytes=len(v),sha256=hashlib.sha256(v).hexdigest()) for k,v in data.items()},
                    loaded=loaded,playing=playing,repeated_play=repeated_play,seeked=seeked,finished=finished,removed=removed,aborted=aborted,
                    revoked=revoked,detached=detached,initial_video=initial,
                    distinct_video_frames=len({c['video_sha256'] for c in captures}),
                    scope='Native MSE WebM VP8 + Opus separate SourceBuffers, fragmented typed views, events, pixels, seek, actual end-of-stream, range removal, abort and URL lifecycle; no live YouTube or physical GPU/audio claim')
        arguments.output.parent.mkdir(parents=True,exist_ok=True)
        arguments.output.write_text(json.dumps(report,indent=2)+'\n')
        print('Native MSE separate audio/video, rendered frames, seek, removal and lifecycle: PASS')
    finally:worker.close()


if __name__=='__main__':main()
