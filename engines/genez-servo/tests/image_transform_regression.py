#!/usr/bin/env python3
"""Compare exact native image pixels and layout across two Servo binaries.

The fixture uses a deterministic RGB PNG, never canvas. It has no animations or
clock-dependent content. Inputs scroll real nested/outer scrollframes, including
sticky elements, clips and transforms. Native pointer checks are optional. This
is a functional regression check, not a rendering performance benchmark.

Save an independent reference before rebuilding:
  python3 image_transform_regression.py --before OLD --output /tmp/check/before.json
Compare later without running the old binary again:
  python3 image_transform_regression.py --baseline /tmp/check/before/manifest.json \
      --after NEW --output /tmp/check/after.json
Or supply --before OLD --after NEW to compare in one invocation.
"""
import argparse
import base64
import hashlib
from html import escape
import json
import os
from pathlib import Path
import struct
import time
import zlib

from render_bench import Worker


ROOT = Path(__file__).resolve().parents[3]
WIDTH, HEIGHT = 1040, 850


def png_chunk(kind, data):
    return (struct.pack('>I', len(data)) + kind + data
            + struct.pack('>I', zlib.crc32(kind + data)))


def png_image(width, height, pixels, channels=4):
    stride = width * channels
    rows = b''.join(b'\0' + pixels[start:start + stride]
                    for start in range(0, len(pixels), stride))
    color = 6 if channels == 4 else 2
    return (b'\x89PNG\r\n\x1a\n'
            + png_chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, color, 0, 0, 0))
            + png_chunk(b'IDAT', zlib.compress(rows, 6)) + png_chunk(b'IEND', b''))


def fixture():
    colors = [(245, 27, 81), (18, 219, 187), (29, 103, 242), (248, 199, 17)]
    rgb = bytearray()
    for y in range(24):
        for x in range(32):
            color = colors[(2 if y >= 12 else 0) + (1 if x >= 16 else 0)]
            # An asymmetric white corner and black center cross expose flipped
            # images, rotations and one-pixel resampling changes.
            rgb.extend((255, 255, 255) if x < 3 and y < 5
                       else (8, 12, 17) if x in (15, 16) or y in (11, 12) else color)
    source = 'data:image/png;base64,' + base64.b64encode(png_image(32, 24, rgb, 3)).decode()
    transforms = [
        ('identity', 'none'),
        ('translate', 'translate(17px, 11px)'),
        ('scale', 'scale(1.25, .75)'),
        ('translate3d-z0', 'translate3d(11px, 7px, 0)'),
        ('reflection', 'scaleX(-1)'),
        ('scale-zero', 'scale(0)'),
        ('rotation', 'rotate(17deg)'),
        ('tiny-skew', 'matrix(1, 0.0000001, 0.0000001, 1, 0, 0)'),
        ('perspective', 'perspective(180px) rotateY(25deg) translateZ(12px)'),
    ]
    def image(identifier, style=''):
        return (f'<img id="{identifier}" src="{source}" width="96" height="72" '
                f'draggable="false" style="{escape(style, quote=True)}">')
    cards = [f'<section class="card"><label>{name}</label>'
             + image(name, 'transform:' + transform) + '</section>'
             for name, transform in transforms]
    cards.append('<section class="card"><label>rounded ancestor clip</label>'
                 '<div class="rounded">' + image('rounded-clip', 'transform:translate3d(-11px,-9px,0) scale(1.7)')
                 + '</div></section>')
    cards.append('<section class="card"><label>nested scrolling + sticky</label>'
                 '<div id="nested" class="scroll"><div class="scroll-content">'
                 '<div id="nested-sticky" class="nested-sticky">'
                 + image('nested-sticky-image', 'width:32px;height:24px;transform:scaleX(-1)')
                 + '</div>' + ''.join(image('nested-image-' + str(index),
                     f'position:absolute;top:{45 + index * 110}px;left:24px;transform:'
                     + ('translate3d(6px,3px,0) scale(1.13)' if index % 2 else 'rotate(-13deg)'))
                     for index in range(4)) + '</div></div></section>')
    cards.append('<section class="card"><label>transformed clipping parent</label>'
                 '<div id="parent-transform" class="rounded" style="transform:translate3d(7px,3px,0) scale(.87)">'
                 + image('transformed-clip', 'transform:matrix(1,.0000001,0,1,17,11) scaleX(-1)')
                 + '</div></section>')
    return ('''<!doctype html><html lang=en><meta charset=utf-8>
    <title>Genez exact bitmap transform regression</title><style>
    *{box-sizing:border-box;animation:none!important;transition:none!important}
    html{scroll-behavior:auto}body{margin:0;height:2300px;background:#17212e;color:#dae7ef;font:12px sans-serif}
    #page-sticky{position:sticky;top:0;z-index:20;height:40px;padding:4px 16px;background:#304254}
    #page-sticky img{width:40px;height:30px;vertical-align:middle;transform:translate3d(3px,0,0) scale(1.05)}
    #grid{margin:16px;display:grid;grid-template-columns:repeat(4,240px);gap:12px}
    .card{height:168px;position:relative;background:#253246;border:1px solid #405369;overflow:hidden}
    label{display:block;height:24px;padding:5px;background:#314359}
    .card>img{position:absolute;left:32px;top:48px;transform-origin:center;cursor:pointer}
    .rounded{position:absolute;left:24px;top:38px;width:130px;height:102px;overflow:hidden;border-radius:19px;background:#53657c}
    .rounded img{position:absolute;left:15px;top:17px;cursor:pointer}
    .scroll{position:absolute;top:28px;left:8px;right:8px;height:132px;overflow:auto;background:#101923}
    .scroll-content{height:510px;position:relative;background:repeating-linear-gradient(#16253b 0px,#273f56 32px,#16253b 64px)}
    .nested-sticky{position:sticky;top:0;height:32px;background:#748a9f;z-index:3;padding:3px 4px}
    .nested-sticky img{position:static!important;left:auto!important;top:auto!important}
    #lower{position:absolute;top:960px;left:32px;width:720px;height:1120px;border:1px solid #638092;background:#20374b}
    #lower-sticky{position:sticky;top:48px;margin:40px 32px;width:300px;height:120px;overflow:hidden;background:#3b5369}
    #lower-sticky img{width:160px;height:120px;transform:translate3d(11px,0,0) scale(1.19);cursor:pointer}
    </style><div id=page-sticky>''' + image('page-sticky-image') + ''' Exact native bitmap transform regression</div>
    <main id=grid>''' + ''.join(cards) + '''</main><div id=lower><div id=lower-sticky>'''
    + image('lower-sticky-image') + '''</div></div><script>
    window.__transformHits={};
    for(const image of document.images){
      window.__transformHits[image.id]=0;
      image.addEventListener('click',()=>{window.__transformHits[image.id]++});
    }
    </script></html>''')


STATE = r'''JSON.stringify((()=>{
const rect=e=>{const r=e.getBoundingClientRect();return [r.x,r.y,r.width,r.height]};
const images=Array.from(document.images).map(e=>({id:e.id,rect:rect(e),
natural:[e.naturalWidth,e.naturalHeight],complete:e.complete,
transform:getComputedStyle(e).transform}));
const nested=document.getElementById('nested');
return {ready:document.readyState,viewport:[innerWidth,innerHeight],scroll:[scrollX,scrollY],
nestedScroll:[nested.scrollLeft,nested.scrollTop],
sticky:['page-sticky','nested-sticky','lower-sticky'].map(id=>({id,rect:rect(document.getElementById(id))})),
images};
})())'''


class TransformWorker(Worker):
    def evaluate(self, script):
        identifier, _ = self.send('evaluate', tab=1, script=script)
        event = self.wait(lambda event:event['event']=='evaluation' and event.get('id')==identifier)[0]
        return json.loads(event['value']['String'])

    def state(self):
        return self.evaluate(STATE)

    def command(self, command, **fields):
        identifier, _ = self.send(command, tab=1, **fields)
        return self.wait(lambda event:event['event']=='accepted' and event.get('id')==identifier)[0]

    def stable_frame(self, timeout=8):
        deadline = time.perf_counter() + timeout
        previous = None
        count = 0
        while time.perf_counter() < deadline:
            event, _, _, _, _ = self.capture_frame()
            rgba = bytes(event['_rgba_bytes'])
            digest = hashlib.sha256(rgba).hexdigest()
            count = count + 1 if digest == previous else 1
            previous = digest
            if count == 3:
                return event['width'], event['height'], rgba
            time.sleep(.025)
        raise AssertionError('Fixture pixels did not stabilize for three consecutive native captures')


def pointer_checks(worker):
    points = worker.evaluate(r'''JSON.stringify(Array.from(document.images).map(image=>{
      const r=image.getBoundingClientRect(),x=r.x+r.width/2,y=r.y+r.height/2;
      return {id:image.id,x,y,visible:r.width>1&&r.height>1&&x>=0&&y>=0&&x<innerWidth&&y<innerHeight
        &&document.elementFromPoint(x,y)===image};
    }).filter(point=>point.visible))''')
    results = []
    for point in points:
        before = worker.evaluate('JSON.stringify(window.__transformHits)')[point['id']]
        for action in ('down','up'):
            worker.command('pointer', x=point['x'], y=point['y'], action=action)
        deadline = time.perf_counter() + .5
        while True:
            after = worker.evaluate('JSON.stringify(window.__transformHits)')[point['id']]
            if after != before or time.perf_counter() >= deadline:
                break
            time.sleep(.004)
        results.append(dict(id=point['id'],x=point['x'],y=point['y'],passed=after==before+1))
    return dict(tested=len(results),passed=all(point['passed'] for point in results),points=results)


def capture(binary, directory, pointer):
    directory.mkdir(parents=True,exist_ok=True)
    document = fixture()
    manifest = dict(schema=1,binary=str(binary),binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                    fixture_sha256=hashlib.sha256(document.encode()).hexdigest(),viewport=[WIDTH,HEIGHT],
                    scope='Exact static native PNG image transform pixels and DOMRects; software readback; no performance timings.',
                    stages=[])
    worker = TransformWorker(binary,'raw','software')
    try:
        manifest.update(renderer=worker.renderer,renderer_backend=worker.renderer_backend)
        worker.send('open',tab=1,url='https://image-transforms.test/fixture',html=document,width=WIDTH,height=HEIGHT)
        worker.wait(lambda event:event['event']=='load' and event.get('status')=='Complete')
        deadline = time.perf_counter() + 10
        while True:
            state = worker.state()
            if state['images'] and all(image['complete'] and image['natural']==[32,24] for image in state['images']):
                break
            if time.perf_counter() >= deadline:
                raise AssertionError('Actual PNG images did not load to the expected native size')
            worker.capture_frame()
            time.sleep(.02)
        # Positive/negative deltas are real scroll input. The outer scroll point
        # lies outside every nested scrollframe; nested coordinates are read
        # before scrolling the outer document and never activate DOM handlers.
        nested = worker.evaluate('JSON.stringify((()=>{const r=document.getElementById("nested").getBoundingClientRect();return [r.x+r.width/2,r.y+r.height/2]})())')
        actions = [('initial',None),('nested-47',(*nested,47)),('nested-130',(*nested,83)),
                   ('outer-151',(WIDTH-8,HEIGHT-8,151)),('outer-593',(WIDTH-8,HEIGHT-8,442)),
                   ('outer-bottom',(WIDTH-8,HEIGHT-8,100000)),
                   ('outer-top',(WIDTH-8,HEIGHT-8,-100000)),('nested-top',(*nested,-100000))]
        for name, action in actions:
            if action:
                worker.command('scroll',x=action[0],y=action[1],dx=0,dy=action[2])
            width,height,rgba = worker.stable_frame()
            state = worker.state()
            raw_path = directory/(name+'.rgba.z')
            png_path = directory/(name+'.png')
            raw_path.write_bytes(zlib.compress(rgba,6))
            png_path.write_bytes(png_image(width,height,rgba))
            stage = dict(name=name,width=width,height=height,sha256=hashlib.sha256(rgba).hexdigest(),
                         rgba_file=raw_path.name,png_file=png_path.name,dom=state)
            if pointer:
                stage['native_pointer']=pointer_checks(worker)
            manifest['stages'].append(stage)
        if not any(stage['dom']['nestedScroll'][1] > 0 for stage in manifest['stages']):
            raise AssertionError('Native nested scroll inputs did not move the nested scrollframe')
        if not any(stage['dom']['scroll'][1] > 0 for stage in manifest['stages']):
            raise AssertionError('Native outer scroll inputs did not move the document')
        if any(not stage.get('native_pointer',{}).get('passed',True) for stage in manifest['stages']):
            raise AssertionError('A native pointer hit-test failed')
    finally:
        worker.close()
    destination=directory/'manifest.json'
    destination.write_text(json.dumps(manifest,indent=2)+'\n')
    return manifest,destination


def compare(before,before_path,after,after_path):
    failures=[]
    if before['fixture_sha256']!=after['fixture_sha256'] or before['viewport']!=after['viewport']:
        raise AssertionError('Refusing different fixtures or viewports')
    if before['renderer']!=after['renderer'] or before['renderer_backend']!=after['renderer_backend']:
        raise AssertionError('Refusing exact comparison across different renderer backends')
    comparisons=[]
    if [stage['name'] for stage in before['stages']]!=[stage['name'] for stage in after['stages']]:
        raise AssertionError('Refusing different input stage sequences')
    for old,new in zip(before['stages'],after['stages']):
        old_pixels=zlib.decompress((before_path.parent/old['rgba_file']).read_bytes())
        new_pixels=zlib.decompress((after_path.parent/new['rgba_file']).read_bytes())
        if (len(old_pixels)!=old['width']*old['height']*4
                or len(new_pixels)!=new['width']*new['height']*4
                or hashlib.sha256(old_pixels).hexdigest()!=old['sha256']
                or hashlib.sha256(new_pixels).hexdigest()!=new['sha256']):
            raise AssertionError('Saved native RGBA evidence is corrupt')
        pixel_equal=old_pixels==new_pixels
        dom_equal=old['dom']==new['dom']
        item=dict(name=old['name'],pixels_equal=pixel_equal,dom_equal=dom_equal)
        if not pixel_equal:
            differing_pixels=sum(old_pixels[index:index+4]!=new_pixels[index:index+4]
                                 for index in range(0,min(len(old_pixels),len(new_pixels)),4))
            item['differing_pixels']=differing_pixels
            failures.append(old['name']+': native RGBA bytes differ')
        if not dom_equal:
            item['dom_before']=old['dom']
            item['dom_after']=new['dom']
            failures.append(old['name']+': DOMRects, transforms or scroll offsets differ')
        comparisons.append(item)
    return dict(passed=not failures,failures=failures,stages=comparisons)


def main():
    parser=argparse.ArgumentParser(description=__doc__,formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--before',type=Path)
    parser.add_argument('--after',type=Path)
    parser.add_argument('--baseline',type=Path,help='Existing before/manifest.json instead of rerunning --before')
    parser.add_argument('--output',type=Path,required=True,help='Report JSON; captures use adjacent before/ and after/ folders')
    parser.add_argument('--pointer',action='store_true',help='Additional native image pointer down/up checks after each captured stage')
    args=parser.parse_args()
    if bool(args.before)==bool(args.baseline):
        parser.error('Supply exactly one of --before or --baseline')
    if args.baseline and not args.after:
        parser.error('--baseline requires --after')
    libraries=ROOT/'.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu'
    if libraries.is_dir():
        os.environ['LD_LIBRARY_PATH']=str(libraries)+(':'+os.environ['LD_LIBRARY_PATH'] if os.environ.get('LD_LIBRARY_PATH') else '')
    os.environ.update(FONTCONFIG_FILE='/etc/fonts/fonts.conf',FONTCONFIG_PATH='/etc/fonts',GENEZ_AUDIO_SINK='fakesink')
    output=args.output.resolve()
    output.parent.mkdir(parents=True,exist_ok=True)
    if args.before:
        before,before_path=capture(args.before.resolve(),output.parent/'before',args.pointer)
    else:
        before_path=args.baseline.resolve()
        before=json.loads(before_path.read_text())
    report=dict(schema=1,scope='Functional exact native RGBA and DOM regression, no performance measurement.',
                baseline_manifest=str(before_path),baseline_binary_sha256=before['binary_sha256'],
                fixture_sha256=before['fixture_sha256'],renderer=before['renderer'])
    if args.after:
        after,after_path=capture(args.after.resolve(),output.parent/'after',args.pointer)
        report.update(after_manifest=str(after_path),after_binary_sha256=after['binary_sha256'],
                      comparison=compare(before,before_path,after,after_path))
        passed=report['comparison']['passed']
    else:
        report['baseline_captured']=True
        passed=True
    report['passed']=passed
    output.write_text(json.dumps(report,indent=2)+'\n')
    print(json.dumps(dict(report=str(output),passed=passed,
                         stages=len(before['stages']),compared=bool(args.after))))
    if not passed:
        raise SystemExit(1)


if __name__=='__main__':
    main()
