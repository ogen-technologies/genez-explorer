"""Start the real one-shot companion with a disposable HOME and loopback only."""

import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import unittest


ENTRY = Path(__file__).resolve().parents[1] / "main.py"


def frame(url):
    return (json.dumps([url, {"version": 1, "languages": ["fr-FR"], "user_agent": None,
                              "dnt": True, "gpc": True}]) + "\n").encode()


@unittest.skipUnless(os.environ.get("GENEZ_TEST_WEBENGINE") == "1", "Opt-in GUI runtime test")
class Lifecycle(unittest.TestCase):
    def helper(self):
        env = dict(os.environ, QT_QPA_PLATFORM="offscreen", QT_QUICK_BACKEND="software")
        # A development sysroot may provide the Qt modules through PYTHONPATH.
        # The installed launcher additionally sets Python's isolated (-I) mode.
        return subprocess.Popen([sys.executable, "-B", ENTRY], stdin=subprocess.PIPE, env=env)

    def test_insecure_start_rejected(self):
        with self.helper() as child:
            child.communicate(frame("http://example.test/"), timeout=10)
            self.assertEqual(child.returncode, 2)

    def test_pipe_closure_stops_inflight_session(self):
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen(1)
            listener.settimeout(8)
            port = listener.getsockname()[1]
            with self.helper() as child:
                try:
                    child.stdin.write(frame(f"https://127.0.0.1:{port}/"))
                    child.stdin.flush()
                    # Never finish the TLS handshake. The helper must shut
                    # down even while its page awaits an incomplete response.
                    conn, _ = listener.accept()
                    with conn:
                        self.assertIsNone(child.poll())
                        child.stdin.write(b"??")
                        child.stdin.flush()
                        with self.assertRaises(subprocess.TimeoutExpired):
                            child.wait(timeout=0.25)
                        child.stdin.close()
                        self.assertEqual(child.wait(timeout=5), 0)
                finally:
                    if child.poll() is None:
                        child.kill()


if __name__ == "__main__":
    unittest.main()
