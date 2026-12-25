#!/usr/bin/env python3
"""Validate genuine HTML video playback and changing native RGBA pixels.

The VP8/WebM fixture is generated locally and loaded through a data URL, without
HTTP sockets or external downloads. Playback starts with real pointer input.
GENEZ_AUDIO_SINK is inherited unchanged; select fakesink explicitly for a test
without an audio device. This test makes no physical audio/GPU assertion.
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


WIDTH, HEIGHT, FRAMES, FRAME_RATE = 160, 96, 24, 12


def webm_fixture():
    """Encode a two-second moving ball with installed plugins."""
    with tempfile.TemporaryDirectory(prefix='genez-video-fixture-') as temporary:
        output = Path(temporary) / 'moving-ball.webm'
        command = [
            'gst-launch-1.0', '-q', 'videotestsrc', f'num-buffers={FRAMES}',
            'pattern=ball', 'foreground-color=0xfff02060',
            'background-color=0xff102030', '!',
            f'video/x-raw,width={WIDTH},height={HEIGHT},framerate={FRAME_RATE}/1',
            '!', 'vp8enc', 'deadline=1', 'keyframe-max-dist=12',
            '!', 'webmmux', '!', 'filesink', f'location={output}',
        ]
        try:
            result = subprocess.run(command, stdout=subprocess.PIPE,
                                    stderr=subprocess.PIPE, timeout=20, check=False)
        except FileNotFoundError as error:
            raise RuntimeError('Video fixture requires installed gst-launch-1.0') from error
        if result.returncode:
            raise RuntimeError('Local VP8/WebM fixture encoding failed: '
                               + result.stderr.decode('utf-8', errors='replace'))
        encoded = output.read_bytes()
    assert encoded.startswith(b'\x1a\x45\xdf\xa3') and len(encoded) > 200, \
        'GStreamer did not produce a WebM fixture'
    return encoded


def document(encoded):
    source = 'data:video/webm;base64,' + base64.b64encode(encoded).decode('ascii')
    return '''<!doctype html><html><head><meta charset=utf-8>
      <title>Native HTML video validation</title><style>
      html,body{margin:0;background:rgb(7,13,19);overflow:hidden}
      #start{position:absolute;left:20px;top:20px;width:160px;height:48px}
      #start:focus{outline:none}
      video{position:absolute;left:20px;top:88px;width:320px;height:192px;
        background:rgb(7,13,19);object-fit:fill}
      </style></head><body><button id=start>Play native video</button>
      <video id=video preload=auto playsinline></video><script>
      window.videoErrors=[];window.playResolved=false;window.finished=false;
      window.pointerClicks=0;window.metadataEvents=0;
      const video=document.querySelector('#video');
      video.onloadedmetadata=()=>{metadataEvents++};
      video.onended=()=>{finished=true};
      video.onerror=()=>videoErrors.push('HTML video error '+video.error.code);
      window.addEventListener('error',event=>videoErrors.push(String(event.message)));
      video.src=SOURCE;
      function videoState(){
        return {errors:videoErrors,playResolved,finished,pointerClicks,metadataEvents,
          paused:video.paused,ended:video.ended,currentTime:video.currentTime,
          duration:Number.isFinite(video.duration)?video.duration:null,
          width:video.videoWidth,height:video.videoHeight,readyState:video.readyState,
          webm:video.canPlayType('video/webm; codecs="vp8"')};
      }
      document.querySelector('#start').onclick=()=>{
        pointerClicks++;
        video.play().then(()=>{playResolved=true})
          .catch(error=>videoErrors.push(String(error)));
      };
      </script></body></html>'''.replace('SOURCE', json.dumps(source))


def evaluate(worker, expression):
    identifier, _ = worker.send('evaluate', tab=1, script=expression)
    event = worker.wait(lambda event: event['event'] == 'evaluation'
                        and event['id'] == identifier)[0]
    value = event['value']
    if not isinstance(value, dict) or 'String' not in value:
        raise AssertionError(f'Expected JSON string from native JavaScript: {value!r}')
    return json.loads(value['String'])


def state(worker):
    return evaluate(worker, "typeof videoState==='function'?JSON.stringify(videoState()):'null'")


def until(worker, predicate, timeout=10):
    deadline = time.monotonic() + timeout
    current = None
    while time.monotonic() < deadline:
        current = state(worker)
        if current is not None:
            assert not current['errors'], current
            if predicate(current):
                return current
        time.sleep(.01)
    raise AssertionError(f'Native HTML video state deadline exceeded: {current!r}')


def video_capture(worker, rectangle):
    """Hash only displayed video pixels, excluding button/focus/UI changes."""
    identifier, _ = worker.send('snapshot_raw', tab=1)
    event = worker.wait(lambda event: event['event'] == 'frame_raw'
                        and event['id'] == identifier)[0]
    rgba = event['_rgba_bytes']
    x, y, width, height = (round(rectangle[key]) for key in ('x', 'y', 'width', 'height'))
    assert x >= 0 and y >= 0 and width > 0 and height > 0, rectangle
    assert x + width <= event['width'] and y + height <= event['height'], (rectangle, event['width'], event['height'])
    digest = hashlib.sha256()
    stride = event['width'] * 4
    for row in range(y, y + height):
        start = row * stride + x * 4
        digest.update(rgba[start:start + width * 4])
    return dict(video_sha256=digest.hexdigest(), frame_width=event['width'],
                frame_height=event['height'])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--renderer', choices=('auto', 'software'), default='software')
    parser.add_argument('--output', type=Path, help='Optional JSON validation report')
    arguments = parser.parse_args()
    encoded = webm_fixture()
    binary = arguments.binary.resolve()
    with binary.open('rb') as executable:
        identity = dict(path=str(binary), bytes=binary.stat().st_size,
                        sha256=hashlib.file_digest(executable, 'sha256').hexdigest())
    worker = Worker(binary, 'raw', arguments.renderer)
    try:
        worker.send('open', tab=1, url='https://video-smoke.test/',
                    html=document(encoded), width=400, height=320)
        worker.wait(lambda event: event['event'] == 'frame' and event['tab'] == 1)
        # Servo updates readyState before dispatching the queued DOM event.
        # Require both observations within the existing deadline.
        loaded = until(worker, lambda current: current['width'] == WIDTH
                       and current['height'] == HEIGHT and current['readyState'] >= 2
                       and current['metadataEvents'] >= 1)
        assert loaded['webm'] in ('maybe', 'probably'), loaded
        assert loaded['duration'] is not None, loaded
        assert abs(loaded['duration'] - FRAMES / FRAME_RATE) < .1, loaded
        rectangle = evaluate(worker, '''JSON.stringify((()=>{
          const r=video.getBoundingClientRect();
          return{x:r.x,y:r.y,width:r.width,height:r.height};})())''')
        initial = video_capture(worker, rectangle)
        target = evaluate(worker, '''JSON.stringify((()=>{
          const r=document.querySelector('#start').getBoundingClientRect();
          return{x:r.x+r.width/2,y:r.y+r.height/2};})())''')
        worker.send('pointer', tab=1, action='down', **target)
        worker.send('pointer', tab=1, action='up', **target)
        # An accepted command is not a completed DOM dispatch. Poll the actual
        # event handler and media state within a bounded deadline instead.
        playing = until(worker, lambda current: current['pointerClicks'] == 1
                        and current['playResolved'] and current['currentTime'] > .08)
        captures = []
        states = [playing]
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            captures.append(video_capture(worker, rectangle))
            current = state(worker)
            assert not current['errors'], current
            states.append(current)
            if current['finished'] and current['ended'] and current['paused']:
                break
            time.sleep(.035)
        ended = states[-1]
        hashes = {capture['video_sha256'] for capture in captures}
        assert ended['finished'] and ended['ended'] and ended['paused'], \
            dict(state=ended, distinct_video_frames=len(hashes))
        assert ended['currentTime'] >= loaded['duration'] - .1, ended
        assert ended['currentTime'] > playing['currentTime'] + .5, (playing, ended)
        assert len(hashes) >= 5, \
            f'HTML playback advanced without enough changing video pixels: {len(hashes)} unique frames'
        assert any(value != initial['video_sha256'] for value in hashes), \
            'The displayed video rectangle never changed from its initial frame'
        report = dict(result='PASS', binary=identity, renderer=worker.renderer,
                      renderer_backend=worker.renderer_backend,
                      selected_audio_sink=os.environ.get('GENEZ_AUDIO_SINK', 'autoaudiosink'),
                      fixture=dict(codec='VP8', container='WebM', width=WIDTH,
                                   height=HEIGHT, frames=FRAMES, frame_rate=FRAME_RATE,
                                   bytes=len(encoded), sha256=hashlib.sha256(encoded).hexdigest()),
                      loaded=loaded, playing=playing, ended=ended,
                      rendered_rectangle=rectangle, capture_count=len(captures),
                      distinct_video_frames=len(hashes), video_frame_hashes=sorted(hashes),
                      scope='Real HTML video decoding/playback, native pointer and rendered RGBA; '
                            'no physical audio or hardware acceleration assertion')
        if arguments.output:
            arguments.output.write_text(json.dumps(report, indent=2, ensure_ascii=False) + '\n')
        print('Native HTML video: WebM/VP8 metadata, native pointer, play promise, '
              f'advancing playback, ended and {len(hashes)} changing rendered video frames: OK')
        print(json.dumps(dict(result='PASS', distinct_video_frames=len(hashes),
                              capture_count=len(captures), renderer=worker.renderer,
                              renderer_backend=worker.renderer_backend)))
    finally:
        worker.close()


if __name__ == '__main__':
    main()
