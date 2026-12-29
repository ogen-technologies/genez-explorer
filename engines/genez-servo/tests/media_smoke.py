#!/usr/bin/env python3
"""Exercise genuine HTML audio and Web Audio in the native Servo worker.

Requires a real multimedia backend and a working Linux audio session. This test
does not replace any DOM API, synthesize player events, or redirect playback to a
fake sink. A successful analyser proves nonzero rendered PCM; it cannot prove a
human heard the selected output device.
"""
import argparse
import base64
import hashlib
import io
import json
import math
import os
from pathlib import Path
import queue
import struct
import subprocess
import threading
import time
import wave


def wav_fixture():
    """A quiet two-second, mono 440 Hz PCM wave, with no external downloads."""
    samples = bytearray()
    sample_rate = 48_000
    for index in range(sample_rate * 2):
        samples.extend(struct.pack('<h', round(700 * math.sin(2 * math.pi * 440 * index / sample_rate))))
    stream = io.BytesIO()
    with wave.open(stream, 'wb') as output:
        output.setnchannels(1)
        output.setsampwidth(2)
        output.setframerate(sample_rate)
        output.writeframes(samples)
    return base64.b64encode(stream.getvalue()).decode('ascii')


class Worker:
    def __init__(self, binary):
        environment = dict(os.environ)
        environment.pop('GENEZ_SERVO_SETTINGS', None)
        self.process = subprocess.Popen([binary, '--broker-worker'], stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, text=True, env=environment)
        self.events = queue.Queue()
        self.seen = []
        self.identifier = 0

        def read():
            for line in self.process.stdout:
                try:
                    self.events.put(json.loads(line))
                except ValueError:
                    self.events.put(dict(event='invalid_json', line=line[:160]))
            self.events.put(dict(event='eof'))

        threading.Thread(target=read, daemon=True).start()
        try:
            self.ready = self.wait(lambda event: event['event'] == 'ready')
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
                raise TimeoutError(repr(self.seen[-12:])) from error
            self.seen.append(event)
            assert event['event'] not in ('error', 'eof', 'invalid_json', 'resource_request'), event
            if predicate(event):
                return event
        raise TimeoutError(repr(self.seen[-12:]))

    def evaluate(self, code):
        identifier = self.send('evaluate', tab=1, script=code)
        return self.wait(lambda event: event['event'] == 'evaluation' and event['id'] == identifier)['value']

    def state(self):
        return json.loads(self.evaluate('JSON.stringify(mediaState())')['String'])

    def until(self, predicate, timeout=10):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            state = self.state()
            assert not state['errors'], state
            if predicate(state):
                return state
            time.sleep(.025)
        raise AssertionError(state)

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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary')
    parser.add_argument('--output', help='Optional JSON validation report')
    arguments = parser.parse_args()
    worker = Worker(arguments.binary)
    try:
        source = 'data:audio/wav;base64,' + wav_fixture()
        html = '''<!doctype html><meta charset=utf-8><title>Native audio validation</title>
          <button id=start style="position:absolute;left:20px;top:20px;width:160px;height:64px">Play</button>
          <audio id=audio preload=auto></audio><script>
          window.errors=[];window.playing=false;window.finished=false;window.seeked=false;
          window.context=null;window.analyser=null;window.oscillator=null;window.closeResolved=false;
          window.replayOnEnded=false;window.replayAttempted=false;window.replayResolved=false;window.firstEnded=null;
          const audio=document.querySelector('#audio');audio.volume=.2;
          audio.onended=()=>{finished=true;
            if(!firstEnded)firstEnded={time:audio.currentTime,paused:audio.paused,ended:audio.ended};
            if(replayOnEnded&&!replayAttempted){replayAttempted=true;
              audio.play().then(()=>{replayResolved=true}).catch(error=>errors.push(String(error)));}};
          audio.onseeked=()=>{seeked=true};
          audio.onerror=()=>errors.push('HTML audio error '+audio.error.code);
          audio.src=SOURCE;
          function mediaState(){
            let peak=0;
            if(analyser){const samples=new Float32Array(analyser.fftSize);
              analyser.getFloatTimeDomainData(samples);
              for(const value of samples)peak=Math.max(peak,Math.abs(value));}
            return {errors,playing,finished,seeked,paused:audio.paused,ended:audio.ended,
              replayAttempted,replayResolved,firstEnded,
              currentTime:audio.currentTime,duration:Number.isFinite(audio.duration)?audio.duration:null,
              readyState:audio.readyState,wav:audio.canPlayType('audio/wav'),
              unknownCodec:audio.canPlayType('video/webm; codecs="genez-unknown"'),
              vp8:audio.canPlayType('video/webm; codecs="vp8"'),
              h264:audio.canPlayType('video/mp4; codecs="avc1.42e01e,mp4a.40.2"'),
              mediaSource:typeof MediaSource,sourceBuffer:typeof SourceBuffer,
              contextState:context?context.state:null,contextTime:context?context.currentTime:0,
              sampleRate:context?context.sampleRate:0,closeResolved,peak};
          }
          document.querySelector('#start').onclick=()=>{
            try{
              context=new AudioContext({latencyHint:'interactive',sampleRate:48000});
              analyser=context.createAnalyser();analyser.fftSize=256;
              oscillator=context.createOscillator();oscillator.frequency.value=660;
              const gain=context.createGain();gain.gain.value=.015;
              oscillator.connect(gain);gain.connect(analyser);analyser.connect(context.destination);
              oscillator.start();context.resume().catch(error=>errors.push(String(error)));
              audio.play().then(()=>{playing=true}).catch(error=>errors.push(String(error)));
            }catch(error){errors.push(String(error));}
          };
          </script>'''.replace('SOURCE', json.dumps(source))
        worker.send('open', tab=1, url='https://media.test/', html=html, resources=[], width=640, height=480)
        worker.wait(lambda event: event['event'] == 'load' and event.get('status') == 'Complete')
        loaded = worker.until(lambda state: state['duration'] is not None and state['readyState'] >= 2)
        assert loaded['wav'] in ('maybe', 'probably'), loaded
        assert loaded['unknownCodec'] == '', loaded
        assert abs(loaded['duration'] - 2) < .02, loaded
        worker.send('pointer', tab=1, x=60, y=45, action='down')
        worker.send('pointer', tab=1, x=60, y=45, action='up')
        playing = worker.until(lambda state: state['playing'] and state['currentTime'] > .12
                               and state['contextTime'] > .12 and state['peak'] > .001)
        assert playing['contextState'] == 'running' and playing['sampleRate'] == 48_000, playing
        worker.evaluate('audio.play().catch(error=>errors.push(String(error)));true')
        playing_again = worker.until(lambda state: not state['paused']
                                     and state['currentTime'] > playing['currentTime'] + .15)
        worker.evaluate('audio.pause();true')
        paused = worker.until(lambda state: state['paused'])
        time.sleep(.12)
        still_paused = worker.state()
        assert abs(still_paused['currentTime'] - paused['currentTime']) < .03, still_paused
        worker.evaluate('window.seeked=false;audio.currentTime=1.5;true')
        seeked = worker.until(lambda state: state['seeked'] and abs(state['currentTime'] - 1.5) < .08)
        worker.evaluate("window.replayOnEnded=true;audio.play().catch(error=>errors.push(String(error)));true")
        ended = worker.until(lambda state: state['finished'])
        assert ended['firstEnded']['paused'] and ended['firstEnded']['ended'] \
            and ended['firstEnded']['time'] >= 1.95, ended
        replay = worker.until(lambda state: state['replayResolved'] and not state['ended']
                              and not state['paused'] and .08 < state['currentTime'] < 1)
        worker.evaluate('audio.pause();true')
        replay_paused = worker.until(lambda state: state['paused'])
        finite_close_clock = worker.evaluate("oscillator.stop();context.close().then(()=>{closeResolved=true})"
                                             ".catch(error=>errors.push(String(error)));Number.isFinite(context.currentTime)")
        assert finite_close_clock.get('Boolean') is True, finite_close_clock
        closed = worker.until(lambda state: state['contextState'] == 'closed' and state['closeResolved'])
        assert math.isfinite(closed['contextTime']) and closed['contextTime'] >= playing['contextTime'], closed
        time.sleep(.12)
        closed_after_wait = worker.state()
        assert closed_after_wait['contextTime'] == closed['contextTime'], (closed, closed_after_wait)
        report = dict(result='PASS', binary_sha256=hashlib.sha256(Path(arguments.binary).read_bytes()).hexdigest(),
                      selected_audio_sink=os.environ.get('GENEZ_AUDIO_SINK', 'autoaudiosink'),
                      ready=worker.ready, loaded=loaded, playing=playing, playing_again=playing_again, paused=paused,
                      media_status=[event for event in worker.seen if event['event'] == 'media_status'],
                      seeked=seeked, ended=ended, replay=replay, replay_paused=replay_paused, closed=closed,
                      scope='Real HTML WAV playback and Web Audio nonzero PCM; no physical audibility assertion')
        if arguments.output:
            with open(arguments.output, 'w', encoding='utf-8') as output:
                json.dump(report, output, indent=2, ensure_ascii=False)
                output.write('\n')
        print('Native media: WAV decoding, duration, user click, play promise, repeated play without interruption, advancing playback, pause, '
              'seek, ended, immediate replay from onended, Web Audio oscillator/gain/analyser/destination, nonzero PCM, advancing '
              'audio clock and clean close: OK')
    finally:
        worker.close()


if __name__ == '__main__':
    main()
