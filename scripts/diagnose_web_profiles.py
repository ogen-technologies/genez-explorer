#!/usr/bin/env python3
"""Compare Genez desktop profiles on loopback. No external service or account."""

import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "engines/genez-servo/tests"))
from render_fixture import serve
from standard_network_smoke import FixtureHandler


PAGE = """<!doctype html><meta charset=utf-8><title>Genez · Profils</title>
<style>body{font:20px/1.5 sans-serif;margin:24px}button{font:inherit}
nav a{margin-right:20px}iframe{display:block;width:300px;height:80px}</style>
<nav><a href="/">Fonctions</a><a href="/burst">24 lectures</a>
<a href="/slow">Deux lectures lentes</a><a href="/frame">Cadre</a></nav>
<p id="result">En attente du script…</p>
"""

CAPABILITIES = """
<button id="popup">Essayer une fenêtre auxiliaire</button>
<script>
const result = document.getElementById('result');
result.textContent = '';
function show(name, value) {
    const line = document.createElement('div');
    line.textContent = name + ' · ' + value;
    result.append(line);
}
async function check(name, run) {
    try { show(name, await run()) } catch (e) { show(name, e.name) }
}
for (const key of ['localStorage', 'sessionStorage']) check(key, () => typeof window[key]);
show('Cookies annoncés', navigator.cookieEnabled);
show('IndexedDB', typeof indexedDB);
show('MediaSource', typeof MediaSource);
show('EME', typeof navigator.requestMediaKeySystemAccess);
check('GET local', async () => (await fetch('/ok')).text());
check('GET avec CORS', async () => (await fetch('PEER/ok')).text());
check('GET sans autorisation CORS', async () => (await fetch('PEER/denied')).text());
check('POST local', async () => (await fetch('/query', {method:'POST', body:'{}'})).text());
check('POST JSON avec prévol CORS', async () => {
    const res = await fetch('PEER/query', {
        method:'POST', headers:{'Content-Type':'application/json'}, body:'{}'
    });
    return (await res.json()).count;
});
document.getElementById('popup').onclick = () => {
    const aux = window.open('about:blank', '_blank');
    show('window.open', aux ? 'ouverte' : 'null');
    if (aux) aux.close();
};
</script>"""

READS = """
<script>
const result = document.getElementById('result');
let ok = 0, failed = 0;
const count = COUNT;
function update() {
    result.textContent = count + ' GET · ' + ok + ' réussites · ' + failed + ' échecs';
}
update();
for (let i = 0; i < count; i++) {
    fetch('/read/' + count + '/' + i).then(r => r.text()).then(text => {
        if (text === 'ok') ok++; else failed++;
    }).catch(() => failed++).finally(update);
}
</script>"""

FRAME = """
<button onclick="frame.style.display='none'">Masquer</button>
<button onclick="frame.remove()">Retirer</button>
<button onclick="document.getElementById('result').textContent='Page active'">Vérifier la page</button>
<iframe id="child" src="/child"></iframe>
<script>
const frame = document.getElementById('child');
document.getElementById('result').textContent = 'Attendre la mention « visible » dans le cadre.';
</script>"""

CHILD = """<!doctype html><div>En attente</div><script>
const target = document.querySelector('div');
new IntersectionObserver(([entry]) => {
    target.textContent = entry.isIntersecting ? 'visible' : 'hors champ';
}).observe(target);
</script>"""


class ProfileHandler(FixtureHandler):
    """Use only the two local origins. Do not collect cookies or request bodies."""

    protocol_version = "HTTP/1.0"

    def valid_host(self):
        return self.headers.get("Host") == f"127.0.0.1:{self.server.server_port}"

    def do_GET(self):
        if not self.valid_host():
            return self.reply("", status=403)
        if self.path == "/":
            return self.reply(PAGE + CAPABILITIES.replace("PEER", self.server.secondary.origin))
        if self.path in ("/burst", "/slow"):
            count = 24 if self.path == "/burst" else 2
            return self.reply(PAGE + READS.replace("COUNT", str(count)))
        if self.path == "/frame":
            return self.reply(PAGE + FRAME)
        if self.path == "/child":
            return self.reply(CHILD)
        if self.path in ("/ok", "/denied"):
            return self.reply("ok", "text/plain", self.cors() if self.path == "/ok" else ())
        if self.path in self.server.delays:
            time.sleep(self.server.delays[self.path])
            return self.reply("ok", "text/plain")
        self.reply("", status=404)

    def cors(self):
        return [("Access-Control-Allow-Origin", self.server.primary.origin)]

    def do_OPTIONS(self):
        if not self.valid_host() or self.path != "/query":
            return self.reply("", status=403)
        self.reply("", headers=self.cors() + [
            ("Access-Control-Allow-Methods", "POST"),
            ("Access-Control-Allow-Headers", "Content-Type"),
        ], status=204)

    def do_POST(self):
        if (not self.valid_host() or self.path != "/query"
                or self.headers.get("Origin") != self.server.primary.origin
                or self.headers.get("Content-Length") != "2" or self.rfile.read(2) != b"{}"):
            return self.reply("", status=403)
        self.reply('{"count":3}', "application/json", self.cors())


if __name__ == "__main__":
    with serve(handler=ProfileHandler) as main, serve(handler=ProfileHandler) as peer:
        for server in (main, peer):
            server.primary = main
            server.secondary = peer
            server.delays = {f"/read/{n}/{i}": delay
                             for n, delay in ((24, .12), (2, 8.5)) for i in range(n)}
        print(main.origin, flush=True)
        try:
            input("Entrée pour arrêter les deux serveurs locaux. ")
        except (EOFError, KeyboardInterrupt):
            pass
