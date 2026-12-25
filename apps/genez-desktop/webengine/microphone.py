"""User-initiated local input check. Never acquire a track in the site document."""

from PyQt6 import sip
from PyQt6.QtCore import QTimer, QUrl
from PyQt6.QtWebEngineCore import (
    QWebEnginePage, QWebEngineProfile, QWebEngineScript,
    QWebEngineUrlRequestInterceptor,
)

from permissions import MIC, ui_text
from policy import origin


# A reserved host gives the in-memory document a secure context. No DNS,
# network load, site script, network permission or persistent profile is needed.
_LOCAL = "https://microphone.invalid"
_CHECK = """
(async () => {
    let stream;
    try {
        stream = await navigator.mediaDevices.getUserMedia({audio: true});
        const track = stream.getAudioTracks()[0];
        const reader = new MediaStreamTrackProcessor({track}).readable.getReader();
        const end = performance.now() + 5000;
        let signal = false, data;
        document.title = "checking";
        while (performance.now() < end) {
            const {value: frame, done} = await reader.read();
            if (done) throw new Error();
            try {
                if (!data || data.length !== frame.numberOfFrames)
                    data = new Float32Array(frame.numberOfFrames);
                frame.copyTo(data, {planeIndex: 0, format: "f32-planar"});
                if (data.some(v => Math.abs(v) > 0.003)) {
                    signal = true;
                    break;
                }
            } finally {
                frame.close();
            }
        }
        document.title = signal ? "ok" : "silent";
    } catch (error) {
        document.title = error.name === "NotFoundError" ? "missing" : "error";
    } finally {
        stream?.getTracks().forEach(track => track.stop());
    }
})();
"""


class _Offline(QWebEngineUrlRequestInterceptor):
    def interceptRequest(self, info):
        if info.requestUrl().scheme() != "data":
            info.block(True)


class MicrophoneCheck:
    def __init__(self, window, result, button):
        self.window = window
        self.result = result
        self.button = button
        self.page = None
        self.deadline = QTimer(window)
        self.deadline.setSingleShot(True)
        self.deadline.timeout.connect(self._timeout)
        self.finish = QTimer(window)
        self.finish.setSingleShot(True)
        self.finish.timeout.connect(lambda: self.stop(self.outcome))
        self.toggle_button()

    def toggle_button(self):
        self.button.setText(ui_text("Arrêter le test", "Stop test") if self.page else
                            ui_text("Tester le micro · 5 s", "Test microphone · 5 s"))

    def toggle(self):
        if self.page:
            self.stop()
            return
        if not (self.window.access.foreground() and self.window.controls.isVisible()):
            return
        self.result.setText(ui_text("Ouverture du micro…", "Opening microphone…"))
        self.checking = False
        self.deadline.start(9000)
        self.profile = QWebEngineProfile()
        self.offline = _Offline(self.profile)
        self.profile.setUrlRequestInterceptor(self.offline)
        self.page = QWebEnginePage(self.profile)
        self.page.setAudioMuted(True)
        self.page.permissionRequested.connect(self._permission)
        self.page.loadFinished.connect(self._loaded)
        self.page.titleChanged.connect(self._state)
        self.toggle_button()
        self.page.setHtml('<meta http-equiv="Content-Security-Policy" content="default-src \'none\'">',
                          QUrl(_LOCAL + "/"))

    def _loaded(self, ok):
        if ok and self.page and origin(self.page.url()) == _LOCAL:
            self.page.runJavaScript(_CHECK, QWebEngineScript.ScriptWorldId.ApplicationWorld.value)
        else:
            self._state("error")

    def _permission(self, permission):
        # The native test button is consent for this offline document only.
        if (self.page and self.window.access.foreground() and self.window.controls.isVisible()
                and origin(self.page.url()) == _LOCAL and origin(permission.origin()) == _LOCAL
                and permission.permissionType() == MIC):
            permission.grant()
        else:
            permission.deny()

    def _state(self, state):
        if state == "checking":
            self.checking = True
            self.deadline.start(5000)
            self.result.setText(ui_text("Parlez maintenant…", "Speak now…"))
        elif state in ("ok", "silent", "missing", "error"):
            # Never destroy the sender inside a WebEngine callback.
            self.outcome = {
                "ok": ui_text("Signal détecté. Test terminé.", "Signal detected. Test complete."),
                "silent": ui_text("Aucun signal. Vérifiez le volume et la sourdine.",
                                  "No signal. Check the input volume and mute switch."),
                "missing": ui_text("Aucun microphone détecté.", "No microphone detected."),
                "error": self.error(),
            }[state]
            self.finish.start(0)

    def _timeout(self):
        self._state("silent" if self.checking else "error")

    @staticmethod
    def error():
        return ui_text("Micro indisponible. Vérifiez l’entrée du système.",
                       "Microphone unavailable. Check your system input.")

    def stop(self, message=None):
        if self.page is None:
            return
        self.deadline.stop()
        self.finish.stop()
        page, self.page = self.page, None
        sip.delete(page)
        sip.delete(self.profile)
        self.toggle_button()
        self.result.setText(message or ui_text("Test arrêté.", "Test stopped."))
