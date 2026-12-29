#!/usr/bin/env python3
"""Regression checks for real HTTP, document teardown and filtered page IPC."""
import argparse
import gzip
from pathlib import Path

from render_bench import png_top_left
from render_fixture import inspect_png, serve
from standard_network_smoke import FixtureHandler

ROOT = Path(__file__).resolve().parents[3]
GREEN = [32, 149, 92, 255]

# A Unicode scalar straddles the 64 KiB boundary between members.
PARTS = (b'{"text":"' + b'a' * 65526 + b'\xc3', b'\xa9","hits":', b'42}')


def zstd_frame(data):
    """Single-segment Zstandard frame containing one raw final block."""
    size = len(data)
    return (b'\x28\xb5\x2f\xfd\xa0' + size.to_bytes(4, 'little')
            + (size * 8 + 1).to_bytes(3, 'little') + data)


PRELUDE = """<!doctype html><meta charset=utf-8><style>html{background:#9e2626}</style>
<body><script>
function pass(){document.documentElement.style.background='#20955c'}
"""
NATIVE = """
(async () => {
    localStorage.setItem('test','session');
    document.cookie='fixture=1; SameSite=Lax';
    if (!document.cookie.includes('fixture=1') || localStorage.test !== 'session') return;
    for (const codec of ['plain', 'gzip', 'zstd']) {
        const response = await fetch('PEER/' + codec, {
            method:'POST', headers:{'Content-Type':'application/json'}, body:'{}'
        });
        const result = await response.json();
        if (result.hits !== 42 || result.text !== 'a'.repeat(65526) + 'é') return;
    }
    try { await fetch('PEER/denied'); return; } catch {}
    pass();
})();
</script>"""
FILTERED = """
(async () => {
    if (navigator.cookieEnabled) return;
    try { void window.localStorage; return; } catch (e) { if(e.name !== 'SecurityError') return; }
    try { await fetch('/query',{method:'POST',body:'{}'}); return; } catch {}
    const reads = Array.from({length:COUNT}, (_,i) => fetch('/read/COUNT/'+i).then(r=>r.text()));
    if ((await Promise.all(reads)).every(v => v==='ok')) pass();
})();
</script>"""
FRAME = """
const child = document.createElement('iframe');
let state = 0;
window.onmessage = e => {
    if (e.source !== child.contentWindow || e.origin !== location.origin) return;
    if (state === 0 && e.data) {
        state = 1;
        child.style.display = 'none';
    } else if (state === 1 && !e.data) {
        state = 2;
        child.style.display = 'block';
    } else if (state === 2 && e.data) {
        state = 3;
        child.style.display = 'none';
        setTimeout(() => { child.remove(); setTimeout(pass, 150); }, 200);
    }
};
child.src = '/child';
document.body.append(child);
</script>"""
CHILD = """<!doctype html><div>widget</div><script>
new IntersectionObserver(([entry]) => parent.postMessage(
    entry.isIntersecting && entry.intersectionRatio > 0, location.origin)
).observe(document.querySelector('div'));
</script>"""


class Handler(FixtureHandler):
    def do_GET(self):
        import time
        if self.path == '/native':
            self.reply(PRELUDE + NATIVE.replace('PEER', self.server.secondary.origin))
        elif self.path in ('/burst', '/slow'):
            count = 24 if self.path == '/burst' else 2
            self.reply(PRELUDE + FILTERED.replace('COUNT', str(count)))
        elif self.path == '/frame':
            self.reply(PRELUDE + FRAME)
        elif self.path == '/child':
            self.reply(CHILD)
        elif self.path.startswith('/read/'):
            time.sleep(8.5 if self.path.startswith('/read/2/') else .12)
            self.reply('ok', 'text/plain')
        else:
            self.reply('', status=404)

    def cors(self):
        return [('Access-Control-Allow-Origin', self.server.primary.origin)]

    def do_OPTIONS(self):
        self.reply('', headers=self.cors() + [
            ('Access-Control-Allow-Methods', 'POST'),
            ('Access-Control-Allow-Headers', 'Content-Type'),
        ], status=204)

    def do_POST(self):
        if self.headers.get("Content-Length") != "2" or self.rfile.read(2) != b"{}":
            return self.reply('', status=403)
        if self.path == '/plain':
            return self.reply(b''.join(PARTS), 'application/json', self.cors())
        encode = {'/zstd': zstd_frame, '/gzip': gzip.compress}.get(self.path)
        if not encode:
            return self.reply('', status=403)
        self.reply(b''.join(map(encode, PARTS)), 'application/json',
                   self.cors() + [('Content-Encoding', self.path[1:])])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=ROOT / 'target/debug/genez-inspect')
    parser.add_argument('--repeat', type=int, default=1, choices=range(1, 11))
    args = parser.parse_args()
    with serve(handler=Handler) as main_server, serve(handler=Handler) as peer:
        main_server.secondary, peer.primary = peer, main_server
        cases = [('standard', 'native', 1800), ('balanced', 'native', 1800),
                 ('standard', 'frame', 2200), ('balanced', 'frame', 2200),
                 *[('filtered', 'burst', 3200)] * args.repeat, ('filtered', 'slow', 11000)]
        for mode, path, delay in cases:
            png = inspect_png(args.binary.resolve(), main_server.origin + '/' + path,
                              (480, 320), delay, protection=mode)
            pixel = png_top_left(png)
            assert pixel == GREEN, (mode, path, pixel)
            print(f'PASS {mode} {path}', flush=True)


if __name__ == '__main__':
    main()
