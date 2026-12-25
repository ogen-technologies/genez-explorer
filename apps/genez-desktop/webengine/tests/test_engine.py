"""Opt-in synthetic tests. Run in a separate process with a disposable HOME.

GENEZ_TEST_WEBENGINE=1 python3 -B tests/test_engine.py
Requires Qt 6.10+ WebEngine, OpenSSL and Chromium sandbox support. No hardware capture.
"""

import json
from http.server import BaseHTTPRequestHandler, HTTPServer
import os
from pathlib import Path
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import unittest

if __name__ != "__main__" or os.environ.get("GENEZ_TEST_WEBENGINE") != "1":
    raise unittest.SkipTest("Explicit isolated WebEngine run required")

if any(name in os.environ for name in ("QTWEBENGINE_DISABLE_SANDBOX", "QTWEBENGINE_REMOTE_DEBUGGING")):
    raise RuntimeError("Tests require a sandboxed engine without remote debugging")
os.environ.update(QT_QPA_PLATFORM="offscreen", QT_QUICK_BACKEND="software",
                  QTWEBENGINE_CHROMIUM_FLAGS="--enable-blink-features=RTCRtpScriptTransform "
                  "--use-fake-device-for-media-stream --mute-audio --disable-gpu")
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from PyQt6.QtCore import QCoreApplication, QSize, QTimer, QStringListModel, Qt, QUrl
from PyQt6 import sip
from PyQt6.QtWidgets import QApplication, QWidget
from PyQt6.QtWebEngineCore import QWebEnginePage, QWebEnginePermission, QWebEngineSettings, QWebEngineUrlRequestInterceptor
from policy import Preferences
from window import SiteWindow, initial_size
from access_panel import InputMonitor, input_level
from permissions import ConsentDialog, Kind, LABELS


class Offline(QWebEngineUrlRequestInterceptor):
    def interceptRequest(self, info):
        if info.requestUrl().scheme() not in ("data", "blob"):
            info.block(True)


class Engine(unittest.TestCase):
    def requires_playback_gesture(self):
        return self.window.page.settings().testAttribute(
            QWebEngineSettings.WebAttribute.PlaybackRequiresUserGesture
        )

    @classmethod
    def setUpClass(cls):
        QCoreApplication.setAttribute(Qt.ApplicationAttribute.AA_ShareOpenGLContexts)
        InputMonitor.commands = ()  # Never read host mixer settings in fixtures.
        cls.app = QApplication(["genez-explorer"])
        cls.app.setQuitOnLastWindowClosed(False)

    def wait(self, ready, limit=4):
        until = time.monotonic() + limit
        while not ready():
            self.assertLess(time.monotonic(), until, "WebEngine test timed out")
            self.app.processEvents()
            time.sleep(.005)

    def setUp(self):
        self.site = QUrl("https://example.test/")
        self.window = SiteWindow(self.site)
        self.addCleanup(self.window.shutdown)
        self.window.page.setAudioMuted(True)
        self.window.show()
        self.window.activateWindow()
        # setHtml navigates to a generated data: URL. Admit only the fixture,
        # reject all network loads and restore the normal navigation policy.
        self.offline = Offline()
        self.window.profile.setUrlRequestInterceptor(self.offline)
        self.window.open_site = self.fixture
        self.fixture()
        self.wait(lambda: self.window.access.ready and self.window.isActiveWindow())

    def fixture(self):
        page = self.window.page
        original = page.acceptNavigationRequest
        page.acceptNavigationRequest = lambda url, *_: url.scheme() == "data"
        def loaded(ok):
            page.acceptNavigationRequest = original
            page.loadFinished.disconnect(loaded)
        page.loadFinished.connect(loaded)
        page.setHtml("<p>Local fixture</p>", self.site)

    def js(self, code):
        result = []
        self.window.page.runJavaScript(code, result.append)
        self.wait(lambda: result)
        return result[0]

    def test_initial_window_fits_the_desktop_and_leaves_space_for_fixed_navigation(self):
        self.assertEqual(initial_size(QSize(1920, 1040)), QSize(1160, 920))
        self.assertEqual(initial_size(QSize(1024, 768)), QSize(1008, 720))

    def test_permission_dialog_uses_the_native_language_and_defaults_to_deny(self):
        english = os.environ.get("GENEZ_UI_LANGUAGE") == "en"
        label = LABELS[Kind.MediaAudioVideoCapture]
        self.assertEqual(label, "Microphone and camera" if english else "Microphone et caméra")
        prompt = ConsentDialog(self.window, "https://example.test", label)
        self.addCleanup(prompt.reject)
        self.assertEqual(prompt.no.text(), "Deny" if english else "Refuser")
        self.assertEqual(prompt.yes.text(), "Allow" if english else "Autoriser")
        self.assertTrue(prompt.no.isDefault())
        self.assertEqual(self.window.local_peers.text(), "Local WebRTC" if english else "WebRTC local")

    def test_private_context_and_frame_boundaries(self):
        self.assertTrue(self.window.profile.isOffTheRecord())
        page = self.window.page
        for other in ("http://example.test", "https://other.test", "https://example.test:444",
                      "https://fake@example.test", "file:///tmp", "javascript:void(0)"):
            for top in (False, True):
                self.assertFalse(page.acceptNavigationRequest(QUrl(other), None, top))
        self.assertTrue(page.acceptNavigationRequest(QUrl("https://example.test:443/x"), None, True))

    def test_profile_preferences_reach_the_first_request_without_changing_other_windows(self):
        received = []

        class Capture(BaseHTTPRequestHandler):
            def do_GET(self):
                received.append(self.headers)
                self.send_response(200)
                self.send_header("Content-Type", "text/plain")
                self.end_headers()
                self.wfile.write(b"ok")

            def log_message(self, *_):
                pass

        with HTTPServer(("127.0.0.1", 0), Capture) as server:
            server.timeout = 4
            address = QUrl(f"http://127.0.0.1:{server.server_port}/")
            preferences = Preferences(("fr-CA", "fr", "en"), "Genez/0.8 Custom", True, True)
            test = SiteWindow(self.site, preferences)
            # Test only the header writer on loopback. Keep the companion's
            # HTTPS-only navigation and certificate checks intact.
            class Loopback(QWebEngineUrlRequestInterceptor):
                def interceptRequest(self, info):
                    if info.requestUrl() == address:
                        test.requests.apply_signals(info)
                    else:
                        info.block(True)

            local = Loopback()
            test.profile.setUrlRequestInterceptor(local)
            page = QWebEnginePage(test.profile)
            worker = threading.Thread(target=server.handle_request, daemon=True)
            worker.start()
            try:
                page.load(address)
                self.wait(lambda: received)
                headers = received[0]
                self.assertEqual(headers["User-Agent"], preferences.user_agent)
                self.assertTrue(headers["Accept-Language"].startswith("fr-CA"), headers["Accept-Language"])
                self.assertEqual(headers["DNT"], "1")
                self.assertEqual(headers["Sec-GPC"], "1")
                self.assertNotEqual(self.window.profile.httpUserAgent(), preferences.user_agent)
                self.assertEqual(self.window.requests.preferences, Preferences())
            finally:
                worker.join(5)
                sip.delete(page)
                test.shutdown()

    def test_self_signed_tls_is_rejected(self):
        # A fresh local certificate never enters the browser or system trust store.
        with tempfile.TemporaryDirectory() as directory, socket.socket() as listener:
            pem = Path(directory) / "local.pem"
            key = Path(directory) / "test.key"
            subprocess.run(["openssl", "req", "-x509", "-newkey", "ec",
                            "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-days", "1",
                            "-subj", "/CN=127.0.0.1", "-addext", "subjectAltName=IP:127.0.0.1",
                            "-keyout", key, "-out", pem], check=True, stderr=subprocess.PIPE)
            tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            tls.load_cert_chain(pem, key)
            listener.bind(("127.0.0.1", 0))
            listener.listen(3)
            listener.settimeout(.2)
            stop, received = threading.Event(), threading.Event()

            def serve():
                while not stop.is_set():
                    try:
                        conn, _ = listener.accept()
                        with conn:
                            conn.settimeout(.5)
                            with tls.wrap_socket(conn, server_side=True) as peer:
                                if peer.recv(1024):
                                    received.set()
                    except OSError:
                        continue

            thread = threading.Thread(target=serve, daemon=True)
            thread.start()
            test = SiteWindow(QUrl(f"https://127.0.0.1:{listener.getsockname()[1]}/"))
            loaded, errors = [], []
            test.page.certificateError.connect(lambda error: errors.append(error.type()))
            test.page.loadFinished.connect(loaded.append)
            try:
                test.show()
                test.open_site()
                self.wait(lambda: loaded)
                self.assertTrue(errors)
                self.assertFalse(loaded[-1] or received.is_set() or test.access.ready)
            finally:
                stop.set()
                thread.join(2)
                test.shutdown()

    def test_permissions_are_bound_to_origin_and_navigation(self):
        profile = self.window.profile
        access = self.window.access
        kind = QWebEnginePermission.PermissionType.Geolocation
        other = profile.queryPermission(QUrl("https://other.test"), kind)
        access.request(other)
        self.assertIsNone(access.dialog)
        self.assertEqual(other.state(), QWebEnginePermission.State.Denied)
        current = profile.queryPermission(self.site, kind)
        access.request(current)
        self.assertIsNotNone(access.dialog)
        self.window._start()
        self.assertIsNone(access.dialog)
        self.assertNotEqual(current.state(), QWebEnginePermission.State.Granted)
        self.assertFalse(access.grants)

    def test_pipe_teardown_during_modal_and_live_fake_capture(self):
        self.js("navigator.mediaDevices.getUserMedia({video:true}).then("
                "stream=>window.track=stream.getVideoTracks()[0]);void 0")
        self.wait(lambda: self.window.access.dialog is not None)
        self.window.access.dialog.yes.click()
        self.wait(lambda: self.js("window.track?.readyState==='live'"))
        self.assertTrue(self.requires_playback_gesture())
        self.window.activateWindow()
        self.wait(self.window.isActiveWindow)
        self.window.local_peers.click()
        self.assertIsNotNone(self.window.access.dialog)
        self.window.shutdown()
        self.assertFalse(self.window.access.ready or self.window.access.grants)
        self.assertIsNone(self.window.access.dialog)
        self.assertTrue(sip.isdeleted(self.window.page) and sip.isdeleted(self.window.profile))

    def test_notifications_are_private_and_dismissible(self):
        self.js("Notification.requestPermission().then(x=>{window.answer=x;"
                "if(x==='granted')window.example=new Notification('Test local')});void 0")
        self.wait(lambda: self.window.access.dialog is not None)
        self.window.access.dialog.yes.click()
        self.wait(lambda: self.window.notification is not None)
        self.assertEqual(self.js("window.answer"), "granted")
        self.assertIn("Test local", self.window.notice.text())
        self.window._dismiss()
        self.assertIsNone(self.window.notification)

    def test_screen_selection_requires_explicit_source(self):
        # A synthetic selection model, never a request to the desktop portal.
        class Sources:
            windows = QStringListModel(["Document"])
            screens = QStringListModel(["Écran"])

            def windowsModel(self):
                return self.windows

            def screensModel(self):
                return self.screens

            def selectScreen(self, index):
                self.selected = ("screen", index.row())

            def selectWindow(self, index):
                self.selected = ("window", index.row())

            def cancel(self):
                self.selected = None

        source = Sources()
        access = self.window.access

        def select():
            dialog = access.dialog
            view = dialog.choices.currentWidget()
            view.setCurrentIndex(source.windows.index(0))
            dialog.yes.click()

        QTimer.singleShot(20, select)
        access.desktop(source)
        self.assertEqual(source.selected, ("window", 0))
        self.assertIsNone(access.dialog)

    def request_media(self, video=False):
        self.js("window.answer=null; navigator.mediaDevices.getUserMedia({audio:true,video:"
                + ("true" if video else "false") + "}).then(stream=>{window.stream=stream;"
                "window.answer=stream.getAudioTracks()[0].readyState},e=>window.answer=e.name);void 0")

    def activate(self):
        self.window.activateWindow()
        self.wait(self.window.isActiveWindow)

    def allow_mic(self):
        access = self.window.access
        self.wait(lambda: access.dialog is not None)
        self.assertEqual(access.prompt_kind, Kind.MediaAudioCapture)
        self.assertTrue(self.requires_playback_gesture())
        self.assertIsNone(self.js("window.answer"))
        access.dialog.yes.click()
        self.wait(lambda: self.js("window.answer"))
        self.assertEqual(self.js("window.answer"), "live")
        self.assertFalse(self.requires_playback_gesture())

    def test_microphone_waits_for_foreground_and_document(self):
        other = QWidget()
        self.addCleanup(other.close)
        other.show()
        other.activateWindow()
        self.wait(other.isActiveWindow)
        self.request_media()
        access = self.window.access
        self.wait(lambda: access.pending)
        self.assertIsNone(access.dialog)
        self.assertFalse(access.grants)
        self.assertIn("Microphone", self.window.status.text())
        self.assertIsNone(self.js("window.answer"))
        self.window.activateWindow()
        self.allow_mic()

    def test_early_request_resumes_only_after_successful_load(self):
        self.window._start()
        self.request_media()
        self.wait(lambda: self.window.access.pending)
        self.assertIsNone(self.window.access.dialog)
        self.window._loaded(True)
        self.allow_mic()

    def test_dialog_overlap_does_not_drop_the_microphone_request(self):
        self.window.local_peers.click()
        first = self.window.access.dialog
        self.request_media()
        self.wait(lambda: self.window.access.pending)
        self.assertIs(first, self.window.access.dialog)
        first.reject()
        self.window.activateWindow()
        self.allow_mic()

    def test_navigation_cancels_both_the_dialog_and_the_queue(self):
        access = self.window.access
        self.window.local_peers.click()
        self.request_media()
        self.wait(lambda: access.pending)
        self.window._start()
        self.window._loaded(False)
        self.assertFalse(access.ready or access.pending or access.dialog or access.grants)
        self.assertFalse(access.retry.isActive())
        self.wait(lambda: self.js("window.answer"))
        self.assertIn(self.js("window.answer"), ("AbortError", "NotAllowedError"))

    def test_denial_then_user_retry_reprompts_on_the_same_page(self):
        self.request_media()
        access = self.window.access
        self.wait(lambda: access.dialog)
        access.dialog.no.click()
        self.wait(lambda: self.js("window.answer"))
        self.activate()
        self.assertIn(Kind.MediaAudioCapture, access.declined)
        # GenSpeak retries AbortError once. Never re-open a denied dialog on its own.
        self.request_media()
        self.wait(lambda: self.js("window.answer"))
        self.assertIn(self.js("window.answer"), ("AbortError", "NotAllowedError"))
        self.assertFalse(access.dialog or access.grants)
        self.window.manage.click()
        self.window.controls.rows[Kind.MediaAudioCapture][1].click()
        self.assertFalse(access.dialog or access.grants or access.declined)
        self.request_media()
        self.allow_mic()

    def test_camera_block_applies_to_combined_requests_and_can_be_removed(self):
        self.window.manage.click()
        _, reset, block = self.window.controls.rows[Kind.MediaVideoCapture]
        block.click()
        self.request_media(video=True)
        self.wait(lambda: self.js("window.answer"))
        self.assertIn(self.js("window.answer"), ("AbortError", "NotAllowedError"))
        self.assertFalse(self.window.access.grants or self.window.access.dialog)
        reset.click()
        self.request_media(video=True)
        self.wait(lambda: self.window.access.dialog)
        self.assertEqual(self.window.access.prompt_kind, Kind.MediaAudioVideoCapture)

    def test_combined_denial_does_not_cache_a_separate_microphone_denial(self):
        self.window.access.change(Kind.MediaVideoCapture, True)
        self.request_media(video=True)
        self.wait(lambda: self.js("window.answer"))
        self.assertIn(self.js("window.answer"), ("AbortError", "NotAllowedError"))
        self.request_media()
        self.allow_mic()
        self.activate()
        self.request_media(video=True)
        self.wait(lambda: self.js("window.answer"))
        self.assertIn(Kind.MediaAudioCapture, self.window.access.expired)
        self.assertTrue(self.requires_playback_gesture())
        self.window.access.change(Kind.MediaAudioCapture, False)
        self.request_media()
        self.allow_mic()

    def test_same_url_reload_cannot_inherit_capture_without_a_new_dialog(self):
        self.request_media()
        self.allow_mic()
        self.activate()
        loaded = []
        self.window.page.loadFinished.connect(loaded.append)
        self.fixture()
        self.wait(lambda: loaded)
        self.assertEqual(loaded, [True])
        self.assertFalse(self.window.access.grants)
        self.request_media()
        self.allow_mic()

    def test_grant_reuse_revoke_and_block_survive_only_their_intended_lifetime(self):
        access = self.window.access
        self.request_media()
        self.allow_mic()
        self.activate()
        self.request_media()
        self.wait(lambda: self.js("window.answer") or access.dialog)
        self.assertEqual(self.js("window.answer"), "live")
        self.assertIsNone(access.dialog)
        self.window.manage.click()
        _, reset, block = self.window.controls.rows[Kind.MediaAudioCapture]
        old = self.window.page
        block.click()
        self.assertTrue(sip.isdeleted(old))
        self.assertFalse(access.grants)
        self.wait(lambda: access.ready)
        self.assertTrue(self.requires_playback_gesture())
        self.request_media()
        self.wait(lambda: self.js("window.answer"))
        self.assertIn(self.js("window.answer"), ("AbortError", "NotAllowedError"))
        self.assertFalse(access.grants or access.dialog)
        reset.click()
        self.request_media()
        self.allow_mic()
        self.activate()
        old = self.window.page
        reset.click()
        self.assertTrue(sip.isdeleted(old))
        self.wait(lambda: access.ready)
        self.assertFalse(access.grants or access.blocked)
        self.request_media()
        self.allow_mic()

    def test_system_state_is_advisory_and_cannot_authorize_capture(self):
        self.assertEqual(input_level(b"Volume: 0.08 [MUTED]\n"), (True, 8))
        self.assertEqual(input_level(b"Volume: 0.90"), (False, 90))
        self.assertEqual(input_level(b"Mute: yes"), (True, None))
        self.assertIsNone(input_level(b"microphone is broken"))
        self.window.monitor._publish((True, 8))
        self.request_media()
        self.wait(lambda: self.window.access.dialog)
        self.window.monitor._publish((True, 8))
        hint = self.window.access.dialog.audio_hint
        self.assertTrue(hint.isVisible())
        self.assertIn("8 %", hint.text())
        self.assertFalse(self.window.access.grants)
        self.allow_mic()
        self.assertIn("8 %", self.window.status.text())
        self.window.monitor._publish((False, 85))
        self.assertNotIn("8 %", self.window.status.text())

    def test_native_mixer_probe_is_bounded_and_falls_back_without_device_names(self):
        monitor = self.window.monitor
        monitor.commands = (("/usr/bin/printf", "invalid"), ("/usr/bin/printf", "Mute: yes"))
        self.window.check_input(force=True)
        self.wait(lambda: monitor.result)
        self.assertEqual(monitor.result, (True, None))
        self.assertFalse(monitor.timer.isActive())
        monitor.commands = (("/usr/bin/printf", "Volume: 0.08 [MUTED]"),)
        self.window.check_input(force=True)
        self.wait(lambda: monitor.result == (True, 8))
        self.assertFalse(self.window.access.dialog or self.window.access.grants)

    def test_revealing_the_panel_never_confirms_site_or_local_capture(self):
        self.window.show_permissions()
        self.assertTrue(self.window.controls.isVisible())
        self.assertIsNone(self.window.controls.check.page)
        self.request_media()
        self.wait(lambda: self.window.access.dialog)
        dialog = self.window.access.dialog
        self.window.show_permissions()
        self.assertIs(self.window.access.dialog, dialog)
        self.assertFalse(self.window.access.grants)
        self.assertIsNone(self.window.controls.check.page)
        self.assertIsNone(self.js("window.answer"))

    def test_local_microphone_check_is_offline_ephemeral_and_separate_from_site(self):
        self.window.manage.click()
        check = self.window.controls.check
        check.button.click()
        page = check.page
        self.assertIsNotNone(page)
        self.assertIsNot(page.profile(), self.window.profile)
        self.assertTrue(page.profile().isOffTheRecord())
        self.wait(lambda: check.page is None, 11)
        self.assertTrue(sip.isdeleted(page) and sip.isdeleted(check.profile))
        self.assertIn("Signal detected" if os.environ.get("GENEZ_UI_LANGUAGE") == "en"
                      else "Signal détecté", check.result.text())
        self.assertTrue(self.requires_playback_gesture())
        self.assertFalse(self.window.access.grants or self.window.access.dialog)
        self.request_media()
        self.allow_mic()

    def test_local_check_stops_on_hide_loss_of_focus_navigation_and_shutdown(self):
        check = self.window.controls.check
        self.window.manage.click()
        check.button.click()
        first = check.page
        self.window.manage.click()
        self.assertTrue(sip.isdeleted(first))
        self.window.manage.click()
        check.button.click()
        second = check.page
        other = QWidget()
        self.addCleanup(other.close)
        other.show()
        other.activateWindow()
        self.wait(other.isActiveWindow)
        self.assertTrue(sip.isdeleted(second))
        other.close()
        self.activate()
        check.button.click()
        third = check.page
        self.window._start()
        self.assertTrue(sip.isdeleted(third))
        self.window._loaded(True)
        check.button.click()
        fourth = check.page
        self.window.shutdown()
        self.assertTrue(sip.isdeleted(fourth))
        self.assertFalse(check.deadline.isActive() or check.finish.isActive())

    def test_expired_request_stays_denied_until_user_retries(self):
        self.window.local_peers.click()
        self.request_media()
        access = self.window.access
        self.wait(lambda: access.pending)
        stale = access.pending[0]
        access.pending[0] = type(stale)(stale.permission, 0)
        access.dispatch()
        self.wait(lambda: self.js("window.answer"))
        self.assertIn(Kind.MediaAudioCapture, access.expired)
        self.assertFalse(access.grants or access.pending)
        access.dialog.reject()
        self.activate()
        self.window.manage.click()
        self.window.controls.rows[Kind.MediaAudioCapture][1].click()
        self.request_media()
        self.allow_mic()

    def test_background_or_minimized_dialog_cannot_grant(self):
        self.request_media()
        access = self.window.access
        self.wait(lambda: access.dialog)
        self.window.showMinimized()
        access.dialog.yes.click()
        self.wait(lambda: self.js("window.answer"))
        self.assertIn(self.js("window.answer"), ("AbortError", "NotAllowedError"))
        self.assertFalse(access.grants)
        self.assertTrue(self.requires_playback_gesture())

    def test_escaped_prompt_does_not_open_microphone(self):
        self.js("navigator.mediaDevices.getUserMedia({audio:true}).then("
                "()=>window.answer='opened',e=>window.answer=e.name);void 0")
        self.wait(lambda: self.window.access.dialog is not None)
        dialog = self.window.access.dialog
        self.assertTrue(dialog.no.isDefault())
        dialog.reject()
        self.wait(lambda: self.js("window.answer"))
        # Qt reports AbortError when its native prompt is dismissed.
        self.assertIn(self.js("window.answer"), ("NotAllowedError", "AbortError"))
        self.assertFalse(self.window.access.grants)
        self.assertTrue(self.requires_playback_gesture())

    def test_local_webrtc_audio_video_and_native_worker_transforms(self):
        public = QWebEngineSettings.WebAttribute.WebRTCPublicInterfacesOnly
        self.assertTrue(self.window.page.settings().testAttribute(public))
        self.window.local_peers.click()
        self.window.access.dialog.no.click()
        self.assertTrue(self.window.page.settings().testAttribute(public))
        self.window.activateWindow()
        self.wait(self.window.isActiveWindow)
        self.window.local_peers.click()
        self.window.access.dialog.yes.click()
        self.assertFalse(self.window.page.settings().testAttribute(public))
        self.window.activateWindow()
        self.wait(lambda: self.window.access.ready and self.window.isActiveWindow())
        script = Path(__file__).with_name("rtc.js").read_text()
        self.js(script + "\nvoid 0")
        self.wait(lambda: self.window.access.dialog is not None or
                  self.js("window.probe && window.probe.status === 'error'"))
        if self.window.access.dialog is not None:
            self.window.access.dialog.yes.click()
        self.wait(lambda: self.js("window.probe.status !== 'running'"), 25)
        report = json.loads(self.js("JSON.stringify(window.probe)"))
        print(json.dumps(report), flush=True)
        self.assertEqual(report["status"], "ok", report)
        self.assertEqual(report["isolatedApis"], ["function"] * 8)
        self.assertTrue(report["secure"] and report["wasm"])
        self.assertEqual(report["cryptoBytes"], 32)
        self.assertEqual(report["codec"].lower(), "audio/opus")
        self.assertGreater(report["audioSamples"], 0)
        self.assertGreater(report["played"], 0.1)
        self.assertGreaterEqual(report["frames"]["receive-audio"], 3)
        self.assertEqual(report["captured"], ["audio", "video"])
        self.assertEqual(self.window.access.grants, {Kind.MediaAudioCapture, Kind.MediaVideoCapture})
        self.assertFalse(self.requires_playback_gesture())
        self.fixture()
        self.wait(self.requires_playback_gesture)
        self.assertTrue(self.requires_playback_gesture())


if __name__ == "__main__":
    unittest.main()
