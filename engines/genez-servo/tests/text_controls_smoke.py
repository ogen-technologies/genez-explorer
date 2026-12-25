#!/usr/bin/env python3
"""Render editable text controls through the real worker, without page patches.

The fixture pairs constrained native controls with a normal CSS text reference.
The same real text command types each control; raster glyph bounds detect a
control whose internal editor clips a valid CSS line box. No HTTP is required.
"""
import argparse
import hashlib
import json
from pathlib import Path
import struct
import sys
import time
import zlib

sys.dont_write_bytecode = True
from render_bench import Worker


TEXT = 'Salut gypqj'
CASES = (
    ('textarea-tight', 'textarea', 'height:22px;line-height:22px'),
    ('textarea-normal', 'textarea', 'height:24px;line-height:24px'),
    ('textarea-flex', 'textarea', 'height:22px;line-height:22px;flex:1'),
    ('textarea-padding', 'textarea', 'height:38px;line-height:22px;padding:8px 0'),
    ('input-tight', 'input', 'height:22px;line-height:22px'),
    ('input-padding', 'input', 'height:38px;line-height:22px;padding:8px 0'),
    ('textarea-small-line', 'textarea', 'height:22px;line-height:10px'),
    ('textarea-clipped-line', 'textarea', 'height:10px;line-height:10px'),
    ('textarea-google-rows', 'textarea', 'display:flex;flex:100%;line-height:22px;padding-top:14px;border-bottom:8px solid transparent;box-sizing:content-box'),
)


def document():
    rows = []
    for name, tag, style in CASES:
        control = f'<{tag} id="{name}" class="control" rows="1" style="{style}">'
        if tag == 'textarea':
            control += '</textarea>'
        rows.append(f'<section><label>{name}</label><div class=pair><div class=slot>'
                    f'{control}</div><div id="{name}-reference" class="reference" '
                    f'style="{style}">{TEXT}</div></div></section>')
    return '''<!doctype html><meta charset=utf-8><title>Native editor line boxes</title>
<style>html,body{margin:0;background:#fff;color:#000;font:16px/22px 'Liberation Sans',sans-serif}
body{padding:20px}section{height:82px}label{display:block;font:12px/20px monospace;color:#567}
.pair{display:flex;align-items:flex-start;gap:40px}.slot{display:flex;width:270px}
.control,.reference{display:block;width:270px;border:0;margin:0;padding:0;outline:0;
box-sizing:border-box;resize:none;overflow:hidden;background:#fff;color:#000;
font:16px/22px 'Liberation Sans',sans-serif;letter-spacing:normal;text-align:left}
.reference{white-space:pre}</style>''' + ''.join(rows)


def evaluate(worker, source):
    identifier, _ = worker.send('evaluate', tab=1, script=source)
    value = worker.wait(lambda e: e['event'] == 'evaluation' and e['id'] == identifier)[0]['value']
    if 'String' in value:
        return json.loads(value['String'])
    return next(iter(value.values()))


def accepted(worker, command, **fields):
    identifier, _ = worker.send(command, tab=1, **fields)
    worker.wait(lambda e: e['event'] == 'accepted' and e['id'] == identifier)


def raw(worker):
    identifier, _ = worker.send('snapshot_raw', tab=1)
    event = worker.wait(lambda e: e['event'] == 'frame_raw' and e['id'] == identifier)[0]
    return bytes(event['_rgba_bytes']), event['width'], event['height']


def intrinsic_rows(worker):
    """A rows hint follows the used line height; an author height overrides it."""
    configurations = [dict(rows=rows, line=line, family='Liberation Sans,sans-serif',
                           size='16px', height=None)
                      for rows in (1, 2, 3) for line in ('22px', 'normal')]
    configurations.extend(dict(rows=rows, line='normal', family=family, size='16px', height=None)
                          for family in ('serif', 'monospace') for rows in (1, 2, 3))
    configurations.extend(dict(rows=3, line=line, family=family, size=size, height=None)
                          for size, line, family in (('16px', '1.375', 'sans-serif'),
                                                     ('17.5px', '1.375', 'monospace'),
                                                     ('16px', '22.75px', 'serif')))
    configurations.append(dict(rows=3, line='22px', family='sans-serif', size='16px', height='31px'))
    fixture = ''.join(
        f'<div style="font:{c["size"]}/{c["line"]} {c["family"]}"><textarea id="rows-{index}" '
        f'rows="{c["rows"]}" style="font:inherit;display:block;margin:0;padding:0;border:0;'
        f'box-sizing:content-box;{("height:" + c["height"]) if c["height"] else ""}"></textarea>'
        f'<div id="line-{index}">Reference line</div></div>'
        for index, c in enumerate(configurations))
    evaluate(worker, 'document.body.innerHTML=' + json.dumps(fixture) + ';true')
    result = []
    for index, c in enumerate(configurations):
        measured = evaluate(worker, '''JSON.stringify((()=>{
          const e=document.getElementById(ID),r=document.getElementById(REF);
          return {height:e.getBoundingClientRect().height,
          referenceLineHeight:r.getBoundingClientRect().height,rows:e.rows,
          computedHeight:getComputedStyle(e).height,
          computedLineHeight:getComputedStyle(e).lineHeight}})())'''
                            .replace('ID', json.dumps(f'rows-{index}'))
                            .replace('REF', json.dumps(f'line-{index}')))
        expected = int(c['height'][:-2]) if c['height'] else measured['referenceLineHeight'] * c['rows']
        result.append(dict(rows=c['rows'], line_height=c['line'], family=c['family'], size=c['size'],
                           author_height=c['height'],
                           expected_height=expected, matched=abs(measured['height'] - expected) < .1,
                           measured=measured))
    return result


def dynamic_rows(worker):
    """Changes in rows, font metrics and line-height invalidate intrinsic height."""
    evaluate(worker, '''document.body.innerHTML='<div id="dynamic-parent"><textarea id="dynamic" '
      +'style="font:inherit;display:block;margin:0;padding:0;border:0;box-sizing:content-box"></textarea>'
      +'<div id="dynamic-line">Reference line</div></div>';true''')
    configurations = (
        ('initial', '16px/normal Liberation Sans,sans-serif', 1, None),
        ('family-and-size', '24px/normal serif', 3, None),
        ('fractional-unitless', '17.5px/1.375 monospace', 2, None),
        ('fractional-length', '13px/25.5px Liberation Sans,sans-serif', 4, None),
        ('restored-normal', '16px/normal Liberation Sans,sans-serif', 1, None),
        ('author-height', '26px/normal monospace', 5, '31px'),
        ('removed-author-height', '26px/normal monospace', 5, None),
    )
    result = []
    for name, font, rows, height in configurations:
        measured = evaluate(worker, '''JSON.stringify((()=>{
          const p=document.getElementById('dynamic-parent'),e=document.getElementById('dynamic'),
            r=document.getElementById('dynamic-line');p.style.font=FONT;e.rows=ROWS;
          e.style.height=HEIGHT;
          return{height:e.getBoundingClientRect().height,referenceLineHeight:r.getBoundingClientRect().height,
          font:getComputedStyle(e).font,computedHeight:getComputedStyle(e).height,rows:e.rows}})())'''
                            .replace('FONT', json.dumps(font)).replace('ROWS', str(rows))
                            .replace('HEIGHT', json.dumps(height or '')))
        expected = int(height[:-2]) if height else measured['referenceLineHeight'] * rows
        result.append(dict(case=name, rows=rows, author_height=height, expected_height=expected,
                           matched=abs(measured['height'] - expected) < .1, measured=measured))
    return result


def dynamic_cols(worker):
    """A changed cols hint matches a freshly constructed equivalent control."""
    evaluate(worker, '''document.body.innerHTML='<div id="cols-parent"><textarea id="cols-dynamic" '
      +'style="font:inherit;display:block;margin:0;padding:0;border:0;box-sizing:content-box"></textarea></div>';true''')
    configurations = (
        ('initial', '16px/normal Liberation Sans,sans-serif', 20, None),
        ('shrink-cols', '16px/normal Liberation Sans,sans-serif', 5, None),
        ('grow-cols', '16px/normal Liberation Sans,sans-serif', 30, None),
        ('removed-cols-attribute', '16px/normal Liberation Sans,sans-serif', None, None),
        ('fractional-font-metrics', '17.5px/normal monospace', 12, None),
        ('author-width', '24px/normal serif', 34, '140px'),
        ('removed-author-width', '24px/normal serif', 34, None),
        ('restored', '16px/normal Liberation Sans,sans-serif', 20, None),
    )
    result = []
    for name, font, cols, width in configurations:
        measured = evaluate(worker, '''JSON.stringify((()=>{
          const p=document.getElementById('cols-parent'),e=document.getElementById('cols-dynamic');
          p.style.font=FONT;if(COLS===null)e.removeAttribute('cols');else e.cols=COLS;
          e.style.width=WIDTH;const ref=document.createElement('textarea');
          ref.style.cssText=e.style.cssText;if(COLS!==null)ref.cols=COLS;p.append(ref);
          const result={width:e.getBoundingClientRect().width,referenceWidth:ref.getBoundingClientRect().width,
          cols:e.cols,attribute:e.getAttribute('cols'),font:getComputedStyle(e).font,
          computedWidth:getComputedStyle(e).width};ref.remove();return result})())'''
                            .replace('FONT', json.dumps(font)).replace('COLS', json.dumps(cols))
                            .replace('WIDTH', json.dumps(width or '')))
        expected = measured['referenceWidth']
        result.append(dict(case=name, cols=cols, author_width=width, expected_width=expected,
                           matched=abs(measured['width'] - expected) < .1, measured=measured))
    return result


def line_height_units(worker):
    """`lh` and `rlh` use actual font metrics when line-height is normal."""
    original = evaluate(worker, 'JSON.stringify(document.documentElement.style.cssText)')
    configurations = (
        ('lh', '16px/normal Liberation Sans,sans-serif', '12px/9px monospace', 3),
        ('lh', '18px/normal serif', '12px/9px monospace', 2),
        ('lh', '15.5px/normal monospace', '12px/9px serif', 3),
        ('lh', '17.5px/1.375 sans-serif', '12px/9px monospace', 2),
        ('rlh', '12px/9px monospace', '16px/normal Liberation Sans,sans-serif', 3),
        ('rlh', '12px/9px sans-serif', '19px/normal serif', 2),
        ('rlh', '12px/9px serif', '18px/normal monospace', 3),
        ('rlh', '12px/9px monospace', '17.5px/1.375 sans-serif', 2),
    )
    result = []
    try:
        for unit, local_font, root_font, factor in configurations:
            reference_font = root_font if unit == 'rlh' else local_font
            measured = evaluate(worker, '''JSON.stringify((()=>{
              document.documentElement.style.font=ROOTFONT;document.body.innerHTML='';
              const ref=document.createElement('div'),target=document.createElement('div');
              ref.style.font=REFFONT;ref.textContent='Reference line';target.style.font=LOCALFONT;
              target.style.height=LENGTH;document.body.append(ref,target);
              return{height:target.getBoundingClientRect().height,referenceLineHeight:ref.getBoundingClientRect().height,
              computedHeight:getComputedStyle(target).height,localFont:getComputedStyle(target).font,
              rootFont:getComputedStyle(document.documentElement).font}})())'''
                                .replace('ROOTFONT', json.dumps(root_font))
                                .replace('REFFONT', json.dumps(reference_font))
                                .replace('LOCALFONT', json.dumps(local_font))
                                .replace('LENGTH', json.dumps(f'{factor}{unit}')))
            expected = measured['referenceLineHeight'] * factor
            result.append(dict(unit=unit, factor=factor, expected_height=expected,
                               matched=abs(measured['height'] - expected) < .1, measured=measured))
    finally:
        evaluate(worker, 'document.documentElement.style.cssText=' + json.dumps(original) + ';true')
    return result


def compare_native_transports(worker):
    """Compare stable native full pixels to actual reconstructed delta pixels."""
    previous = None
    deadline = time.monotonic() + 3
    while True:
        pixels, width, height = raw(worker)
        if pixels == previous:
            break
        assert time.monotonic() < deadline, 'Unfocused native fixture did not settle'
        previous = pixels
        time.sleep(.035)
    result = []
    for base in (None, 'current'):
        identifier, _ = worker.send('snapshot_delta', tab=1,
                                     base_id=worker.delta_base[0] if base else None)
        event = worker.wait(lambda e: e['event'] == 'frame_delta' and e['id'] == identifier)[0]
        actual = bytes(event['_rgba_bytes'])
        result.append(dict(case='initial-keyframe' if base is None else 'unchanged',
                           exact=actual == pixels, width=width, height=height,
                           rgba_sha256=hashlib.sha256(actual).hexdigest(),
                           payload_bytes=event['byte_len'], rects=event['rects']))
    return result


def png(path, pixels, width, height):
    def chunk(name, body):
        return struct.pack('!I', len(body)) + name + body + struct.pack('!I', zlib.crc32(name + body))
    rows = b''.join(b'\0' + pixels[y * width * 4:(y + 1) * width * 4] for y in range(height))
    path.write_bytes(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('!2I5B', width, height, 8, 6, 0, 0, 0))
                     + chunk(b'IDAT', zlib.compress(rows)) + chunk(b'IEND', b''))


def ink(pixels, width, rect):
    x, y, w, h = (round(rect[key]) for key in ('x', 'y', 'width', 'height'))
    points = [(column - x, row - y) for row in range(y, y + h)
              for column in range(x, x + w)
              if max(pixels[(row * width + column) * 4:(row * width + column) * 4 + 3]) < 160]
    if not points:
        return dict(pixels=0, bounds=None)
    return dict(pixels=len(points), bounds=[min(p[0] for p in points), min(p[1] for p in points),
                                           max(p[0] for p in points), max(p[1] for p in points)])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--output', type=Path, default=Path('/tmp/genez-text-controls'))
    parser.add_argument('--observe', action='store_true', help='Report mismatches without failing')
    arguments = parser.parse_args()
    arguments.output.mkdir(parents=True, exist_ok=True)
    worker = Worker(arguments.binary.resolve(), 'raw', 'software')
    results = []
    try:
        worker.send('open', tab=1, url='https://genez.local/welcome', html=document(),
                    brokered=True, local=True, width=680, height=800)
        worker.wait(lambda e: e['event'] == 'load' and e.get('tab') == 1 and e['status'] == 'Complete')
        assert evaluate(worker, 'document.querySelectorAll(".control").length') == len(CASES)
        raw(worker)
        time.sleep(.05)
        raw(worker)
        for name, _, _ in CASES:
            state = evaluate(worker, '''JSON.stringify((()=>{const e=document.getElementById(NAME);
              const r=e.getBoundingClientRect();return {x:r.x,y:r.y,width:r.width,height:r.height}})())'''
                             .replace('NAME', json.dumps(name)))
            for action in ('down', 'up'):
                accepted(worker, 'pointer', action=action, x=state['x'] + 10,
                         y=state['y'] + state['height'] / 2)
            deadline = time.monotonic() + 2
            while evaluate(worker, f'document.activeElement.id==={json.dumps(name)}') is not True:
                assert time.monotonic() < deadline, (name, state, evaluate(worker, 'JSON.stringify(document.activeElement.id)'))
                time.sleep(.01)
            accepted(worker, 'text', text=TEXT)
            deadline = time.monotonic() + 2
            while evaluate(worker, f'JSON.stringify(document.getElementById({json.dumps(name)}).value)') != TEXT:
                assert time.monotonic() < deadline, ('Text did not reach native editor', name)
                time.sleep(.01)
        evaluate(worker, 'document.activeElement.blur();true')
        time.sleep(.1)
        pixels, width, height = raw(worker)
        time.sleep(.05)
        pixels, width, height = raw(worker)
        png(arguments.output / 'controls.png', pixels, width, height)
        for name, _, _ in CASES:
            state = evaluate(worker, '''JSON.stringify((()=>{const e=document.getElementById(NAME);
              const ref=document.getElementById(NAME+'-reference'),s=getComputedStyle(e);
              function rect(el){let r=el.getBoundingClientRect();return{x:r.x,y:r.y,width:r.width,height:r.height}}
              return {control:rect(e),reference:rect(ref),font:s.font,lineHeight:s.lineHeight,
              padding:s.padding,boxSizing:s.boxSizing,scrollTop:e.scrollTop,
              scrollHeight:e.scrollHeight,clientHeight:e.clientHeight,
              selectionStart:e.selectionStart,selectionEnd:e.selectionEnd,value:e.value}})())'''
                             .replace('NAME', json.dumps(name)))
            actual, expected = (ink(pixels, width, state[key]) for key in ('control', 'reference'))
            matched = actual == expected
            results.append(dict(case=name, matched=matched, actual=actual, reference=expected, dom=state))
        transports = compare_native_transports(worker)
        rows = intrinsic_rows(worker)
        mutations = dynamic_rows(worker)
        columns = dynamic_cols(worker)
        units = line_height_units(worker)
        passed = (all(row['matched'] for row in results) and all(row['matched'] for row in rows)
                  and all(row['exact'] for row in transports)
                  and all(row['matched'] for row in mutations) and all(row['matched'] for row in units)
                  and all(row['matched'] for row in columns))
        report = dict(result='PASS' if passed else 'FAIL',
                      binary_sha256=hashlib.sha256(arguments.binary.read_bytes()).hexdigest(),
                      renderer=worker.renderer, fixture_sha256=hashlib.sha256(document().encode()).hexdigest(),
                      script_sha256=hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
                      scope=__doc__, cases=results, intrinsic_rows=rows, dynamic_rows=mutations,
                      dynamic_cols=columns, line_height_units=units, native_transports=transports)
        (arguments.output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
        print(json.dumps(report))
        if not arguments.observe:
            assert report['result'] == 'PASS', 'Native editor clips or displaces the CSS reference text; see report.json'
    finally:
        worker.close()


if __name__ == '__main__':
    main()
