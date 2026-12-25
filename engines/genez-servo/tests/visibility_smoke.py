#!/usr/bin/env python3
"""Exercise native visibility, animation throttling, timers and hidden captures.

Local HTML only; no JavaScript visibility override, timer shim, network or process
suspension. Hidden pages stay fully active. Timer throttling is measured on a
new interval created after visibilitychange, avoiding an already queued callback.
Open.visible=false requests an immediate transition after WebView creation; the
initial inline observation is recorded separately from settled native visibility.
"""
import argparse
import base64
import hashlib
import io
import json
import math
import os
from pathlib import Path
import struct
import sys
import time
import wave
import zlib

sys.dont_write_bytecode = True
from render_bench import Worker
from background_memory_smoke import trim
from media_smoke import wav_fixture


HTML = '''<!doctype html><meta charset=utf-8><style>
html,body{margin:0;background:#102030;overflow:hidden}
.tile{position:absolute;left:16px;width:32px;height:32px}
#start{position:absolute;left:260px;top:4px;width:56px;height:20px}
#raf{top:20px;background:#00ddff}#css{top:80px;background:#ff8030;
animation:slide 1s linear infinite alternate}
@keyframes slide{from{transform:translateX(0)}to{transform:translateX(200px)}}
</style><button id=start>Play</button><div id=raf class=tile></div><div id=css class=tile></div><script>
window.initialVisibility=document.visibilityState;window.initialHidden=document.hidden;
window.rafCount=0;window.timerCount=0;window.frameTimes=[];window.visibilityEvents=[];
window.hiddenTimerTimes=[];window.hiddenStarted=null;window.hiddenTimer=null;
window.mediaErrors=[];window.mediaStarts=0;window.playResolved=false;
window.audio=document.createElement('audio');audio.src=AUDIO_SOURCE;audio.volume=.02;
window.context=null;window.oscillator=null;
audio.onerror=()=>mediaErrors.push('HTML audio error '+audio.error.code);
document.getElementById('start').onclick=()=>{try{
 mediaStarts++;context=new AudioContext();oscillator=context.createOscillator();
 const gain=context.createGain();gain.gain.value=.01;
 oscillator.connect(gain);gain.connect(context.destination);oscillator.start();
 context.resume().catch(error=>mediaErrors.push(String(error)));
 audio.play().then(()=>playResolved=true).catch(error=>mediaErrors.push(String(error)));
}catch(error){mediaErrors.push(String(error))}};
function tick(t){rafCount++;frameTimes.push(t);if(frameTimes.length>256)frameTimes.shift();
 document.getElementById('raf').style.transform='translateX('+(rafCount%200)+'px)';
 requestAnimationFrame(tick)}requestAnimationFrame(tick);
setInterval(()=>timerCount++,20);
document.addEventListener('visibilitychange',()=>{
 visibilityEvents.push({state:document.visibilityState,hidden:document.hidden,at:performance.now()});
 if(hiddenTimer!==null){clearInterval(hiddenTimer);hiddenTimer=null}
 if(document.hidden){hiddenStarted=performance.now();hiddenTimerTimes=[];
  hiddenTimer=setInterval(()=>hiddenTimerTimes.push(performance.now()-hiddenStarted),20)}
});
function visibilityProbe(){return{initialVisibility,initialHidden,rafCount,timerCount,
 visibility:document.visibilityState,hidden:document.hidden,visibilityEvents,hiddenTimerTimes,
 frameTimes:frameTimes.slice(),css:getComputedStyle(document.getElementById('css')).transform,
 mediaErrors,mediaStarts,playResolved,audioTime:audio.currentTime,audioPaused:audio.paused,
 audioDuration:Number.isFinite(audio.duration)?audio.duration:null,
 contextTime:context?context.currentTime:null,contextState:context?context.state:null}}
</script>'''

INITIAL_HTML = '''<!doctype html><meta charset=utf-8><script>
window.initialVisibility=document.visibilityState;window.initialHidden=document.hidden;
window.rafCount=0;function tick(){rafCount++;requestAnimationFrame(tick)}
requestAnimationFrame(tick);
function visibilityProbe(){return{initialVisibility,initialHidden,rafCount,
 visibility:document.visibilityState,hidden:document.hidden}}
</script>'''

STATIC_HTML = '''<!doctype html><meta charset=utf-8>
<style>html,body{margin:0;background:#223344}</style><p>Static hidden export</p>'''


class VisibilityWorker(Worker):
    def __init__(self, *arguments):
        self.ready = {}
        super().__init__(*arguments)

    def wait(self, predicate, timeout=30):
        def observed(event):
            if event['event'] == 'ready':
                self.ready = event
            return predicate(event)
        return super().wait(observed, timeout)


def audio_source():
    # Keep the existing two-second PCM sample values and format, with enough
    # duration to remain playing throughout hide/show without needing a replay.
    with wave.open(io.BytesIO(base64.b64decode(wav_fixture())), 'rb') as original:
        parameters = original.getparams()
        samples = original.readframes(original.getnframes())
    output = io.BytesIO()
    with wave.open(output, 'wb') as combined:
        combined.setparams(parameters)
        combined.writeframes(samples * 2)
    return 'data:audio/wav;base64,' + base64.b64encode(output.getvalue()).decode('ascii')


def evaluate(worker, source, tab=1):
    identifier, _ = worker.send('evaluate', tab=tab, script=source)
    value = worker.wait(lambda event: event['event'] == 'evaluation'
                        and event['id'] == identifier)[0]['value']
    return json.loads(value['String']) if 'String' in value else next(iter(value.values()))


def state(worker, tab=1):
    return evaluate(worker, 'JSON.stringify(visibilityProbe())', tab)


def until(worker, predicate, tab=1, timeout=5):
    deadline = time.monotonic() + timeout
    while True:
        current = state(worker, tab)
        if predicate(current):
            return current
        assert time.monotonic() < deadline, current
        time.sleep(.01)


def set_visible(worker, visible, tab=1):
    identifier, _ = worker.send('visibility', tab=tab, visible=visible)
    worker.wait(lambda event: event['event'] == 'accepted' and event['id'] == identifier)
    return until(worker, lambda current: current['hidden'] != visible
                 and current['visibility'] == ('visible' if visible else 'hidden'), tab)


def open_document(worker, tab, html, visible=None):
    # Supplied Standard HTML permits the data: WAV used by the media probe.
    # Built-in local=True intentionally denies every subresource, including it.
    fields = dict(tab=tab, url='https://visibility-smoke.test/', html=html,
                  width=320, height=160)
    if visible is not None:
        fields['visible'] = visible
    worker.send('open', **fields)
    worker.wait(lambda event: event['event'] == 'load' and event.get('tab') == tab
                and event['status'] == 'Complete')


def close_document(worker, tab):
    worker.send('close', tab=tab)
    worker.wait(lambda event: event['event'] == 'closed' and event['tab'] == tab)


def capture(worker, tab=1):
    identifier, _ = worker.send('snapshot_raw', tab=tab)
    event = worker.wait(lambda event: event['event'] == 'frame_raw'
                        and event['id'] == identifier)[0]
    assert (event['width'], event['height']) == (320, 160), event.keys()
    pixels = event['_rgba_bytes']
    regions = {}
    for name, y in [('raf', 20), ('css', 80)]:
        checksum = 0
        for row in range(y, y + 32):
            offset = (row * 320 + 16) * 4
            checksum = zlib.crc32(memoryview(pixels)[offset:offset + 240 * 4], checksum)
        regions[name] = f'{checksum:08x}'
    return dict(regions=regions, frame_crc32=f'{zlib.crc32(pixels):08x}')


def captures(worker, count=6, tab=1):
    samples = []
    for _ in range(count):
        samples.append(capture(worker, tab))
        time.sleep(.04)
    return samples


def screenshot(worker, tab, live):
    identifier, _ = worker.send('screenshot', tab=tab, live=live)
    event = worker.wait(lambda event: event['event'] == 'screenshot'
                        and event['id'] == identifier, timeout=8)[0]
    png = base64.b64decode(event['png_base64'], validate=True)
    assert png.startswith(b'\x89PNG\r\n\x1a\n'), 'Invalid native PNG export'
    assert struct.unpack('>II', png[16:24]) == (320, 160), 'Wrong hidden export dimensions'
    return dict(width=event['width'], height=event['height'], bytes=len(png), live=live,
                sha256=hashlib.sha256(png).hexdigest())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--renderer', choices=('auto', 'software'), default='software')
    parser.add_argument('--initial-hidden-samples', type=int, default=100)
    parser.add_argument('--output', type=Path)
    arguments = parser.parse_args()
    if os.environ.get('GENEZ_AUDIO_SINK') != 'fakesink':
        parser.error('Set GENEZ_AUDIO_SINK=fakesink explicitly for this test')
    if not 1 <= arguments.initial_hidden_samples <= 100:
        parser.error('--initial-hidden-samples must be between 1 and 100')
    binary = arguments.binary.resolve()
    document = HTML.replace('AUDIO_SOURCE', json.dumps(audio_source()))
    worker = VisibilityWorker(binary, 'raw', arguments.renderer)
    report = dict(binary=str(binary), binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                  renderer=worker.renderer, renderer_backend=worker.renderer_backend,
                  fixture_sha256=hashlib.sha256(document.encode()).hexdigest(),
                  network_allowed=False, media_playback_exercised=True,
                  selected_audio_sink='fakesink', physical_audibility_verified=False)
    try:
        assert worker.ready.get('visibility_events'), 'Native visibility capability absent'
        open_document(worker, 1, document)
        visible = until(worker, lambda current: current['rafCount'] >= 3)
        assert visible['initialVisibility'] == 'visible' and not visible['initialHidden'], visible
        initial = captures(worker)
        for kind in ('raf', 'css'):
            assert len({sample['regions'][kind] for sample in initial}) >= 3, (kind, initial)
        events = len(state(worker)['visibilityEvents'])
        set_visible(worker, True)
        set_visible(worker, True)
        assert len(state(worker)['visibilityEvents']) == events, 'Duplicate visible event'
        until(worker, lambda current: current['audioDuration'] is not None)
        for action in ('down', 'up'):
            worker.send('pointer', tab=1, action=action, x=288, y=14)
        media_started = until(worker, lambda current: current['playResolved']
                              and current['audioTime'] > .05 and current['contextTime'] > .05)
        assert not media_started['mediaErrors'] and media_started['mediaStarts'] == 1, media_started
        set_visible(worker, False)
        set_visible(worker, False)
        time.sleep(.08)
        hidden = state(worker)
        assert worker.ready.get('trim_hidden') and not trim(worker), 'Active media accepted eviction'
        assert len(hidden['visibilityEvents']) == events + 1, hidden
        hidden_frames = captures(worker, count=3)
        assert len({sample['frame_crc32'] for sample in hidden_frames[-2:]}) == 1, hidden_frames
        hidden_png = screenshot(worker, 1, live=True)
        time.sleep(1.2)
        hidden_media = state(worker)
        assert not hidden_media['mediaErrors'] and not hidden_media['audioPaused'] \
            and hidden_media['contextState'] == 'running', hidden_media
        assert hidden_media['audioTime'] > media_started['audioTime'] + .8 \
            and hidden_media['contextTime'] > media_started['contextTime'] + .8, hidden_media
        hidden_final = until(worker, lambda current: len(current['hiddenTimerTimes']) >= 2,
                             timeout=4)
        assert hidden_final['rafCount'] == hidden['rafCount'], (hidden, hidden_final)
        assert hidden_final['timerCount'] > hidden['timerCount'], 'Background timers stopped'
        times = hidden_final['hiddenTimerTimes']
        assert times[0] >= 900 and all(second - first >= 900
                                     for first, second in zip(times, times[1:])), times
        assert len(hidden_final['visibilityEvents']) == events + 1, hidden_final
        resumed_started = time.monotonic()
        set_visible(worker, True)
        resumed = captures(worker)
        resumed_final = state(worker)
        resumed_elapsed = time.monotonic() - resumed_started
        resumed_callbacks = resumed_final['rafCount'] - hidden_final['rafCount']
        hz = worker.ready.get('refresh_rate_hz', 60)
        assert 3 <= resumed_callbacks <= math.ceil(hz * resumed_elapsed * 1.6) + 4, resumed_callbacks
        for kind in ('raf', 'css'):
            assert len({sample['regions'][kind] for sample in resumed}) >= 3, (kind, resumed)
        assert all(second > first for first, second in zip(resumed_final['frameTimes'],
                                                         resumed_final['frameTimes'][1:])), resumed_final
        assert len(resumed_final['visibilityEvents']) == events + 2, resumed_final
        assert resumed_final['mediaStarts'] == 1 and not resumed_final['audioPaused'] \
            and resumed_final['contextState'] == 'running', resumed_final
        assert resumed_final['audioTime'] > hidden_media['audioTime'] \
            and resumed_final['contextTime'] > hidden_media['contextTime'], resumed_final
        report.update(visible=visible, hidden=hidden, hidden_final=hidden_final,
                      hidden_raw=hidden_frames, hidden_png=hidden_png,
                      resumed_callbacks=resumed_callbacks, resumed_seconds=resumed_elapsed,
                      resumed=resumed_final, media_started=media_started, hidden_media=hidden_media)
        evaluate(worker, 'audio.pause();oscillator.stop();context.close();true')
        until(worker, lambda current: current['contextState'] == 'closed')
        # Capture an inline observation on repeated initial background opens.
        # hide() follows upstream creation, so this records a race rather than
        # asserting an unsupported creation-atomic visibility guarantee.
        initial_observations = []
        for index in range(arguments.initial_hidden_samples):
            tab = index + 2
            open_document(worker, tab, INITIAL_HTML, visible=False)
            current = until(worker, lambda value: value['hidden'], tab)
            initial_observations.append(current)
            close_document(worker, tab)
        report['initial_hidden'] = dict(
            samples=len(initial_observations),
            inline_hidden=sum(current['initialHidden'] for current in initial_observations),
            inline_visible=sum(not current['initialHidden'] for current in initial_observations),
            creation_atomic_guaranteed=False, observations=initial_observations)
        tab = arguments.initial_hidden_samples + 2
        open_document(worker, tab, STATIC_HTML, visible=False)
        deadline = time.monotonic() + 5
        while not evaluate(worker, 'document.hidden', tab):
            assert time.monotonic() < deadline, 'Static export page is not hidden'
            time.sleep(.01)
        report['stable_hidden_png'] = screenshot(worker, tab, live=False)
        assert evaluate(worker, 'document.hidden', tab), 'PNG export revealed a hidden page'
        close_document(worker, tab)
        report['result'] = 'PASS'
    except BaseException as error:
        report.update(result='FAIL', error=str(error))
        raise
    finally:
        if arguments.output:
            arguments.output.parent.mkdir(parents=True, exist_ok=True)
            arguments.output.write_text(json.dumps(report, indent=2) + '\n')
        print(json.dumps(dict(result=report.get('result', 'FAIL'),
                              binary_sha256=report['binary_sha256'],
                              hidden_raf_callbacks=(report['hidden_final']['rafCount']
                                                    - report['hidden']['rafCount'])
                              if 'hidden_final' in report else None,
                              resumed_callbacks=report.get('resumed_callbacks'),
                              initial_hidden=report.get('initial_hidden', {}).get('inline_hidden'),
                              initial_samples=report.get('initial_hidden', {}).get('samples'))))
        worker.close()


if __name__ == '__main__':
    main()
