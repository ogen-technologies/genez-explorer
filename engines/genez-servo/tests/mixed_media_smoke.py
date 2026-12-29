#!/usr/bin/env python3
"""Validate real mixed audio/video playback through native Servo and GStreamer.

A short VP8/Vorbis WebM is generated locally, loaded from a data URL and played
with real pointer input. Both DOM tracks, playback progression, EOS and changing
exported video pixels must work. Set GENEZ_AUDIO_SINK=fakesink explicitly; this
test establishes neither physical audibility nor hardware GPU acceleration.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import video_smoke as video


class MixedWorker(video.Worker):
    def __init__(self, *arguments):
        self.media_status = []
        super().__init__(*arguments)

    def wait(self, predicate, timeout=30):
        def observed(event):
            if event['event'] == 'media_status':
                self.media_status.append(event)
            return predicate(event)
        return super().wait(observed, timeout)


def mixed_fixture():
    """Generate two seconds of moving VP8 video and a quiet mono Vorbis tone."""
    with tempfile.TemporaryDirectory(prefix='genez-mixed-fixture-') as temporary:
        output = Path(temporary) / 'moving-ball-and-tone.webm'
        command = [
            'gst-launch-1.0', '-q', 'webmmux', 'name=mux', '!', 'filesink',
            f'location={output}',
            'videotestsrc', 'num-buffers=24', 'pattern=ball',
            'foreground-color=0xfff02060', 'background-color=0xff102030', '!',
            'video/x-raw,width=160,height=96,framerate=12/1', '!', 'vp8enc',
            'deadline=1', 'keyframe-max-dist=12', '!', 'queue', '!', 'mux.',
            'audiotestsrc', 'num-buffers=100', 'samplesperbuffer=960',
            'wave=sine', 'freq=440', 'volume=0.02', '!',
            'audio/x-raw,rate=48000,channels=1', '!', 'audioconvert', '!',
            'vorbisenc', '!', 'queue', '!', 'mux.',
        ]
        try:
            result = subprocess.run(command, capture_output=True, timeout=20)
        except FileNotFoundError as error:
            raise RuntimeError('Mixed media fixture requires installed gst-launch-1.0') from error
        if result.returncode:
            raise RuntimeError('Local mixed VP8/Vorbis encoding failed: '
                               + result.stderr.decode('utf-8', errors='replace'))
        encoded = output.read_bytes()
    assert encoded.startswith(b'\x1a\x45\xdf\xa3') and len(encoded) > 200, \
        'GStreamer did not produce a mixed WebM fixture'
    return encoded


def probe(binary, renderer, encoded, output):
    html = video.document(encoded).replace(
        'readyState:video.readyState,',
        'readyState:video.readyState,audioTracks:video.audioTracks?video.audioTracks.length:null,'
        'videoTracks:video.videoTracks?video.videoTracks.length:null,')
    with binary.open('rb') as executable:
        binary_sha256 = hashlib.file_digest(executable, 'sha256').hexdigest()
    worker = MixedWorker(binary, 'raw', renderer)
    report = dict(
        binary=str(binary), binary_sha256=binary_sha256,
        renderer=worker.renderer, renderer_backend=worker.renderer_backend,
        selected_audio_sink='fakesink',
        fixture=dict(container='WebM', video_codec='VP8', audio_codec='Vorbis',
                     width=160, height=96, duration_seconds=2, sample_rate=48000,
                     channels=1, bytes=len(encoded),
                     sha256=hashlib.sha256(encoded).hexdigest()),
        network_allowed=False, physical_audibility_verified=False,
        scope='Real mixed audio/video tracks, native playback and exported video pixels; '
              'no physical audibility or hardware acceleration assertion')
    try:
        worker.send('open', tab=1, url='https://video-smoke.test/', html=html,
                    width=400, height=320)
        worker.wait(lambda event: event['event'] == 'frame' and event['tab'] == 1)
        loaded = video.until(worker, lambda state: state['width'] == 160
                             and state['height'] == 96 and state['readyState'] >= 2)
        report['loaded'] = loaded
        assert loaded['audioTracks'] == 1 and loaded['videoTracks'] == 1, loaded
        assert loaded['duration'] is not None and abs(loaded['duration'] - 2) < .1, loaded
        rectangle = video.evaluate(worker, '''JSON.stringify((()=>{
          const r=video.getBoundingClientRect();
          return{x:r.x,y:r.y,width:r.width,height:r.height};})())''')
        initial = video.video_capture(worker, rectangle)
        target = video.evaluate(worker, '''JSON.stringify((()=>{
          const r=document.querySelector('#start').getBoundingClientRect();
          return{x:r.x+r.width/2,y:r.y+r.height/2};})())''')
        worker.send('pointer', tab=1, action='down', **target)
        worker.send('pointer', tab=1, action='up', **target)
        playing = video.until(worker, lambda state: state['pointerClicks'] == 1
                              and state['playResolved'] and state['currentTime'] > .08)
        report['playing'] = playing
        captures = []
        states = []
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            captures.append(video.video_capture(worker, rectangle))
            current = video.state(worker)
            states.append(current)
            assert not current['errors'], current
            if current['finished'] and current['ended'] and current['paused']:
                break
            time.sleep(.035)
        ended = states[-1]
        hashes = {capture['video_sha256'] for capture in captures}
        report.update(ended=ended, capture_count=len(captures),
                      distinct_video_frames=len(hashes),
                      video_frame_hashes=sorted(hashes), media_status=worker.media_status)
        assert ended['finished'] and ended['ended'] and ended['paused'], report
        assert ended['currentTime'] >= loaded['duration'] - .1 \
            and ended['currentTime'] > playing['currentTime'] + .5, report
        assert len(hashes) >= 5 \
            and any(value != initial['video_sha256'] for value in hashes), report
        assert any(event.get('kind') == 'audio-output' and event.get('factory') == 'fakesink'
                   for event in worker.media_status), worker.media_status
        report['result'] = 'PASS'
        return report
    except BaseException as error:
        report.update(result='FAIL', error=str(error), media_status=worker.media_status)
        try:
            report['last_state'] = video.state(worker)
        except BaseException as state_error:
            report['state_error'] = str(state_error)
        raise
    finally:
        if output:
            output.parent.mkdir(parents=True, exist_ok=True)
            output.write_text(json.dumps(report, indent=2) + '\n')
        print(json.dumps(dict(result=report.get('result', 'FAIL'),
                              binary_sha256=binary_sha256,
                              loaded=report.get('loaded'), ended=report.get('ended'),
                              distinct_video_frames=report.get('distinct_video_frames'),
                              media_status=report.get('media_status'))))
        worker.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--renderer', choices=('auto', 'software'), default='software')
    parser.add_argument('--output', type=Path, help='Optional JSON validation report')
    arguments = parser.parse_args()
    if os.environ.get('GENEZ_AUDIO_SINK') != 'fakesink':
        parser.error('Set GENEZ_AUDIO_SINK=fakesink explicitly for this test')
    probe(arguments.binary.resolve(), arguments.renderer, mixed_fixture(), arguments.output)


if __name__ == '__main__':
    main()
