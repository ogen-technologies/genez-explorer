"""Genez WebEngine companion. Production input is a single private frame."""

import os
from pathlib import Path
import stat
import sys


def main():
    if len(sys.argv) != 1 or os.geteuid() == 0 or not stat.S_ISFIFO(os.fstat(0).st_mode):
        return 2

    # No user-supplied Chromium command line, debugging socket or sandbox toggle.
    for name in ("QTWEBENGINE_DISABLE_SANDBOX", "QTWEBENGINE_REMOTE_DEBUGGING",
                 "CHROME_LOG_FILE", "SSLKEYLOGFILE"):
        os.environ.pop(name, None)
    # Qt 6.10 ships the native WebRTC encoded-transform implementation behind
    # a Blink switch. The page itself still owns the worker and any encryption.
    os.environ["QTWEBENGINE_CHROMIUM_FLAGS"] = "--enable-blink-features=RTCRtpScriptTransform"
    from PyQt6.QtCore import QCoreApplication, QSocketNotifier, QTimer, Qt
    from PyQt6.QtGui import QIcon
    from PyQt6.QtWidgets import QApplication
    # The Rust launcher uses python3 -I -B. Trust only the installed sibling modules.
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from policy import MAX_FRAME_BYTES, LaunchPipe
    from window import SiteWindow

    QCoreApplication.setAttribute(Qt.ApplicationAttribute.AA_ShareOpenGLContexts)
    app = QApplication(["genez-explorer"])
    app.setApplicationName("Genez Explorer")
    app.setDesktopFileName("genez-explorer")
    app.setWindowIcon(QIcon.fromTheme("genez-explorer"))
    pipe = LaunchPipe()
    window = None
    os.set_blocking(0, False)
    notifier = QSocketNotifier(0, QSocketNotifier.Type.Read, app)
    deadline = QTimer(app)
    deadline.setSingleShot(True)
    deadline.timeout.connect(lambda: app.exit(2))
    deadline.start(10000)

    def receive():
        nonlocal window
        try:
            chunk = os.read(0, MAX_FRAME_BYTES + 2)
            if not chunk:
                notifier.setEnabled(False)
                app.exit(0 if pipe.started else 2)
                return
            request = pipe.feed(chunk)
            if request is not None:
                deadline.stop()
                window = SiteWindow(*request)
                window.show()
                window.open_site()
            if pipe.show_permissions:
                window.show_permissions()
        except BlockingIOError:
            pass
        except (OSError, ValueError):
            notifier.setEnabled(False)
            app.exit(2)

    notifier.activated.connect(receive)
    try:
        return app.exec()
    finally:
        notifier.setEnabled(False)
        if window is not None:
            window.shutdown()


if __name__ == "__main__":
    try:
        sys.exit(main())
    except ImportError:
        print("Genez requiert python3-pyqt6.qtwebengine et Qt 6.10 ou ultérieur.", file=sys.stderr)
        sys.exit(3)
