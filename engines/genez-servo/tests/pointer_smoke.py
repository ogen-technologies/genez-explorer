#!/usr/bin/env python3
"""Native CSS cursors, mouse buttons/modifiers, capture and keyboard events.

Uses the real Servo worker with a local document, no server or JS event shim.
Capture outside an element is checked inside the viewport: Servo 0.7 drops
hit-test-less input before script, so outside-viewport capture is not claimed.
"""
import argparse
import json
from pathlib import Path
import sys
import time

sys.dont_write_bytecode = True
from render_bench import Worker


DOCUMENT = '''<!doctype html><meta charset=utf-8><title>Pointer integration</title>
<style>html,body{margin:0;width:100%;height:100%;background:#182028;color:white}
#zone{position:absolute;left:0;top:0;width:400px;height:200px}
#target{position:absolute;left:20px;top:20px;width:200px;height:160px;
 background:#24605c;cursor:pointer;user-select:none}
#sibling{position:absolute;left:250px;top:20px;width:100px;height:100px;
 background:#30475d}
#edit{position:absolute;left:20px;top:220px;width:200px;height:30px}</style>
<div id=zone><div id=target>Real pointer target</div>
<div id=sibling>Adjacent target</div></div><input id=edit>
<script>
window.rows=[];window.captureEnabled=false;
const target=document.getElementById('target');
function log(e){rows.push({type:e.type,button:e.button,buttons:e.buttons,
 x:e.clientX,y:e.clientY,ctrl:e.ctrlKey,shift:e.shiftKey,alt:e.altKey,meta:e.metaKey,
 id:e.target.id,listener:e.currentTarget.id,key:e.key,repeat:e.repeat});
 if(rows.length>128)rows.shift()}
for(const kind of ['mousedown','mouseup','pointerdown','pointerup','pointermove',
 'gotpointercapture','lostpointercapture','mouseenter','pointerenter',
 'mouseleave','pointerleave','contextmenu'])
 target.addEventListener(kind,log);
for(const element of [document.getElementById('zone'),document.getElementById('sibling')])
 for(const kind of ['mouseenter','pointerenter','mouseleave','pointerleave'])
  element.addEventListener(kind,log);
target.addEventListener('contextmenu',e=>e.preventDefault());
target.addEventListener('pointerdown',e=>{
 if(captureEnabled&&e.button===0)target.setPointerCapture(e.pointerId)
});
document.addEventListener('keydown',log);document.addEventListener('keyup',log);
</script>'''


class PointerWorker(Worker):
    def __init__(self, *args):
        self.cursor = None
        self.ready = {}
        super().__init__(*args)

    def wait(self, predicate, timeout=30):
        def observed(event):
            if event['event'] == 'cursor':
                self.cursor = event['cursor']
            elif event['event'] == 'ready':
                self.ready = event
            return predicate(event)
        return super().wait(observed, timeout)


def evaluate(worker, source):
    identifier, _ = worker.send('evaluate', tab=1, script=source)
    result = worker.wait(lambda event: event['event'] == 'evaluation'
                         and event['id'] == identifier)[0]['value']
    if 'String' in result:
        return json.loads(result['String'])
    return next(iter(result.values()))


def until(worker, source, expected=True, timeout=3):
    deadline = time.monotonic() + timeout
    while True:
        actual = evaluate(worker, source)
        if actual == expected:
            return actual
        assert time.monotonic() < deadline, (source, expected, actual)
        time.sleep(.004)


def pointer(worker, action, x=60, y=60, button='primary', modifiers=None):
    identifier, _ = worker.send('pointer', tab=1, action=action, x=x, y=y,
                                button=button, modifiers=modifiers or {})
    worker.wait(lambda event: event['event'] == 'accepted' and event['id'] == identifier)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--renderer', choices=('auto', 'software'), default='software')
    arguments = parser.parse_args()
    worker = PointerWorker(arguments.binary, 'raw', arguments.renderer)
    try:
        assert worker.ready.get('advanced_input'), 'Rebuild Servo: advanced_input is absent'
        assert worker.ready.get('cursor_events'), 'Rebuild Servo: cursor_events is absent'
        worker.send('open', tab=1, url='https://genez.local/welcome', html=DOCUMENT,
                    brokered=True, local=True, width=400, height=300)
        worker.wait(lambda event: event['event'] == 'frame' and event['tab'] == 1)
        until(worker, "document.readyState==='complete' && typeof window.rows==='object'"
              " && document.getElementById('target')!==null")
        worker.snapshot()

        pointer(worker, 'move')
        for kind in ('mouseenter', 'pointerenter'):
            for element in ('target', 'zone'):
                until(worker, "rows.some(e=>e.type===" + json.dumps(kind)
                      + "&&e.id===" + json.dumps(element) + ")")

        # Adjacent elements share a hovered parent: only their own boundary
        # events fire. The common ancestor must not be entered or left again.
        evaluate(worker, 'JSON.stringify((()=>{rows=[];return true})())')
        pointer(worker, 'move', 280, 60)
        for kind in ('mouseleave', 'pointerleave'):
            until(worker, "rows.some(e=>e.type===" + json.dumps(kind)
                  + "&&e.id==='target')")
        for kind in ('mouseenter', 'pointerenter'):
            until(worker, "rows.some(e=>e.type===" + json.dumps(kind)
                  + "&&e.id==='sibling')")
        assert evaluate(worker, "rows.every(e=>e.listener!=='zone')"), evaluate(
            worker, 'JSON.stringify(rows)')

        cursors = ('pointer', 'text', 'ew-resize', 'grab', 'grabbing', 'none',
                   'crosshair', 'default')
        for cursor in cursors:
            pointer(worker, 'move', 380, 280)
            evaluate(worker, "JSON.stringify((()=>{target.style.cursor="
                     + json.dumps(cursor) + ";return true})())")
            worker.snapshot()
            pointer(worker, 'move')
            deadline = time.monotonic() + 3
            while worker.cursor != cursor:
                evaluate(worker, 'true')
                assert time.monotonic() < deadline, (cursor, worker.cursor)
                time.sleep(.004)

        modifiers = dict(ctrl=True, shift=True, alt=True, meta=True)
        buttons = (('primary', 0, 1), ('middle', 1, 4), ('secondary', 2, 2),
                   ('back', 3, 8), ('forward', 4, 16))
        for button, dom_button, dom_buttons in buttons:
            evaluate(worker, 'JSON.stringify((()=>{rows=[];return true})())')
            pointer(worker, 'down', button=button, modifiers=modifiers)
            until(worker, "rows.some(e=>e.type==='mousedown')")
            down = evaluate(worker, "JSON.stringify(rows.find(e=>e.type==='mousedown'))")
            assert down['button'] == dom_button and down['buttons'] == dom_buttons, down
            assert all(down[field] for field in ('ctrl', 'shift', 'alt', 'meta')), down
            pointer(worker, 'up', button=button, modifiers=modifiers)
            until(worker, "rows.some(e=>e.type==='mouseup'&&e.buttons===0)")
            if button == 'secondary':
                until(worker, "rows.some(e=>e.type==='contextmenu')")

        evaluate(worker, 'JSON.stringify((()=>{rows=[];captureEnabled=true;return true})())')
        pointer(worker, 'down')
        until(worker, "rows.some(e=>e.type==='pointerdown')")
        pointer(worker, 'move', 300, 200)
        until(worker, "rows.some(e=>e.type==='pointermove'&&e.x===300&&e.y===200&&e.id==='target')")
        pointer(worker, 'up', 300, 200)
        until(worker, "rows.some(e=>e.type==='pointerup'&&e.x===300&&e.y===200&&e.id==='target')")
        until(worker, "rows.some(e=>e.type==='lostpointercapture')")
        evaluate(worker, 'JSON.stringify((()=>{captureEnabled=false;rows=[];return true})())')
        pointer(worker, 'move')
        identifier, _ = worker.send('pointer_leave', tab=1)
        worker.wait(lambda event: event['event'] == 'accepted' and event['id'] == identifier)
        for kind in ('mouseleave', 'pointerleave'):
            for element in ('target', 'zone'):
                until(worker, "rows.some(e=>e.type===" + json.dumps(kind)
                      + "&&e.id===" + json.dumps(element) + ")")

        pointer(worker, 'down', 60, 235)
        pointer(worker, 'up', 60, 235)
        until(worker, "document.activeElement.id==='edit'")
        for down in (True, False):
            identifier, _ = worker.send('key', tab=1, key='é', down=down,
                                        repeat=False, modifiers={})
            worker.wait(lambda event: event['event'] == 'accepted' and event['id'] == identifier)
        until(worker, "JSON.stringify(document.getElementById('edit').value)", 'é')
        until(worker, "rows.some(e=>e.type==='keyup'&&e.key==='é')")
        identifier, _ = worker.send('focus', tab=1, focused=False)
        worker.wait(lambda event: event['event'] == 'accepted' and event['id'] == identifier)
        until(worker, 'document.hasFocus()', False)
        print(json.dumps(dict(result='PASS', renderer=worker.renderer,
                              cursor_keywords=list(cursors), mouse_buttons=len(buttons),
                              modifier_fields=['ctrl', 'shift', 'alt', 'meta'],
                              native_pointer_leave=True, unicode_keyboard=True,
                              boundary_enter_leave=True, shared_ancestor_stable=True,
                              capture_outside_element=True,
                              capture_outside_viewport='unsupported: native hit-test routing')))
    finally:
        worker.close()


if __name__ == '__main__':
    main()
