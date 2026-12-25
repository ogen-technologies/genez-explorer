"""These tests require QtCore only, never a browser, network or camera."""

from pathlib import Path
import json
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from PyQt6.QtCore import QUrl
from policy import MAX_FRAME_BYTES, MAX_URL_BYTES, LaunchPipe, Preferences, origin


def frame(url, **changes):
    prefs = {"version": 1, "languages": ["fr-CA", "fr", "en"], "user_agent": "Genez/0.8 Custom",
             "dnt": False, "gpc": False}
    prefs.update(changes)
    return (json.dumps([url, prefs], ensure_ascii=False) + "\n").encode()


class BoundaryTests(unittest.TestCase):
    def test_fragmented_utf8_and_origin_display(self):
        packet = frame("https://é.test:443/foo?bar=2#token")
        reader = LaunchPipe()
        split = packet.index("é".encode()) + 1
        self.assertIsNone(reader.feed(packet[:split]))
        url, prefs = reader.feed(packet[split:])
        self.assertEqual(origin(url), "https://xn--9ca.test")
        self.assertEqual(url.fragment(), "token")
        self.assertEqual(prefs, Preferences(("fr-CA", "fr", "en"), "Genez/0.8 Custom"))
        self.assertEqual(origin(QUrl("https://[::1]:8443/path")), "https://[::1]:8443")
        with self.assertRaises(ValueError):
            reader.feed(packet)

    def test_only_permission_panel_requests_can_follow_launch(self):
        packet = frame("https://example.test/room?key=offline")
        for split in (0, 1, len(packet) - 1):
            reader = LaunchPipe()
            if split:
                self.assertIsNone(reader.feed(packet[:split]))
            url, _ = reader.feed(packet[split:] + b"??")
            self.assertEqual(url.query(), "key=offline")
            self.assertTrue(reader.show_permissions)
            self.assertIsNone(reader.feed(b"?"))
            self.assertTrue(reader.show_permissions)
            for bad in (packet, b"?grant", b"!", b"\n", b"?\x00", b""):
                with self.assertRaises(ValueError):
                    reader.feed(bad)

    def test_only_one_strict_https_frame(self):
        for value in ("", "https://x:0/", "http://x/", "file:///tmp/", "javascript:alert(1)",
                      "https://foo\\@example.test", "https://x/a b", "https://@x",
                      "https://user:x@host.test", "https://x\nhttps://y", "https://x\r",
                      "https://x/\x00", "https://x/" + "x"*MAX_URL_BYTES, 12):
            with self.subTest(value=str(value)[:25]), self.assertRaises(ValueError):
                LaunchPipe().feed(frame(value))
        good = frame("https://x/")
        for bad in (b"\n", b"https://x\xff\n", good + good, good + b"x",
                    b"x"*(MAX_FRAME_BYTES + 1), b"{}\n", b"https://x/\n",
                    good.replace(b'"dnt": false', b'"dnt": true, "dnt": false')):
            with self.subTest(bad=bad[:25]), self.assertRaises(ValueError):
                LaunchPipe().feed(bad)

    def test_only_bounded_typed_preferences_can_reach_the_profile(self):
        for changes in ({"version": True}, {"version": 2}, {"dnt": 1}, {"gpc": "yes"},
                        {"languages": []}, {"languages": ["fr", "FR"]}, {"languages": ["fr;X"]},
                        {"languages": ["en\r\nX: 1"]}, {"user_agent": "Agent\r\nX: injected"},
                        {"user_agent": "a"*257}, {"user_agent": 1}, {"allow_microphone": True}):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                LaunchPipe().feed(frame("https://x/", **changes))


if __name__ == "__main__":
    unittest.main()
