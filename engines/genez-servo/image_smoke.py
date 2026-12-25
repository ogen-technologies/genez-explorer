#!/usr/bin/env python3
"""Exercise the real worker's independent image channel (Linux, no GPU required).

Unlike the unit tests, this requires permission to create a private socketpair.
Run against the rebuilt worker from a normal Ubuntu user session.
"""
import argparse
import array
import json
import os
from pathlib import Path
import queue
import socket
import struct
import subprocess
import tempfile
import threading
import time


class Worker:
    def __init__(self, executable):
        self.channel, child_channel = socket.socketpair()
        self.channel.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 16384)
        self.channel.settimeout(10)
        self.log = tempfile.TemporaryFile()
        environment = os.environ.copy()
        environment.update(GENEZ_IMAGE_FD=str(child_channel.fileno()),
                           GENEZ_SERVO_RENDERER="software", GENEZ_AUDIO_SINK="fakesink")
        environment.pop("GENEZ_GPU_BOOTSTRAP", None)
        self.process = subprocess.Popen([str(executable)], stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, stderr=self.log,
                                        env=environment, pass_fds=(child_channel.fileno(),))
        child_channel.close()
        self.messages = queue.Queue(256)
        threading.Thread(target=self._control_reader, daemon=True).start()

    def _control_reader(self):
        try:
            for line in self.process.stdout:
                self.messages.put(json.loads(line))
        except Exception as error:
            self.messages.put(error)
        self.messages.put(EOFError("Worker control channel closed"))

    def send(self, identifier, command, **fields):
        self.process.stdin.write(json.dumps(dict(id=identifier, command=command, **fields)).encode() + b"\n")
        self.process.stdin.flush()

    def expect(self, predicate, timeout=10):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            message = self.messages.get(timeout=max(0.001, deadline-time.monotonic()))
            if isinstance(message, Exception):
                raise message
            if message.get("event") in ("frame_raw", "frame_delta"):
                raise AssertionError("Pixels escaped onto the control channel")
            if message.get("event") == "error":
                raise AssertionError(message)
            if predicate(message):
                return message
        raise TimeoutError("Expected control event was not received")

    def receive_image(self):
        first, ancillary, flags, _ = self.channel.recvmsg(1, socket.CMSG_SPACE(5 * array.array("i").itemsize),
                                                         socket.MSG_CMSG_CLOEXEC)
        descriptors = []
        try:
            for level, kind, data in ancillary:
                if level != socket.SOL_SOCKET or kind != socket.SCM_RIGHTS:
                    raise AssertionError("Unexpected image ancillary data")
                values = array.array("i")
                values.frombytes(data)
                descriptors.extend(values)
            if flags & (socket.MSG_CTRUNC | socket.MSG_TRUNC):
                raise AssertionError("Truncated image descriptors")
            prefix = first + self._read_exact(15)
            magic, version, fd_count, header_length, length = struct.unpack("<4sHHII", prefix)
            if magic != b"GZIM" or version != 1 or fd_count != len(descriptors):
                raise AssertionError("Invalid image framing")
            if header_length > 65536 or length > 32 * 1024 * 1024:
                raise AssertionError("Unbounded image packet")
            header = json.loads(self._read_exact(header_length))
            return header, self._read_exact(length)
        finally:
            for descriptor in descriptors:
                os.close(descriptor)

    def _read_exact(self, length):
        result = bytearray(length)
        view = memoryview(result)
        position = 0
        while position < length:
            count = self.channel.recv_into(view[position:])
            if not count:
                raise EOFError("Truncated image packet")
            position += count
        return result

    def close(self):
        try:
            if self.process.poll() is None:
                self.send(100, "shutdown")
                self.process.wait(timeout=5)
        finally:
            if self.process.poll() is None:
                self.process.kill()
                self.process.wait(timeout=5)
            self.channel.close()
            self.log.seek(0)
            diagnostic = self.log.read(65536).decode(errors="replace")
            self.log.close()
        return diagnostic


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("worker", type=Path)
    arguments = parser.parse_args()
    worker = Worker(arguments.worker.resolve())
    failure = None
    try:
        ready = worker.expect(lambda message: message.get("event") == "ready")
        assert ready.get("image_channel") is True, ready
        assert ready.get("external_begin_frame") is True, ready
        worker.send(2, "configure_presentation", external_clock=True, refresh_millihertz=59940)
        worker.expect(lambda message: message.get("event") == "accepted" and message.get("id") == 2)
        worker.send(3, "open", tab=1, url="https://fixture.test/image-channel", width=640, height=480,
                    html="<!doctype html><style>html,body{margin:0;background:#ec233f}h1{color:white}</style><h1>Genez image channel</h1>")
        worker.expect(lambda message: message.get("event") == "accepted" and message.get("id") == 3)
        worker.expect(lambda message: message.get("event") == "load" and message.get("status", "").lower() == "complete")
        worker.send(4, "begin_frame", sequence=1)
        worker.send(5, "snapshot_raw", tab=1)
        worker.send(6, "ping")
        # 1.2 MB cannot fit into this unread private socket. A pong arriving
        # first proves that its blocked image writer does not hold the owner.
        started = time.monotonic()
        worker.expect(lambda message: message.get("event") == "pong" and message.get("id") == 6, timeout=3)
        pong_seconds = time.monotonic() - started
        header, pixels = worker.receive_image()
        assert header.get("event") == "frame_raw" and header.get("id") == 5, header
        assert (header.get("width"), header.get("height"), header.get("format")) == (640, 480, "rgba8"), header
        assert header.get("byte_len") == len(pixels) == 640 * 480 * 4
        worker.send(7, "snapshot_delta", tab=1, base_id=None)
        header, pixels = worker.receive_image()
        assert header.get("event") == "frame_delta" and header.get("id") == 7, header
        assert header.get("base_id") is None and header.get("byte_len") == len(pixels) == 640 * 480 * 4, header
        worker.send(8, "ping")
        worker.expect(lambda message: message.get("event") == "pong" and message.get("id") == 8)
        print(json.dumps({"control_during_blocked_image_ms": round(pong_seconds * 1000, 2),
                          "raw_bytes": len(pixels), "clock_millihertz": 59940,
                          "transport": "private-unix-stream-v1", "gpu_validated": False}))
    except BaseException as error:
        failure = error
    diagnostic = worker.close()
    if failure is not None:
        if diagnostic:
            print(diagnostic)
        raise failure


if __name__ == "__main__":
    main()
