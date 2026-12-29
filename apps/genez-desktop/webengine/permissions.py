"""Origin-bound permission prompts for one WebEngine page."""

from collections import deque
from dataclasses import dataclass
import os
import time

from PyQt6.QtCore import QTimer, Qt
from PyQt6.QtWidgets import (
    QApplication, QDialog, QDialogButtonBox, QLabel, QListView, QTabWidget, QVBoxLayout,
)
from PyQt6.QtWebEngineCore import QWebEnginePermission

from policy import origin


# Snapshot the native language when the call starts. It must not change
# Qt's locale or the separate language list exposed to websites.
_ENGLISH = os.environ.get("GENEZ_UI_LANGUAGE") == "en"


def ui_text(french, english):
    return english if _ENGLISH else french


Kind = QWebEnginePermission.PermissionType
LABELS = {
    Kind.MediaAudioCapture: "Microphone",
    Kind.MediaVideoCapture: ui_text("Caméra", "Camera"),
    Kind.MediaAudioVideoCapture: ui_text("Microphone et caméra", "Microphone and camera"),
    Kind.DesktopVideoCapture: ui_text("Partage d’écran", "Screen sharing"),
    Kind.DesktopAudioVideoCapture: ui_text("Partage d’écran et du son", "Screen and audio sharing"),
    Kind.Geolocation: ui_text("Position géographique", "Location"),
    Kind.Notifications: "Notifications",
}


MIC = Kind.MediaAudioCapture
CAMERA = Kind.MediaVideoCapture
SCREEN = Kind.DesktopVideoCapture
DEVICES = (MIC, CAMERA, SCREEN, Kind.Geolocation, Kind.Notifications)
PENDING_LIMIT = 6
WAIT_SECONDS = 30


def resources(kind):
    if kind == Kind.MediaAudioVideoCapture:
        return (MIC, CAMERA)
    if kind == Kind.DesktopAudioVideoCapture:
        return (SCREEN,)
    return (kind,)


@dataclass(frozen=True)
class Request:
    permission: QWebEnginePermission
    deadline: float

    @property
    def kind(self):
        return self.permission.permissionType()

    def deny(self, *, reset=False):
        if self.permission.isValid():
            self.permission.deny()
            if reset and self.permission.isValid():
                self.permission.reset()


class ConsentDialog(QDialog):
    """Only native widgets can display and approve a permission request."""

    def __init__(self, parent, site, label, sources=None, warning=None, page_grant=False):
        super().__init__(parent)
        self.setWindowTitle(ui_text("Autorisations de Genez", "Genez permissions"))
        self.setWindowModality(Qt.WindowModality.WindowModal)
        self.setObjectName("consent")
        self.setStyleSheet("""
            QDialog#consent { background: #16212b; }
            QDialog#consent QLabel { color: #e7edf4; }
            QDialog#consent QLabel#inputWarning { color: #ffcf91; font-weight: 600; }
            QDialog#consent QPushButton {
                color: #e7edf4; background: #243847; border: 1px solid #536e80;
                padding: 8px 13px; border-radius: 6px;
            }
            QDialog#consent QPushButton:hover { background: #325665; }
            QDialog#consent QPushButton:focus { border-color: #69decf; }
            QDialog#consent QPushButton:disabled { color: #92a4b1; background: #1d2b37; }
        """)
        self.setMinimumWidth(420)
        self.setMaximumWidth(560)
        self.setAttribute(Qt.WidgetAttribute.WA_DeleteOnClose)
        layout = QVBoxLayout(self)
        layout.setContentsMargins(20, 18, 20, 18)
        layout.setSpacing(12)
        heading = QLabel(label)
        heading.setStyleSheet("font-weight: 600; font-size: 18px")
        layout.addWidget(heading)
        question = QLabel(ui_text("Autoriser cet accès pour {site} ?", "Allow this access for {site}?").format(site=site))
        question.setTextFormat(Qt.TextFormat.PlainText)
        question.setWordWrap(True)
        layout.addWidget(question)
        if warning:
            explanation = QLabel(warning)
            explanation.setWordWrap(True)
            layout.addWidget(explanation)
        self.audio_hint = QLabel()
        self.audio_hint.setWordWrap(True)
        self.audio_hint.setObjectName("inputWarning")
        self.audio_hint.hide()
        layout.addWidget(self.audio_hint)
        self.choices = None
        if sources is not None:
            self.choices = QTabWidget()
            for title, model in sources:
                if model is not None:
                    view = QListView()
                    view.setModel(model)
                    self.choices.addTab(view, title)
            layout.addWidget(self.choices)
        detail = QLabel(ui_text("Gérez ces accès dans Autorisations. Fermer cette fenêtre d’appel efface la session.", "Manage access in Permissions. Closing the call window clears this session."))
        detail.setWordWrap(True)
        layout.addWidget(detail)
        buttons = QDialogButtonBox()
        self.no = buttons.addButton(ui_text("Refuser", "Deny"), QDialogButtonBox.ButtonRole.RejectRole)
        if sources is not None:
            action = ui_text("Partager la sélection", "Share selection")
        elif page_grant:
            action = ui_text("Autoriser sur cette page", "Allow on this page")
        else:
            action = ui_text("Autoriser", "Allow")
        self.yes = buttons.addButton(action, QDialogButtonBox.ButtonRole.AcceptRole)
        buttons.rejected.connect(self.reject)
        buttons.accepted.connect(self.accept)
        self.yes.setAutoDefault(False)
        self.no.setDefault(True)
        self.no.setFocus()
        layout.addWidget(buttons)
        if self.choices is not None:
            self.yes.setEnabled(False)
            for i in range(self.choices.count()):
                self.choices.widget(i).selectionModel().selectionChanged.connect(self._selection)
            self.choices.currentChanged.connect(self._selection)
        timeout = QTimer(self)
        timeout.setSingleShot(True)
        timeout.timeout.connect(self.reject)
        timeout.start(WAIT_SECONDS * 1000)

    def accept(self):
        # Check focus before QDialog hides itself and restores the parent.
        if QApplication.activeWindow() in (self, self.parentWidget()):
            super().accept()
        else:
            self.reject()

    def _selection(self):
        self.yes.setEnabled(self.selected() is not None)

    def selected(self):
        view = self.choices.currentWidget()
        if view is not None:
            indices = view.selectedIndexes()
            if len(indices) == 1 and indices[0].isValid():
                return indices[0]
        return None


class Access:
    """One foreground prompt and a bounded queue owned by the current document."""

    def __init__(self, window):
        self.window = window
        self.dialog = None
        self.prompt_kind = None
        self.ready = self.loading = False
        self.grants = set()
        self.blocked = set()  # Explicit blocks survive reloads of this origin only.
        self.answers = {}
        self.declined = set()
        self.expired = set()
        self.pending = deque()
        self.retry = QTimer(window)
        self.retry.setSingleShot(True)
        self.retry.timeout.connect(self.dispatch)

    def cancel(self):
        # Invalidate first. Dismissing a dialog synchronously invokes its slot.
        self.ready = self.loading = False
        self.retry.stop()
        while self.pending:
            self.pending.popleft().deny(reset=True)
        if self.dialog is not None:
            self.dialog.reject()

    def reset_answers(self, device=None):
        # Qt 6.10 caches getUserMedia decisions even across same-URL reloads. A new
        # profile.queryPermission() handle cannot reset that page decision.
        for kind in tuple(self.answers):
            if device is None or device in resources(kind):
                permission = self.answers.pop(kind)
                if permission.isValid():
                    permission.reset()

    def _deny(self, entry):
        if entry.kind == Kind.MediaAudioVideoCapture:
            # Qt expands a combined denial into *two* cached decisions. Never
            # let a camera block silently deny a separate microphone request.
            entry.deny(reset=True)
            # On Qt 6.10 a combined denial can also end a previously
            # granted track. Show the interrupted device as retryable.
            interrupted = self.grants.intersection((MIC, CAMERA))
            self.expired.update(interrupted)
            self.grants.difference_update(interrupted)
            if MIC in interrupted:
                self.window.require_playback_gesture()
            self.window.refresh_access()
        else:
            self.answers[entry.kind] = entry.permission
            entry.deny()

    def clear_document(self):
        self.answers.clear()
        self.grants.clear()
        self.declined.clear()
        self.expired.clear()

    def begin_load(self):
        self.cancel()
        self.reset_answers()
        self.declined.clear()
        self.expired.clear()
        self.loading = True

    def loaded(self):
        self.grants.clear()
        self.loading = False
        self.ready = True
        self.dispatch()

    def _current(self):
        return (self.ready and not self.window.closed and not self.window.page.isLoading()
                and origin(self.window.page.url()) == self.window.site)

    def foreground(self):
        return (self._current() and self.dialog is None and self.window.isActiveWindow()
                and self.window.isVisible() and not self.window.isMinimized())

    def waiting(self):
        kinds = [entry.kind for entry in self.pending if entry.permission.isValid()]
        if self.prompt_kind is not None:
            kinds.append(self.prompt_kind)
        return {device for kind in kinds for device in resources(kind)}

    def wake(self):
        # Do not open a second dialog inside an activation or finished event.
        if self.pending:
            self.retry.start(0)

    def _prompt(self, label, decide, sources=None, warning=None, kind=None):
        self.window.controls.check.stop()
        self.prompt_kind = kind
        self.dialog = dialog = ConsentDialog(
            self.window, self.window.site, label, sources, warning,
            page_grant=kind is not None,
        )
        self.window.refresh_access()

        def finish(result):
            self.dialog = self.prompt_kind = None
            allowed = (result == QDialog.DialogCode.Accepted and self._current()
                       and self.window.isVisible() and not self.window.isMinimized())
            decide(allowed, dialog)
            self.window.refresh_access()
            self.wake()

        if sources is None:
            dialog.finished.connect(finish)
            dialog.open()
        else:
            # Qt borrows the desktop request until the signal returns. Never
            # enqueue it. The nested loop still processes cancellation and EOF.
            dialog.setAttribute(Qt.WidgetAttribute.WA_DeleteOnClose, False)
            finish(dialog.exec())
            dialog.deleteLater()

    def local_peers(self):
        if not self.foreground():
            return

        def decide(allowed, _dialog):
            if allowed:
                self.window.enable_local_peers()

        self._prompt(ui_text("Connexions WebRTC sur le réseau local", "WebRTC connections on the local network"), decide, warning=ui_text(
            "Les nouveaux appels pourront utiliser les interfaces réseau locales. "
            "Le site ou ses correspondants peuvent alors connaître des adresses de ce réseau. "
            "La page va se recharger et interrompre les appels en cours.",
            "New calls will be able to use local network interfaces. "
            "The site and other participants may learn addresses on your network. "
            "Reloading the page will interrupt any active calls."
        ))

    def change(self, device, block):
        """Only native controls can unblock or revoke. Neither grants access."""
        if device not in DEVICES or self.window.closed or self.dialog is not None:
            return
        if device == MIC:
            self.window.controls.check.stop()
        if block:
            self.blocked.add(device)
        else:
            self.blocked.discard(device)
        self.reset_answers(device)
        self.declined.discard(device)
        self.expired.discard(device)
        if device in self.grants:
            # Changing Qt's permission store cannot terminate an existing track.
            self.window.replace_document()
        else:
            self.dispatch()

    def request(self, permission):
        # The signal's const reference expires when the slot returns.
        entry = Request(QWebEnginePermission(permission), time.monotonic() + WAIT_SECONDS)
        if not entry.permission.isValid():
            return
        if (self.window.closed or not (self.ready or self.loading)
                or entry.kind not in LABELS or origin(entry.permission.origin()) != self.window.site):
            entry.deny()
            return
        devices = resources(entry.kind)
        if (self.blocked | self.declined | self.expired).intersection(devices):
            self._deny(entry)
            return
        if len(self.pending) >= PENDING_LIMIT:
            self.expired.update(devices)
            self._deny(entry)
            self.window.refresh_access()
            return
        self.pending.append(entry)
        self.dispatch()

    def dispatch(self):
        self.retry.stop()
        while self.pending:
            entry = self.pending[0]
            if not entry.permission.isValid():
                self.pending.popleft()
                continue
            devices = resources(entry.kind)
            remaining = entry.deadline - time.monotonic()
            if remaining <= 0 or (self.blocked | self.declined | self.expired).intersection(devices):
                self.pending.popleft()
                if remaining <= 0:
                    self.expired.update(devices)
                self._deny(entry)
                continue
            if not self.foreground():
                self.retry.start(max(1, int(remaining * 1000)))
                break
            self.pending.popleft()
            if origin(entry.permission.origin()) != self.window.site:
                entry.deny()
                continue
            self._ask(entry, devices)
        self.window.refresh_access()

    def _ask(self, entry, devices):
        def decide(allowed, _dialog):
            if (not self._current() or not entry.permission.isValid()
                    or origin(entry.permission.origin()) != self.window.site
                    or self.blocked.intersection(devices)):
                entry.deny(reset=True)
                return
            if not allowed:
                # A cancelled getUserMedia can trigger an immediate automatic
                # retry. Suppress that until the user actually chooses to retry.
                self.declined.update(set(devices) - self.grants)
                self._deny(entry)
                return
            if MIC in devices:
                self.window.allow_call_playback()
            self.grants.update(devices)
            self.answers[entry.kind] = entry.permission
            entry.permission.grant()

        if MIC in devices:
            self.window.check_input()
        self._prompt(LABELS[entry.kind], decide, kind=entry.kind, warning=ui_text(
            "La page pourra aussi lire des médias sans nouveau clic, notamment "
            "le son des participants qui rejoignent l’appel plus tard.",
            "This page will also be able to play media without another click, "
            "including audio from participants who join the call later."
        ) if MIC in devices else None)

    def desktop(self, request):
        # Qt gives no caller URL for this signal. The page rejects cross-origin
        # navigations and frames. Never select a monitor on the site's behalf.
        if not self.foreground() or SCREEN in self.blocked:
            request.cancel()
            return
        windows, screens = request.windowsModel(), request.screensModel()

        def decide(allowed, dialog):
            index = dialog.selected() if allowed else None
            if index is None:
                request.cancel()
                return
            if index.model() is windows:
                self.grants.add(SCREEN)
                request.selectWindow(index)
            elif index.model() is screens:
                self.grants.add(SCREEN)
                request.selectScreen(index)
            else:
                request.cancel()

        self._prompt(ui_text("Partage de l’écran ou d’une fenêtre", "Share your screen or a window"), decide,
                     ((ui_text("Fenêtres", "Windows"), windows), (ui_text("Écrans", "Screens"), screens)),
                     kind=SCREEN)
