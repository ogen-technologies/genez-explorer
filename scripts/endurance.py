"""Local-only fixture and measurements. Nothing runs on import."""
from collections import Counter
from contextlib import contextmanager, suppress
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import math
import os
from pathlib import Path
import re
import selectors
import signal
import statistics
import subprocess
import tempfile
import threading
import time

CONFIGS = ("integrated", "dedicated", "software")
CYCLE = 300
DAY = 86400
FIXTURE = Path(__file__).with_name("qualification_fixture.html")
EVENTS = ("video", "mse", "seek", "resumed", "webaudio", "click", "scroll", "webgl", "webgl2", "error")


def clip(directory):
    path = directory / "clip.webm"
    subprocess.run([
        "ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i",
        "testsrc2=size=480x270:rate=24,drawbox=w=80:h=80:color=white:t=fill:enable='lt(mod(t,1),0.125)'",
        "-f", "lavfi", "-i", "aevalsrc='0.1*sin(2*PI*440*t)*lt(mod(t,1),0.125)':s=48000",
        "-t", "4", "-c:v", "libvpx",
        "-deadline", "realtime", "-threads", "2", "-c:a", "libvorbis", str(path),
    ], check=True, timeout=60)
    segment = directory / "stream.webm"
    subprocess.run([
        "ffmpeg", "-nostdin", "-v", "error", "-i", str(path), "-an", "-c:v", "copy",
        "-live", "1", "-cluster_time_limit", "500", str(segment),
    ], check=True, timeout=30)
    return path.read_bytes(), segment.read_bytes()


def byte_range(header, size):
    if header is None:
        return 0, size
    match = re.fullmatch(r"bytes=(\d{1,12})-(\d{0,12})", header)
    if not match:
        raise ValueError
    start, end = match.groups()
    end = min(int(end)+1, size) if end else size
    if int(start) >= end:
        raise ValueError
    return int(start), end


@contextmanager
def serve(video, segment):
    html = FIXTURE.read_bytes()
    events = Counter()
    lock = threading.Lock()

    def snapshot():
        with lock:
            return dict(events)

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def setup(self):
            super().setup()
            self.connection.settimeout(4)

        def do_GET(self):
            self.respond(True)

        def do_HEAD(self):
            self.respond(False)

        def respond(self, send):
            event = self.path.removeprefix("/event/")
            if self.headers.get("Host") != f"127.0.0.1:{self.server.server_port}":
                return self.send_error(403)
            if self.path == "/media" or re.fullmatch(r"/scene(?:/[0-9]{3})?", self.path):
                data, kind = html, "text/html; charset=utf-8"
            elif self.path == "/clip.webm":
                data, kind = video, "video/webm"
            elif self.path == "/stream.webm":
                data, kind = segment, "video/webm"
            elif self.path == "/file":
                data, kind = b"Genez\n" * 8192, "application/octet-stream"
            elif self.path.startswith("/event/") and event in EVENTS and send:
                with lock:
                    events[event] += 1
                self.send_response(204)
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                return
            else:
                return self.send_error(404)
            try:
                first, end = byte_range(self.headers.get("Range"), len(data))
            except ValueError:
                return self.send_error(416)
            partial = "Range" in self.headers
            self.send_response(206 if partial else 200)
            if partial:
                self.send_header("Content-Range", f"bytes {first}-{end-1}/{len(data)}")
            self.send_header("Content-Type", kind)
            self.send_header("Accept-Ranges", "bytes")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(end-first))
            self.end_headers()
            if send:
                with suppress(ConnectionError):
                    self.wfile.write(data[first:end])

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server.server_port, snapshot
        finally:
            server.shutdown()
            thread.join()


def adapter(node):
    device = Path("/sys/class/drm") / node / "device"
    return ":".join((device / field).read_text().strip().removeprefix("0x")
                    for field in ("vendor", "device"))


def resources(root):
    """Count the whole process tree including short-lived audio helpers when present."""
    stats = Counter()
    pending, seen, devices = [root], set(), set()
    while pending:
        pid = pending.pop()
        if pid in seen:
            continue
        seen.add(pid)
        base = Path("/proc") / str(pid)
        try:
            for task in (base / "task").iterdir():
                with suppress(FileNotFoundError, ProcessLookupError):
                    pending.extend(map(int, (task / "children").read_text().split()))
            fields = (base / "stat").read_text().rsplit(")", 1)[1].split()
            memory = {k: int(v) for k, v in re.findall(
                r"^(Rss|Pss):\s+(\d+)", (base / "smaps_rollup").read_text(), re.M)}
            if len(memory) != 2:
                raise ValueError("Mesures PSS/RSS incomplètes")
            fds = list((base / "fd").iterdir())
            if (base / "comm").read_text().strip() == "genez-servo":
                for fd in fds:
                    with suppress(FileNotFoundError, ProcessLookupError):
                        target = os.readlink(fd)
                        if re.fullmatch("/dev/dri/renderD[0-9]+", target):
                            devices.add(adapter(Path(target).name))
            stats.update(rss_kib=memory["Rss"], pss_kib=memory["Pss"],
                         threads=int(fields[17]), fds=len(fds), processes=1,
                         cpu_ticks=sum(map(int, fields[11:15])))
        except (FileNotFoundError, ProcessLookupError):
            if pid == root:
                raise
    return {**stats, "devices": sorted(devices)}


def samples(proc, duration):
    start = previous = time.monotonic()
    boot = time.clock_gettime(time.CLOCK_BOOTTIME)
    data = b""
    with selectors.DefaultSelector() as selector:
        selector.register(proc.stdout, selectors.EVENT_READ)
        while True:
            now = time.monotonic()
            if time.clock_gettime(time.CLOCK_BOOTTIME) - boot - (now-start) > 2:
                raise ValueError("Mise en veille pendant la mesure")
            if now - previous > (20 if previous != start else 60) or now-start > duration+75:
                raise TimeoutError("Mesures interrompues ou navigateur bloqué")
            if not selector.select(1):
                continue
            block = os.read(proc.stdout.fileno(), 65536)
            if not block:
                raise ValueError("Fermeture prématurée du navigateur")
            data += block
            while b"\n" in data:
                line, data = data.split(b"\n", 1)
                item = json.loads(line)
                if item["schema"] != 1 or item["failure"] is not False:
                    raise ValueError(f"Échec du scénario à {item['second']} s ({item.get('reason')})")
                previous = time.monotonic()
                # The last line can be drained after the OS has already reaped the host.
                if not item["complete"]:
                    item.update(resources(proc.pid))
                yield item
                if item["complete"]:
                    return
            if len(data) > 65536:
                raise ValueError("Mesure trop volumineuse")


class Summary:
    def __init__(self, config, duration):
        self.config, self.duration = config, duration
        self.elapsed, self.complete = 0, False
        self.last = self.cycles = self.swaps = self.input_count = self.lost = 0
        self.devices, self.renderers = set(), set()
        self.idle, self.after, self.input_samples = [], [], []
        self.before = None
        self.peaks = Counter()
        self.previous_events = Counter()
        self.reset_cycle()

    def reset_cycle(self):
        self.max_tabs = self.max_pages = self.swaps = self.input_count = 0
        self.video_pipe = self.presented = False
        self.idle.clear()

    def add(self, sample):
        second = sample["second"]
        elapsed = sample["elapsed"]
        if (self.complete or sample["schema"] != 1 or sample["failure"] is not False
                or type(sample["complete"]) is not bool):
            raise ValueError("Mesure invalide ou postérieure à la fin")
        if (type(second) is not int or not self.last < second <= self.last + 10
                or type(elapsed) not in (int, float) or not math.isfinite(elapsed)
                or not self.elapsed < elapsed <= self.elapsed + (20 if self.last else 60)
                or not second <= elapsed <= second + 75):
            raise ValueError("Chronologie incomplète")
        self.last, self.elapsed, self.complete = second, elapsed, sample["complete"]
        if self.complete != (second >= self.duration):
            raise ValueError("Fin d’essai incohérente")
        if second // CYCLE > self.cycles:
            self.finish_cycle(Counter(sample["events"]))
        if sample["complete"]:
            if second < self.duration or self.cycles * CYCLE != self.duration:
                raise ValueError("Durée incomplète")
            return
        phase = second % CYCLE
        self.max_tabs = max(self.max_tabs, sample["tabs"])
        self.max_pages = max(self.max_pages, sample["pages"])
        for key in ("rss_kib", "pss_kib", "fds", "threads", "processes", "cpu_cache", "gpu_pool"):
            minimum = 0 if key in ("cpu_cache", "gpu_pool") else 1
            if type(sample[key]) is not int or sample[key] < minimum:
                raise ValueError(f"Mesure de ressources invalide ({key})")
            self.peaks[key] = max(self.peaks[key], sample[key])
        self.lost += sample.get("lost", 0)
        self.devices.update(sample["devices"])
        if self.config != "software" and 20 <= phase <= 55:
            require_device(self.config, self.devices)
        if sample["backend"] is not None or 20 <= phase <= 55 or 80 <= phase <= 115:
            expected = "Software" if self.config == "software" else "Hardware"
            if (sample["backend"] != expected or sample["sandboxed"] is not True
                    or not isinstance(sample["renderer"], str) or not sample["renderer"].strip()):
                raise ValueError("Moteur inattendu, repli logiciel ou confinement absent")
            self.renderers.add(sample["renderer"])
        if 80 <= phase <= 120 and sample["audio"] == "fdsink":
            self.video_pipe = True
        stages = sample["stages"]
        if sample["external"] and (stages.get("Direct") or stages.get("Blit")):
            self.presented = True
        self.swaps += stages.get("AfterSwap", {}).get("n", 0)
        if "InputToNextSwap" in stages:
            self.input_count += stages["InputToNextSwap"]["n"]
            self.input_samples.append(stages["InputToNextSwap"]["p95_us"])
        if 255 <= phase <= 295:
            if sample["tabs"] != 1 or sample["pages"] != 1:
                raise ValueError("Pages conservées après fermeture")
            self.idle.append(sample)

    def finish_cycle(self, events):
        if not self.previous_events <= events:
            raise ValueError("Compteurs d’événements incohérents")
        current = events - self.previous_events
        self.previous_events = events
        if current["error"] or current["video"] < 3 or not all(
                current[name] for name in ("scroll", "click", "webaudio", "mse", "seek", "resumed")):
            raise ValueError(f"Interactions ou média incomplets au cycle {self.cycles+1}")
        if (self.max_tabs != 24 or self.max_pages < 2 or not self.video_pipe or
                self.swaps == 0 or self.input_count == 0 or len(self.idle) < 6):
            raise ValueError("Cycle incomplet (onglets, PCM, présentation, entrées ou mémoire)")
        if self.config != "software" and not (
                self.presented and current["webgl"] and current["webgl2"]):
            raise ValueError("Surface GPU, WebGL ou WebGL 2 non confirmés")
        self.after = {k: statistics.median(s[k] for s in self.idle)
                      for k in ("pss_kib", "fds", "threads", "processes")}
        self.cycles += 1
        if self.cycles == 2:
            self.before = self.after
        self.reset_cycle()

    def result(self):
        if not self.complete or self.cycles != self.duration // CYCLE or self.last < self.duration:
            raise ValueError("Scénario interrompu")
        if self.config != "software":
            require_device(self.config, self.devices)
        if self.before:
            for key, floor in (("pss_kib", 65536), ("fds", 8), ("threads", 8), ("processes", 0)):
                reference = self.before[key]
                if self.after[key] - reference > max(floor, reference * 0.1):
                    raise ValueError(f"Croissance excessive de {key}")
        return dict(cycles=self.cycles, seconds=self.duration, peaks=dict(self.peaks),
                    baseline=self.before, final=self.after, events=dict(self.previous_events),
                    devices=sorted(self.devices), renderers=sorted(self.renderers), lost=self.lost,
                    median_window_input_p95_us=statistics.median(self.input_samples))


def replay(path, config):
    """Recalculate all metrics from the journal, using the live validation rules."""
    summary = Summary(config, DAY)
    with path.open("rb") as stream:
        while line := stream.readline(65537):
            if len(line) > 65536 or not line.endswith(b"\n"):
                raise ValueError("Mesure excessive ou tronquée")
            summary.add(json.loads(line))
    return summary.result()


def require_device(config, devices):
    vendors = {"integrated": ("8086", "1002"), "dedicated": ("1002", "10de")}
    if (len(devices) != 1 or not re.fullmatch(r"[a-f0-9]{4}:[a-f0-9]{4}", next(iter(devices)))
            or next(iter(devices)).split(":")[0] not in vendors[config]):
        raise ValueError("GPU non identifié ou incompatible avec la configuration")


def environment(config, directory):
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("GENEZ_", "LD_", "GST_")) and not k.lower().endswith("_proxy")}
    if config == "software":
        env["LIBGL_ALWAYS_SOFTWARE"] = "1"
    else:
        env.pop("LIBGL_ALWAYS_SOFTWARE", None)
    if "XAUTHORITY" not in env and (Path.home() / ".Xauthority").is_file():
        env["XAUTHORITY"] = str(Path.home() / ".Xauthority")
    for key in ("HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "TMPDIR"):
        (directory / key).mkdir(mode=0o700)
        env[key] = str(directory / key)
    env.update(GENEZ_RENDER_TRACE="1", GENEZ_QUALIFICATION="1",
               GENEZ_SERVO_RENDERER="software" if config == "software" else "auto")
    return env


def run(binary, config, duration, log):
    summary = Summary(config, duration)
    with tempfile.TemporaryDirectory(prefix="genez-local-") as directory, log.open("x") as output:
        root = Path(directory)
        with serve(*clip(root)) as (port, events):
            proc = subprocess.Popen([binary, "--qualification-local", str(port), str(duration)],
                                    env=environment(config, root), start_new_session=True,
                                    stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
            start = time.monotonic()
            try:
                for sample in samples(proc, duration):
                    sample["events"] = events()
                    sample["elapsed"] = round(time.monotonic()-start, 3)
                    print(json.dumps(sample, separators=(",", ":")), file=output, flush=True)
                    summary.add(sample)
                    if sample["second"] % CYCLE == 0:
                        print(f"{sample['second']} / {duration} s", flush=True)
                if proc.wait(timeout=15) or time.monotonic()-start < duration:
                    raise ValueError("Sortie anormale ou durée réelle insuffisante")
                return summary.result()
            finally:
                with suppress(ProcessLookupError):
                    os.killpg(proc.pid, signal.SIGKILL)
                proc.wait()
                proc.stdout.close()
