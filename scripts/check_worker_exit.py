#!/usr/bin/env python3
"""Exercise the Linux supervisor with one local demo at a time, without a profile."""
import argparse
from contextlib import suppress
import os
from pathlib import Path
import select
import signal
import subprocess
import tempfile
import time


def process_state(path):
    state, parent, *_ = (path / "stat").read_text().rsplit(")", 1)[1].split()
    return state, int(parent)


def page_worker(host):
    """Pin only our own page worker, excluding the short-lived sandbox probe."""
    deadline = time.monotonic() + 8
    while host.poll() is None and time.monotonic() < deadline:
        for children in Path(f"/proc/{host.pid}/task").glob("*/children"):
            with suppress(FileNotFoundError, ProcessLookupError):
                for pid in map(int, children.read_text().split()):
                    path = Path(f"/proc/{pid}")
                    if (path / "cmdline").read_bytes().split(b"\0")[1:2] != [b"--broker-worker"]:
                        continue
                    fd = os.pidfd_open(pid)
                    try:
                        if process_state(path)[1] == host.pid and (path / "exe").readlink().name == "genez-servo":
                            return path, os.dup(fd)
                    finally:
                        os.close(fd)
        time.sleep(0.02)
    raise RuntimeError("No Servo page worker")


def check_exit(executable, mode):
    with tempfile.TemporaryDirectory() as home:
        env = dict(os.environ, HOME=home, XDG_CONFIG_HOME=home + "/config", XDG_DATA_HOME=home + "/data",
                   XDG_CACHE_HOME=home + "/cache", GENEZ_SERVO_RENDERER="software", GENEZ_SHARED_GPU="0")
        wait = "1200" if mode == "normal" else "12000"
        exited = select.poll()
        host = subprocess.Popen([executable, "--servo", "--size", "640x420", "--wait-ms", wait,
                                 "--web-health", "--demo"], env=env, stdin=subprocess.DEVNULL,
                                stdout=subprocess.DEVNULL)
        fd = None
        try:
            path, fd = page_worker(host)
            exited.register(fd, select.POLLIN)
            if exited.poll(400) or host.poll() is not None:
                raise RuntimeError("Premature exit during startup")
            if mode == "stopped":
                # EOF and cooperative shutdown cannot help a stopped process.
                signal.pidfd_send_signal(fd, signal.SIGSTOP)
                deadline = time.monotonic() + 2
                while process_state(path)[0] != "T":
                    if time.monotonic() >= deadline:
                        raise RuntimeError("Worker did not stop")
                    time.sleep(0.01)
            if mode != "normal":
                host.kill()
            expected = 0 if mode == "normal" else -signal.SIGKILL
            if host.wait(timeout=12) != expected:
                raise RuntimeError(f"Unexpected host status {host.returncode} ({mode})")
            if not exited.poll(2000):
                raise RuntimeError(f"Servo survived its host ({mode})")
            print(f"{mode}: OK")
        finally:
            if fd is not None and not exited.poll(0):
                with suppress(ProcessLookupError):
                    signal.pidfd_send_signal(fd, signal.SIGKILL)
                exited.poll(2000)
            if fd is not None:
                os.close(fd)
            if host.poll() is None:
                host.kill()
                host.wait(timeout=3)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inspector", type=Path)
    args = parser.parse_args()
    for scenario in ("normal", "killed", "stopped"):
        check_exit(args.inspector.resolve(strict=True), scenario)
