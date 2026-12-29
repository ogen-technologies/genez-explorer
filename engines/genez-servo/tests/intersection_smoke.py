#!/usr/bin/env python3
"""Exercise native IntersectionObserver v1 with real layout, scroll and pixels."""
import argparse
import json
from pathlib import Path
import sys
import time

sys.dont_write_bytecode = True
from render_bench import Worker


HTML = '''<!doctype html><meta charset=utf-8><style>
html,body{margin:0;background:#102030}body{height:1800px}
.target{position:absolute;left:20px;width:80px;height:80px;background:#45e9b0}
#target{top:20px}#near{top:340px;background:#f0a040}
</style><div id=target class=target></div><div id=near class=target></div><script>
window.entries=[];window.expanded=[];
function entry(e){return{id:e.target.id,ratio:e.intersectionRatio,
    visible:e.isIntersecting,top:e.boundingClientRect.top,
    rootBottom:e.rootBounds?e.rootBounds.bottom:null}}
window.observer=new IntersectionObserver(es=>entries.push(...es.map(entry)),
    {threshold:[0,.5,1]});
observer.observe(document.querySelector('#target'));
observer.observe(document.querySelector('#near'));
window.marginObserver=new IntersectionObserver(es=>expanded.push(...es.map(entry)),
    {rootMargin:'0px 0px 80px 0px',threshold:[0,.5,1]});
marginObserver.observe(document.querySelector('#near'));
</script>'''


def evaluate(worker, script):
    identifier, _ = worker.send('evaluate', tab=1, script='JSON.stringify(' + script + ')')
    event = worker.wait(lambda event: event['event'] == 'evaluation' and event['id'] == identifier)[0]
    return json.loads(event['value']['String'])


def state(worker):
    return evaluate(worker, '''({entries,expanded,scrollY,margin:marginObserver.rootMargin,
        mediaSource:typeof MediaSource,sourceBuffer:typeof SourceBuffer})''')


def until(worker, predicate):
    deadline = time.monotonic() + 6
    while time.monotonic() < deadline:
        worker.snapshot()
        current = state(worker)
        if predicate(current):
            return current
        time.sleep(.02)
    raise AssertionError(current)


def settle(worker):
    deadline = time.monotonic() + .3
    while time.monotonic() < deadline:
        worker.snapshot()
        time.sleep(.02)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--output', type=Path)
    arguments = parser.parse_args()
    worker = Worker(arguments.binary, 'raw', 'software')
    try:
        worker.send('open', tab=1, url='https://intersection-smoke.test/',
                    html=HTML, width=420, height=320)
        worker.wait(lambda event: event['event'] == 'load' and event.get('tab') == 1
                    and event['status'] == 'Complete')
        initial = until(worker, lambda value: len(value['entries']) >= 2 and value['expanded'])
        target = next(entry for entry in initial['entries'] if entry['id'] == 'target')
        near = next(entry for entry in initial['entries'] if entry['id'] == 'near')
        assert target['visible'] and abs(target['ratio'] - 1) < .01, target
        assert not near['visible'] and near['ratio'] == 0, near
        assert initial['expanded'][-1]['visible'] and initial['expanded'][-1]['ratio'] >= .5, initial
        assert initial['expanded'][-1]['rootBottom'] == 400, initial
        evaluate(worker, "(document.querySelector('#target').style.top='280px')")
        partial = until(worker, lambda value: any(entry['id'] == 'target'
                        and abs(entry['ratio'] - .5) < .01 for entry in value['entries']))
        evaluate(worker, "(document.querySelector('#target').style.top='350px')")
        hidden = until(worker, lambda value: any(entry['id'] == 'target'
                       and not entry['visible'] for entry in value['entries']))
        previous = len(hidden['entries'])
        # Servo Scroll::Delta is a viewport displacement: positive Y moves
        # downward. A negative delta at scrollY=0 clamps at the top boundary.
        worker.send('scroll', tab=1, x=200, y=200, dx=0, dy=300)
        scrolled = until(worker, lambda value: value['scrollY'] > 100
                         and any(entry['id'] == 'target' and entry['visible']
                                 for entry in value['entries'][previous:]))
        assert scrolled['entries'][-1]['ratio'] > 0, scrolled
        settle(worker)
        evaluate(worker, "(observer.unobserve(document.querySelector('#target')),true)")
        before_unobserve = len(state(worker)['entries'])
        evaluate(worker, "(document.querySelector('#target').style.top='1300px')")
        settle(worker)
        assert len(state(worker)['entries']) == before_unobserve, state(worker)
        evaluate(worker, '(marginObserver.disconnect(),true)')
        before_disconnect = len(state(worker)['expanded'])
        evaluate(worker, "(document.querySelector('#near').style.top='1400px')")
        settle(worker)
        final = state(worker)
        assert len(final['expanded']) == before_disconnect, final
        report = dict(result='PASS', initial=initial, partial=partial,
                      scrolled=scrolled, final=final)
        if arguments.output:
            arguments.output.write_text(json.dumps(report, indent=2) + '\n')
        print(json.dumps(dict(result='PASS', callbacks=len(final['entries']),
                              root_margin=final['margin'],
                              media_source=final['mediaSource'], source_buffer=final['sourceBuffer'])))
    finally:
        worker.close()


if __name__ == '__main__':
    main()
