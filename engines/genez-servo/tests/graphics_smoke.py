#!/usr/bin/env python3
"""Exercise real RAF, CSS, Canvas2D, focus and pointer input with raw frames.

No HTTP server, DOM shim, animation polyfill or synthetic JavaScript click.
The native worker determines WebGL availability; this test reports it honestly.
"""
import argparse
import json
from pathlib import Path
import sys
import time

sys.dont_write_bytecode = True
from render_bench import Worker
from webgl_smoke import probe_webgl


DOCUMENT = '''<!doctype html><html><head><style>
html,body{margin:0;background:rgb(11,22,33);color:white}
button{position:absolute;left:20px;top:20px;width:160px;height:48px;z-index:10}
.box{position:absolute;left:20px;width:35px;height:35px;background:#fa9540}
#css{top:100px;animation:slide 450ms linear infinite alternate}
#wa{top:160px;background:#48e9c9}
canvas{position:absolute;left:20px;top:220px}
@keyframes slide{from{transform:translateX(0)}to{transform:translateX(220px)}}
</style></head><body><button id=button onclick="clicks++">Real pointer target</button>
<div id=css class=box></div><div id=wa class=box></div><canvas id=canvas width=40 height=40></canvas>
<script>
window.clicks=0;window.rafCount=0;window.stopRaf=false;
function tick(){rafCount++;if(!stopRaf)requestAnimationFrame(tick)}
requestAnimationFrame(tick);
window.webAnimation=typeof document.querySelector('#wa').animate==='function'
 ?document.querySelector('#wa').animate([{transform:'translateX(0)'},
 {transform:'translateX(200px)'}],{duration:700,iterations:Infinity,direction:'alternate'}):null;
window.canvasContext=document.querySelector('#canvas').getContext('2d');
canvasContext.fillStyle='rgb(16,32,48)';canvasContext.fillRect(0,0,40,40);
</script></body></html>'''


def evaluate(worker, source):
    identifier, _ = worker.send('evaluate', tab=1, script=source)
    event = worker.wait(lambda event: event['event'] == 'evaluation'
                        and event['id'] == identifier)[0]
    value = event['value']
    if 'String' in value:
        return json.loads(value['String'])
    return next(iter(value.values()))


def pump(worker, duration):
    captures = []
    deadline = time.monotonic() + duration
    while time.monotonic() < deadline:
        captures.append(worker.snapshot())
        time.sleep(.008)
    return captures


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--renderer', choices=('auto', 'software'), default='software')
    parser.add_argument('--require-webgl', action='store_true',
                        help='Require both WebGL versions to compile, draw and export correct pixels')
    arguments = parser.parse_args()
    worker = Worker(arguments.binary, 'raw', arguments.renderer)
    try:
        worker.send('open', tab=1, url='https://genez.local/welcome',
                    html=DOCUMENT, brokered=True, local=True, width=420, height=300)
        worker.wait(lambda event: event['event'] == 'frame' and event['tab'] == 1)
        for focused in (False, True):
            identifier, _ = worker.send('focus', tab=1, focused=focused)
            worker.wait(lambda event: event['event'] == 'accepted' and event['id'] == identifier)
            deadline = time.monotonic() + 2
            while evaluate(worker, 'document.hasFocus()') != focused:
                assert time.monotonic() < deadline, 'Native page focus did not follow the host'
                time.sleep(.01)
        captures = pump(worker, .35)
        initial = evaluate(worker, '''JSON.stringify({raf:rafCount,
            waapi:!!webAnimation,time:webAnimation?webAnimation.currentTime:null,
            css:getComputedStyle(document.querySelector('#css')).transform,
            transform:getComputedStyle(document.querySelector('#wa')).transform,
            pixel:Array.from(canvasContext.getImageData(0,0,1,1).data)})''')
        assert not initial['waapi'], 'Incomplete experimental WAAPI bindings must remain hidden'
        assert initial['pixel'] == [16, 32, 48, 255], initial
        captures.extend(pump(worker, .45))
        final = evaluate(worker, '''JSON.stringify({raf:rafCount,
            time:webAnimation?webAnimation.currentTime:null,clicks:clicks,
            css:getComputedStyle(document.querySelector('#css')).transform,
            transform:getComputedStyle(document.querySelector('#wa')).transform})''')
        assert final['raf'] >= initial['raf'] + 5, (initial, final)
        assert final['css'] != initial['css'], 'CSS animation failed to update computed transforms'
        hashes = {capture['payload_crc32'] for capture in captures}
        assert len(hashes) >= 3, 'Animation advanced in JS but produced no changing native pixels'

        rect = evaluate(worker, '''JSON.stringify((()=>{let r=document.querySelector('#button').getBoundingClientRect();
            return{x:r.x+r.width/2,y:r.y+r.height/2}})())''')
        for expected in range(1, 4):
            worker.send('pointer', tab=1, action='down', **rect)
            worker.send('pointer', tab=1, action='up', **rect)
            deadline = time.monotonic() + 3
            while evaluate(worker, 'clicks') != expected:
                assert time.monotonic() < deadline, 'Native pointer click lost during animation'
                worker.snapshot()
                time.sleep(.01)

        evaluate(worker, '''JSON.stringify((()=>{stopRaf=true;if(webAnimation)webAnimation.cancel();
            document.querySelector('#css').style.animation='none';return true})())''')
        pump(worker, .15)
        notifications = worker.frame_notifications
        time.sleep(.1)
        idle_notifications = worker.frame_notifications - notifications
        assert idle_notifications <= 2, 'Stopped animations continue flooding frame notifications'
        webgl_results = probe_webgl(worker, tab=2, require=arguments.require_webgl)
        webgl = {kind: result['available'] for kind, result in webgl_results.items()}
        unsupported = ['Web Animations API'] + [kind for kind, available in webgl.items()
                                               if not available]
        print(json.dumps(dict(result='PASS', renderer=worker.renderer,
                              renderer_backend=worker.renderer_backend,
                              raf_frames=final['raf'] - initial['raf'],
                              changing_frames=len(hashes), pointer_clicks=3,
                              focus_transitions=2,
                              unsupported_features=unsupported, webgl_probes=webgl_results,
                              idle_notifications=idle_notifications, **webgl)))
    finally:
        worker.close()


if __name__ == '__main__':
    main()
