"""Native controls. No script bridge, device names, audio samples or profile storage."""

import os
import re
import time

from PyQt6.QtCore import QProcess, QProcessEnvironment, QTimer
from PyQt6.QtWidgets import QFrame, QGridLayout, QLabel, QPushButton

from microphone import MicrophoneCheck
from permissions import DEVICES, LABELS, MIC, resources, ui_text


def input_level(output):
    """Read only the default source's gain and mute flag. Never infer recording."""
    match = re.fullmatch(rb"Volume: ([0-9]{1,3}\.[0-9]{1,4})( \[MUTED\])?", output.strip())
    if match:
        return bool(match[2]), round(float(match[1]) * 100)
    if output.strip() in (b"Mute: yes", b"Mute: no"):
        return output.strip() == b"Mute: yes", None
    return None


class InputMonitor:
    # Absolute programs and constant arguments. Run only on user actions or
    # a microphone request. No daemon or periodic polling during the call.
    commands = (
        ("/usr/bin/wpctl", "get-volume", "@DEFAULT_AUDIO_SOURCE@"),
        ("/usr/bin/pactl", "get-source-mute", "@DEFAULT_SOURCE@"),
    )

    def __init__(self, window):
        self.window = window
        self.result = None
        self.last = float("-inf")
        self.process = QProcess(window)
        env = QProcessEnvironment.systemEnvironment()
        env.insert("LC_ALL", "C")
        self.process.setProcessEnvironment(env)
        self.process.setStandardErrorFile(QProcess.nullDevice())
        self.process.setStandardInputFile(QProcess.nullDevice())
        self.process.finished.connect(self._finished)
        self.process.errorOccurred.connect(self._failed)
        self.timer = QTimer(window)
        self.timer.setSingleShot(True)
        self.timer.timeout.connect(self.process.kill)

    def check(self, force=False):
        if (self.window.closed or self.process.state() != QProcess.ProcessState.NotRunning
                or (not force and time.monotonic() - self.last < 2)):
            return
        self.last = time.monotonic()
        self.remaining = iter(self.commands)
        self._next()

    def _next(self):
        for program, *args in self.remaining:
            if os.access(program, os.X_OK):
                self.timer.start(1500)
                self.process.start(program, args)
                return
        self._publish(None)

    def _failed(self, error):
        if error == QProcess.ProcessError.FailedToStart and not self.window.closed:
            self.timer.stop()
            self._next()

    def _finished(self, code, status):
        self.timer.stop()
        if self.window.closed:
            return
        output = self.process.read(512)
        self.process.readAllStandardOutput()
        result = input_level(output) if not code and status == QProcess.ExitStatus.NormalExit else None
        if result is None:
            self._next()
        else:
            self._publish(result)

    def _publish(self, result):
        self.result = result
        self.window.refresh_access()

    def stop(self):
        self.timer.stop()
        if self.process.state() != QProcess.ProcessState.NotRunning:
            self.process.kill()
            self.process.waitForFinished(200)

    def description(self):
        if self.result is None:
            return ui_text(
                "Entrée par défaut inconnue. Vérifiez Son → Entrée dans les paramètres système.",
                "Default input unknown. Check Sound → Input in system settings.",
            )
        muted, level = self.result
        gain = f" · {level} %" if level is not None else ""
        if muted or level == 0:
            return ui_text("Micro système coupé", "System microphone muted") + gain + ui_text(
                ". Réactivez l’entrée dans Paramètres → Son → Entrée.",
                ". Unmute it in Settings → Sound → Input.",
            )
        return ui_text("Entrée système par défaut", "Default system input") + gain

    def warning(self):
        if self.result is not None:
            muted, level = self.result
            if muted or level == 0:
                return self.description()
            if level is not None and level < 15:
                return self.description() + ui_text(
                    ". Volume faible. Vérifiez Paramètres → Son → Entrée.",
                    ". Low input volume. Check Settings → Sound → Input.",
                )
        return ""


class AccessPanel(QFrame):
    def __init__(self, window):
        super().__init__(window)
        self.setObjectName("permissions")
        self.rows = {}
        grid = QGridLayout(self)
        grid.setContentsMargins(16, 10, 16, 12)
        grid.setColumnStretch(1, 1)
        grid.setHorizontalSpacing(14)
        self.sound = QLabel()
        self.sound.setWordWrap(True)
        grid.addWidget(self.sound, 0, 0, 1, 3)
        refresh = QPushButton(ui_text("Actualiser", "Refresh"))
        refresh.clicked.connect(lambda: window.check_input(force=True))
        grid.addWidget(refresh, 0, 3)
        test = QPushButton()
        self.result = QLabel(ui_text(
            "Test local sans enregistrement ni accès pour le site.",
            "Local check only. No recording or access for the site.",
        ))
        self.result.setWordWrap(True)
        grid.addWidget(self.result, 1, 0, 1, 3)
        grid.addWidget(test, 1, 3)
        self.check = MicrophoneCheck(window, self.result, test)
        test.clicked.connect(self.check.toggle)
        for row, device in enumerate(DEVICES, 2):
            name = QLabel(LABELS[device])
            state = QLabel()
            state.setWordWrap(True)
            reset, block = QPushButton(), QPushButton()
            reset.clicked.connect(lambda _, d=device: window.access.change(d, False))
            block.clicked.connect(lambda _, d=device: window.access.change(d, True))
            self.rows[device] = state, reset, block
            for col, widget in enumerate((name, state, reset, block)):
                grid.addWidget(widget, row, col)
        detail = QLabel(ui_text(
            "Les blocages durent jusqu’à la fermeture de cette fenêtre. "
            "Retirer ou bloquer un accès accordé coupe tous les flux et recharge la page. "
            "Un accès autorisé n’indique pas qu’un enregistrement est en cours.",
            "Blocks last until you close this window. Revoking or blocking a granted permission "
            "stops all streams and reloads the page. A grant does not indicate active recording.",
        ))
        detail.setWordWrap(True)
        grid.addWidget(detail, len(DEVICES) + 2, 0, 1, 4)
        self.hide()

    def update_rows(self, access, monitor):
        self.sound.setText(monitor.description())
        waiting = access.waiting()
        for device, (state, reset, block) in self.rows.items():
            granted = device in access.grants
            blocked = device in access.blocked
            if blocked:
                text = ui_text("Bloqué dans cette fenêtre", "Blocked in this window")
            elif device in waiting:
                text = ui_text("En attente", "Pending")
            elif granted:
                text = ui_text("Autorisé sur cette page", "Allowed on this page")
            elif device in access.declined:
                text = ui_text("Refusé sur cette page", "Denied on this page")
            elif device in access.expired:
                text = ui_text("À réessayer", "Retry needed")
            else:
                text = ui_text("Demander", "Ask")
            state.setText(text)
            reset.setText(ui_text("Retirer et recharger", "Revoke and reload") if granted else ui_text("Redemander", "Ask again"))
            reset.setVisible(granted or blocked or device in access.declined or device in access.expired)
            block.setText(ui_text("Bloquer et recharger", "Block and reload") if granted else ui_text("Bloquer", "Block"))
            block.setVisible(not blocked)
            for button in (reset, block):
                button.setAccessibleName(f"{LABELS[device]} · {button.text()}")


def status_text(access, monitor):
    warning = monitor.warning()
    dialog = access.dialog
    if access.prompt_kind and MIC in resources(access.prompt_kind):
        dialog.audio_hint.setText(warning)
        dialog.audio_hint.setVisible(bool(warning))
    waiting = access.waiting()
    if waiting:
        return ui_text("En attente · ", "Pending · ") + names(waiting)
    parts = []
    if access.grants:
        parts.append(ui_text("Autorisés · ", "Allowed · ") + names(access.grants))
    if access.declined or access.blocked:
        parts.append(ui_text("Refusés · ", "Denied · ") + names(access.declined | access.blocked))
    if access.expired:
        parts.append(ui_text("À réessayer · ", "Retry · ") + names(access.expired))
    if MIC in access.grants and warning and not access.window.manage.isChecked():
        parts.append(warning)
    return "    /    ".join(parts)


def names(devices):
    return ", ".join(LABELS[device] for device in DEVICES if device in devices)
