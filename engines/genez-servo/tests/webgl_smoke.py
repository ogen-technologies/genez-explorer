#!/usr/bin/env python3
"""Exercise native WebGL1/2 shaders, drawing, readPixels and exported pixels.

The local document contains no resources or network requests. A context counts
as working only after both shader stages compile, the program links, two draws
produce the expected readPixels values, and raw exported page pixels agree.
This validates rendering correctness, not physical GPU acceleration or speed.
"""
import argparse
import hashlib
import json
from pathlib import Path
import sys
import time
import zlib

sys.dont_write_bytecode = True
from render_bench import Worker


DOCUMENT = r'''<!doctype html><meta charset=utf-8><title>Native WebGL probe</title>
<style>html,body{margin:0;background:rgb(3,4,5)}
canvas{position:absolute;top:20px;width:64px;height:64px}
#webgl{left:20px}#webgl2{left:120px}</style>
<canvas id=webgl width=64 height=64></canvas>
<canvas id=webgl2 width=64 height=64></canvas>
<script>
window.__genezWebglProbe={};
for(const kind of ['webgl','webgl2']){
  const canvas=document.getElementById(kind);
  const state={available:false};
  __genezWebglProbe[kind]=state;
  try{
    const gl=canvas.getContext(kind,{alpha:false,antialias:false,
      preserveDrawingBuffer:true});
    if(!gl){state.unavailable='getContext returned null';continue}
    state.available=true;
    const version2=kind==='webgl2';
    const vertexSource=version2
      ?'#version 300 es\n in vec2 position;void main(){gl_Position=vec4(position,0.,1.);}'
      :'attribute vec2 position;void main(){gl_Position=vec4(position,0.,1.);}';
    const fragmentSource=version2
      ?'#version 300 es\n precision mediump float;uniform vec4 color;out vec4 result;void main(){result=color;}'
      :'precision mediump float;uniform vec4 color;void main(){gl_FragColor=color;}';
    function compile(type,source){
      const shader=gl.createShader(type);
      gl.shaderSource(shader,source);gl.compileShader(shader);
      if(!gl.getShaderParameter(shader,gl.COMPILE_STATUS))
        throw new Error('Shader compilation failed: '+gl.getShaderInfoLog(shader));
      return shader;
    }
    const vertex=compile(gl.VERTEX_SHADER,vertexSource);
    const fragment=compile(gl.FRAGMENT_SHADER,fragmentSource);
    state.shader_compile=true;
    const program=gl.createProgram();
    gl.attachShader(program,vertex);gl.attachShader(program,fragment);
    gl.linkProgram(program);
    if(!gl.getProgramParameter(program,gl.LINK_STATUS))
      throw new Error('Program link failed: '+gl.getProgramInfoLog(program));
    state.program_link=true;gl.useProgram(program);
    const buffer=gl.createBuffer();gl.bindBuffer(gl.ARRAY_BUFFER,buffer);
    gl.bufferData(gl.ARRAY_BUFFER,new Float32Array([-1,-1,3,-1,-1,3]),gl.STATIC_DRAW);
    const position=gl.getAttribLocation(program,'position');
    if(position<0)throw new Error('Position attribute missing');
    gl.vertexAttribPointer(position,2,gl.FLOAT,false,0,0);
    gl.enableVertexAttribArray(position);
    const color=gl.getUniformLocation(program,'color');
    if(color===null)throw new Error('Color uniform missing');
    state.version=gl.getParameter(gl.VERSION);
    state.shading_language=gl.getParameter(gl.SHADING_LANGUAGE_VERSION);
    state.context_loss_extension=!!gl.getExtension('WEBGL_lose_context');
    state.draw=function(rgba){
      gl.viewport(0,0,64,64);gl.clearColor(0,0,0,1);gl.clear(gl.COLOR_BUFFER_BIT);
      gl.useProgram(program);gl.uniform4f(color,...rgba.map(v=>v/255));
      gl.drawArrays(gl.TRIANGLES,0,3);gl.finish();
      const pixel=new Uint8Array(4);
      gl.readPixels(32,32,1,1,gl.RGBA,gl.UNSIGNED_BYTE,pixel);
      const rect=canvas.getBoundingClientRect();
      return{pixel:Array.from(pixel),error:gl.getError(),lost:gl.isContextLost(),
        sample:{x:rect.x+rect.width/2,y:rect.y+rect.height/2},
        viewport:{width:innerWidth,height:innerHeight}};
    };
  }catch(error){state.error=String(error)}
}
</script>'''


def evaluate(worker, source, tab):
    identifier, _ = worker.send('evaluate', tab=tab, script=source)
    event = worker.wait(lambda event: event['event'] == 'evaluation'
                        and event['id'] == identifier)[0]
    value = event['value']
    return json.loads(value['String']) if 'String' in value else next(iter(value.values()))


def close_color(actual, expected):
    return len(actual) == 4 and all(abs(a - b) <= 1 for a, b in zip(actual, expected))


def exported_pixel(worker, tab, draw, expected):
    deadline = time.monotonic() + 4
    attempts = 0
    last = None
    while time.monotonic() < deadline:
        identifier, _ = worker.send('snapshot_raw', tab=tab)
        event = worker.wait(lambda event: event['event'] == 'frame_raw'
                            and event['id'] == identifier, timeout=5)[0]
        attempts += 1
        x = int(draw['sample']['x'] * event['width'] / draw['viewport']['width'])
        y = int(draw['sample']['y'] * event['height'] / draw['viewport']['height'])
        assert 0 <= x < event['width'] and 0 <= y < event['height'], (
            x, y, event['width'], event['height'])
        payload = event['_rgba_bytes']
        offset = (y * event['width'] + x) * 4
        last = list(payload[offset:offset + 4])
        if close_color(last, expected):
            return dict(pixel=last, sample=[x, y], attempts=attempts,
                        frame_crc32=f'{zlib.crc32(payload):08x}')
        time.sleep(.01)
    raise AssertionError(f'Native exported WebGL pixel did not match {expected}: {last}')


def probe_webgl(worker, *, tab=1, require=False):
    worker.send('open', tab=tab, url='https://genez.local/welcome', html=DOCUMENT,
                brokered=True, local=True, width=240, height=120)
    worker.wait(lambda event: event['event'] == 'load' and event.get('tab') == tab
                and event['status'] == 'Complete')
    deadline = time.monotonic() + 5
    while not evaluate(worker, "typeof window.__genezWebglProbe==='object'", tab):
        assert time.monotonic() < deadline, 'WebGL fixture did not become ready'
        time.sleep(.01)
    results = {}
    try:
        for kind in ('webgl', 'webgl2'):
            setup = evaluate(worker, 'JSON.stringify((()=>{const s=__genezWebglProbe['
                             + json.dumps(kind) + '];return{available:s.available,'
                             'error:s.error,unavailable:s.unavailable,version:s.version,'
                             'shading_language:s.shading_language,shader_compile:s.shader_compile,'
                             'program_link:s.program_link,'
                             'context_loss_extension:s.context_loss_extension}})())', tab)
            results[kind] = setup
            assert not setup.get('error'), (kind, setup)
            if not setup['available']:
                assert not require, f'{kind} context unavailable: {setup}'
                continue
            assert setup.get('shader_compile') and setup.get('program_link'), (kind, setup)
            draws = []
            for expected in ([32, 192, 64, 255], [208, 48, 160, 255]):
                draw = evaluate(worker, 'JSON.stringify(__genezWebglProbe['
                                + json.dumps(kind) + '].draw(' + json.dumps(expected) + '))', tab)
                assert draw['error'] == 0 and not draw['lost'], (kind, draw)
                assert close_color(draw['pixel'], expected), (kind, expected, draw)
                exported = exported_pixel(worker, tab, draw, expected)
                draws.append(dict(expected=expected, read_pixels=draw['pixel'],
                                  exported=exported))
            assert draws[0]['exported']['frame_crc32'] != draws[1]['exported']['frame_crc32'], kind
            setup['draws'] = draws
            setup['context_loss_restore'] = ('not exercised: extension available'
                                             if setup['context_loss_extension'] else
                                             'unavailable: native extension absent')
        return results
    finally:
        worker.send('close', tab=tab)
        worker.wait(lambda event: event['event'] == 'closed' and event['tab'] == tab)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--renderer', choices=('auto', 'software'), default='software')
    parser.add_argument('--require-webgl', action='store_true',
                        help='Fail unless both WebGL1 and WebGL2 complete the real pixel probes')
    parser.add_argument('--output', type=Path)
    arguments = parser.parse_args()
    binary = arguments.binary.resolve()
    worker = Worker(binary, 'raw', arguments.renderer)
    try:
        results = probe_webgl(worker, require=arguments.require_webgl)
        report = dict(result='PASS', binary=str(binary),
                      binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                      renderer=worker.renderer, renderer_backend=worker.renderer_backend,
                      fixture_sha256=hashlib.sha256(DOCUMENT.encode()).hexdigest(),
                      webgl=results, network_allowed=False,
                      physical_acceleration_verified=False)
        if arguments.output:
            arguments.output.parent.mkdir(parents=True, exist_ok=True)
            arguments.output.write_text(json.dumps(report, indent=2) + '\n')
        print(json.dumps(report))
    finally:
        worker.close()


if __name__ == '__main__':
    main()
