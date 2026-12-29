#!/usr/bin/env python3
"""Observe public YouTube playback through a fresh Standard native Servo worker.

No existing profile, cookies, headers, full page body or media URLs are read or
saved. Diagnostics contain only bounded structural state and pixel hashes.
One real pointer click may target a visible player control. No autoplay bypass,
JavaScript API replacement, private media extraction or network proxy is used.
PLAYED requires progressing time, intrinsic video dimensions, changing decoded
video fingerprints and changing displayed pixels in a stable video rectangle.
"""
import argparse
from collections import Counter
import hashlib
import json
import math
from pathlib import Path
import queue
import re
import subprocess
import sys
import threading
import time
from unittest.mock import patch
from urllib.parse import urlsplit

sys.dont_write_bytecode = True
from render_bench import Worker


TARGET = 'https://www.youtube.com/watch?v=jNQXAC9IVRw'
WIDTH, HEIGHT = 1024, 720
MAX_EVENTS, MAX_SAMPLES = 256, 120


def category(message):
    """Classify, then discard diagnostics that may contain private request URLs."""
    message = str(message).lower()
    for name, markers in (
        ('CONNECT', ('client error (connect)', 'connection refused', 'connection reset')),
        ('DNS', ('dns error', 'failed to lookup address', 'name or service not known')),
        ('TLS', ('certificate', 'tls handshake', 'ssl error')),
        ('TIMEOUT', ('timed out', 'timeout')),
        ('JAVASCRIPT', ('javascript:', 'referenceerror', 'typeerror', 'syntaxerror')),
        ('MEDIA', ('decode', 'demux', 'media error')),
    ):
        if any(marker in message for marker in markers):
            return name
    return 'UNCLASSIFIED'


def origin(value):
    try:
        parsed = urlsplit(str(value))
        if parsed.scheme in ('http', 'https') and parsed.hostname:
            port = ':' + str(parsed.port) if parsed.port else ''
            return (parsed.scheme + '://' + parsed.hostname + port)[:200]
    except ValueError:
        pass
    return None


class Probe(Worker):
    def __init__(self, binary):
        self.observed, self.error_categories = [], Counter()
        self.stderr_categories, self.resource_origins = Counter(), set()
        self.stderr_lock = threading.Lock()
        self.ready = None
        actual_popen = subprocess.Popen

        def spawn(*args, **kwargs):
            # The standard test helper inherits stderr. Drain it here without
            # printing or persisting raw lines, which may include signed URLs.
            process = actual_popen(*args, **dict(kwargs, stderr=subprocess.PIPE))

            def drain():
                while data := process.stderr.readline(4096):
                    name = category(data.decode('utf-8', errors='replace'))
                    with self.stderr_lock:
                        self.stderr_categories[name] += 1

            threading.Thread(target=drain, daemon=True).start()
            return process

        try:
            with patch('render_bench.subprocess.Popen', spawn):
                super().__init__(binary, 'raw', 'software')
        except BaseException:
            if hasattr(self, 'process') and self.process.poll() is None:
                self.process.kill()
                self.process.wait()
            raise

    def observe(self, event):
        kind = event['event']
        safe = {'event': kind}
        if kind == 'ready':
            self.ready = {key: event.get(key) for key in
                          ('engine', 'version', 'native_network', 'native_navigation',
                           'raw_frames', 'media_source', 'renderer_backend', 'audio_backend')}
            safe.update(self.ready)
        elif kind in ('console', 'error', 'reader_error'):
            name = category(event.get('message', ''))
            self.error_categories[name] += 1
            safe['category'] = name
        elif kind == 'resource':
            safe.update(allowed=bool(event.get('allowed')),
                        kind=str(event.get('kind', ''))[:32])
            resource_origin = origin(event.get('url'))
            if resource_origin and len(self.resource_origins) < 32:
                self.resource_origins.add(resource_origin)
        elif kind in ('navigation', 'navigation_requested'):
            safe['origin'] = origin(event.get('url'))
        elif kind == 'load':
            safe['status'] = event.get('status') if event.get('status') in (
                'Started', 'HeadParsed', 'Complete') else 'OTHER'
        elif kind == 'media_status':
            factory = str(event.get('factory', ''))
            safe['factory'] = factory if re.fullmatch(r'[\w-]{1,64}', factory) else None
            safe['category'] = category(event.get('detail', ''))
        else:
            return
        if len(self.observed) < MAX_EVENTS:
            self.observed.append(safe)

    def wait(self, predicate, timeout=8):
        deadline = time.monotonic() + timeout
        while True:
            try:
                item = self.events.get(timeout=max(.001, deadline - time.monotonic()))
            except queue.Empty as error:
                raise TimeoutError('Native worker response deadline') from error
            event = item[0]
            self.observe(event)
            if event['event'] in ('eof', 'reader_error'):
                raise RuntimeError('Native worker stream closed')
            if predicate(event):
                return item
            if time.monotonic() >= deadline:
                raise TimeoutError('Native worker response deadline')

    def command(self, command, expected, timeout=3, **fields):
        identifier, _ = self.send(command, **fields)
        event = self.wait(lambda e: e.get('id') == identifier and
                          e['event'] in (expected, 'error'), timeout)[0]
        if event['event'] == 'error':
            raise RuntimeError('Command rejected: ' + category(event.get('message', '')))
        return event


SCRIPT = r"""JSON.stringify((()=>{
 const rect=e=>{const r=e.getBoundingClientRect(),s=getComputedStyle(e);return{
   x:r.x,y:r.y,width:r.width,height:r.height,
   visible:s.display!=='none'&&s.visibility!=='hidden'&&r.width>0&&r.height>0}};
 const videos=Array.from(document.querySelectorAll('video')).slice(0,8).map((v,index)=>{
   const r=rect(v),state={index,rect:r,ready:v.readyState,network:v.networkState,
     time:Number.isFinite(v.currentTime)?v.currentTime:null,paused:v.paused,ended:v.ended,
     width:v.videoWidth,height:v.videoHeight,error:v.error?v.error.code:null};
   if(r.visible&&v.readyState>=2&&v.videoWidth>0&&v.videoHeight>0){
     try{
       const c=document.createElement('canvas');c.width=64;c.height=36;
       const context=c.getContext('2d');context.drawImage(v,0,0,64,36);
       const pixels=context.getImageData(0,0,64,36).data;
       let a=2166136261,b=5381,min=255,max=0;
       for(let i=0;i<pixels.length;i++){
         a=Math.imul(a^pixels[i],16777619);b=Math.imul(b,33)^pixels[i];
         if(i%4!==3){min=Math.min(min,pixels[i]);max=Math.max(max,pixels[i])}
       }
       state.decoded={hash:(a>>>0).toString(16).padStart(8,'0')+
         (b>>>0).toString(16).padStart(8,'0'),nonUniform:max>min};
     }catch(e){state.decoded={unavailable:String(e.name).slice(0,40)}}
   }
   return state;
 });
 const control=document.querySelector('.ytp-large-play-button')||
   document.querySelector('.ytp-play-button')||document.querySelector('video');
 const player=document.querySelector('#movie_player')||document.querySelector('ytd-player');
 const p=window.ytInitialPlayerResponse?.playabilityStatus?.status;
 const statuses=['OK','ERROR','UNPLAYABLE','LOGIN_REQUIRED','LIVE_STREAM_OFFLINE',
   'CONTENT_CHECK_REQUIRED','AGE_CHECK_REQUIRED'];
 const v=document.createElement('video');
 const errorDocument=/error loading page|problem loading|failed to load|network error|connection failure/i.test(document.title);
 let documentErrorCategory=null;
 if(errorDocument){
   // Servo's own error document has a single paragraph. Classify its reason
   // inside the page and return only an enum, never the request text or URLs.
   const reason=(document.querySelector('p')?.textContent||'').slice(0,512);
   documentErrorCategory=/\bconnect\b|connectionfailure|connection refused|connection reset/i.test(reason)?'CONNECT':
     /dns|failed to lookup address|name or service not known/i.test(reason)?'DNS':
     /certificate|sslvalidation|tls/i.test(reason)?'TLS':'OTHER';
 }
 return{
   origin:location.origin,ready:document.readyState,
   youtubePage:!!document.querySelector('ytd-app,ytm-app,ytd-watch-flexy,#movie_player')||
     /youtube/i.test(document.title),
   errorDocument,documentErrorCategory,
   consent:location.hostname.startsWith('consent.')||!!document.querySelector('form[action*="consent"]'),
   scriptCount:Math.min(document.scripts.length,1000),player:player?rect(player):null,
   playerErrorVisible:!!document.querySelector('.ytp-error-content-wrap:not([hidden])'),
   playability:statuses.includes(p)?p:null,
   click:control?rect(control):null,shouldClick:videos.length===0||videos.every(v=>v.paused),videos,
   capabilities:{mediaSource:typeof MediaSource,sourceBuffer:typeof SourceBuffer,
     vp8:v.canPlayType('video/webm;codecs="vp8"'),vp9:v.canPlayType('video/webm;codecs="vp9"'),
     h264:v.canPlayType('video/mp4;codecs="avc1.42e01e"'),
     opus:v.canPlayType('audio/webm;codecs="opus"')}
 };
})())"""


def video_pixels(worker, video, timeout):
    """Hash displayed center pixels without saving screenshots or decoded bytes."""
    rect = video['rect']
    x = max(0, math.ceil(rect['x'] + rect['width'] * .25))
    y = max(0, math.ceil(rect['y'] + rect['height'] * .25))
    end_x = min(WIDTH, math.floor(rect['x'] + rect['width'] * .75))
    end_y = min(HEIGHT, math.floor(rect['y'] + rect['height'] * .75))
    if end_x <= x or end_y <= y:
        return None
    event = worker.command('snapshot_raw', 'frame_raw', timeout=timeout, tab=1)
    end_x, end_y = min(end_x, event['width']), min(end_y, event['height'])
    if end_x <= x or end_y <= y:
        return None
    digest, stride = hashlib.sha256(), event['width'] * 4
    for row in range(y, end_y):
        digest.update(event['_rgba_bytes'][row * stride + x * 4:row * stride + end_x * 4])
    return {'index': video['index'], 'rect': [x, y, end_x - x, end_y - y],
            'sha256': digest.hexdigest()}


def playback_proof(samples):
    groups = {}
    for sample in samples:
        pixels = sample.get('displayed_video')
        for video in sample.get('dom', {}).get('videos', []):
            decoded = video.get('decoded', {})
            if (not pixels or pixels['index'] != video['index']
                    or not decoded.get('nonUniform') or not decoded.get('hash')
                    or video['paused'] or video['time'] is None or min(video['width'], video['height']) <= 0):
                continue
            key = (video['index'], video['width'], video['height'], tuple(pixels['rect']))
            groups.setdefault(key, []).append((video['time'], decoded['hash'], pixels['sha256']))
    for values in groups.values():
        times = [value[0] for value in values]
        if (len(values) >= 3 and times[-1] - times[0] > .08
                and all(later >= earlier for earlier, later in zip(times, times[1:]))
                and len({value[1] for value in values}) >= 3
                and len({value[2] for value in values}) >= 3):
            return {'samples': len(values), 'time_progress': round(times[-1] - times[0], 4),
                    'distinct_decoded_frames': len({value[1] for value in values}),
                    'distinct_displayed_frames': len({value[2] for value in values})}
    return None


def classify(report):
    proof = playback_proof(report['samples'])
    if proof:
        report['playback_proof'] = proof
        return 'PLAYED', 'Decoded video, displayed pixels and media time all progressed'
    doms = [sample['dom'] for sample in report['samples'] if 'dom' in sample]
    final = doms[-1] if doms else {}
    if (any(video.get('error') for video in final.get('videos', []))
            or final.get('playability') not in (None, 'OK')):
        return 'PLAYER_ERROR', 'The player reported a media/playability error'
    if any(v.get('ready', 0) >= 2 and min(v.get('width', 0), v.get('height', 0)) > 0
           for v in final.get('videos', [])):
        return 'READY', 'Decoded media is ready; changing playback was not established'
    page_reached = any(dom.get('youtubePage') for dom in doms)
    categories = Counter(report.get('error_categories', {}))
    categories.update(report.get('stderr_categories', {}))
    categories.update(dom['documentErrorCategory'] for dom in doms
                      if dom.get('documentErrorCategory'))
    if not page_reached and any(categories.get(name, 0) for name in ('CONNECT', 'DNS', 'TLS')):
        return 'CONNECTION_FAILED', 'Native connection failed before a YouTube document was established; cause not attributed'
    if report.get('probe_error') or final.get('errorDocument') or not doms:
        return 'PAGE_ERROR', 'The native document/probe did not initialize successfully'
    if final.get('consent'):
        return 'PLAYER_UNAVAILABLE', 'Consent interaction is required and was not automated'
    return 'PLAYER_UNAVAILABLE', 'A ready native video player was not observed in the allotted time'


def seconds(value):
    parsed = float(value)
    if not math.isfinite(parsed) or not 1 <= parsed <= 60:
        raise argparse.ArgumentTypeError('--seconds must be between 1 and 60')
    return parsed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--seconds', type=seconds, default=25)
    args = parser.parse_args()
    binary = args.binary.resolve()
    report = {'started_utc': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()),
              'url': TARGET, 'seconds': args.seconds,
              'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
              'scope': __doc__, 'fresh_temporary_storage': True, 'samples': [], 'clicks': []}
    worker = None
    try:
        worker = Probe(binary)
        report['ready'] = worker.ready
        if not worker.ready.get('native_network') or not worker.ready.get('native_navigation'):
            raise RuntimeError('A Standard native worker is required')
        worker.command('open', 'accepted', tab=1, url=TARGET, native_navigation=True,
                       brokered=True, local=False, width=WIDTH, height=HEIGHT)
        started = time.monotonic()
        deadline = started + args.seconds
        while time.monotonic() < deadline and len(report['samples']) < MAX_SAMPLES:
            timeout = max(.1, min(3, deadline - time.monotonic()))
            sample = {'elapsed': round(time.monotonic() - started, 3)}
            try:
                event = worker.command('evaluate', 'evaluation', timeout=timeout, tab=1, script=SCRIPT)
                value = event.get('value', {})
                if isinstance(value, dict) and 'String' in value:
                    sample['dom'] = json.loads(value['String'])
                else:
                    sample['evaluation_unavailable'] = True
            except RuntimeError:
                sample['evaluation_unavailable'] = True
            dom = sample.get('dom', {})
            if (not report['clicks'] and dom.get('shouldClick')
                    and (dom.get('click') or {}).get('visible')):
                target = dom['click']
                x, y = target['x'] + target['width'] / 2, target['y'] + target['height'] / 2
                if 0 <= x < WIDTH and 0 <= y < HEIGHT:
                    for action in ('move', 'down', 'up'):
                        worker.command('pointer', 'accepted', timeout=timeout, tab=1, x=x, y=y, action=action)
                    report['clicks'].append({'elapsed': sample['elapsed'], 'x': round(x), 'y': round(y)})
            for video in dom.get('videos', []):
                if video.get('decoded', {}).get('hash'):
                    sample['displayed_video'] = video_pixels(worker, video, timeout)
                    break
            report['samples'].append(sample)
            if playback_proof(report['samples']):
                break
            time.sleep(min(.5, max(0, deadline - time.monotonic())))
    except Exception as error:
        # Exception strings can embed protocol data; never persist them.
        report['probe_error'] = type(error).__name__
    finally:
        if worker:
            report['events'] = worker.observed
            report['error_categories'] = dict(worker.error_categories)
            with worker.stderr_lock:
                report['stderr_categories'] = dict(worker.stderr_categories)
            report['resource_origins'] = sorted(worker.resource_origins)
            try:
                worker.close()
            except Exception as error:
                report['close_error'] = type(error).__name__
        report['result'], report['reason'] = classify(report)
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + '\n')
        print(json.dumps({key: report[key] for key in ('result', 'reason', 'binary_sha256')},
                         ensure_ascii=False))


if __name__ == '__main__':
    main()
