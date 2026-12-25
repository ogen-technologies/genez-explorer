"""Native Genez window for an isolated, user-initiated HTTPS session."""

from PyQt6 import sip
from PyQt6.QtCore import QEvent, QSize, QTimer, Qt
from PyQt6.QtWidgets import (
    QApplication, QHBoxLayout, QLabel, QPushButton, QVBoxLayout, QWidget,
)
from PyQt6.QtWebEngineCore import (
    QWebEnginePage, QWebEngineProfile, QWebEngineSettings, QWebEngineUrlRequestInfo,
    QWebEngineUrlRequestInterceptor,
)
from PyQt6.QtWebEngineWidgets import QWebEngineView

from access_panel import AccessPanel, InputMonitor, status_text
from permissions import Access, Kind, MIC, ui_text
from policy import Preferences, origin


class SessionRequests(QWebEngineUrlRequestInterceptor):
    def __init__(self, site, profile, preferences):
        super().__init__(profile)
        self.site = site
        self.preferences = preferences

    def interceptRequest(self, info):
        url = info.requestUrl()
        types = QWebEngineUrlRequestInfo.ResourceType
        if info.resourceType() in (types.ResourceTypeMainFrame, types.ResourceTypeSubFrame):
            # Also check redirects which may not trigger a navigation request.
            allowed = origin(url) == self.site
        else:
            allowed = url.scheme() in ("https", "wss", "blob", "data") and "@" not in url.authority()
        if not allowed:
            info.block(True)
        elif url.scheme() in ("https", "wss"):
            self.apply_signals(info)

    def apply_signals(self, info):
        if self.preferences.dnt:
            info.setHttpHeader(b"DNT", b"1")
        if self.preferences.gpc:
            info.setHttpHeader(b"Sec-GPC", b"1")


class SessionPage(QWebEnginePage):
    def __init__(self, site, profile, parent):
        super().__init__(profile, parent)
        self.site = site

    def acceptNavigationRequest(self, url, kind, is_main_frame):
        return origin(url) == self.site

    def javaScriptConsoleMessage(self, *_):
        # Do not log site content, tokens, private URLs or device labels.
        pass

    def chooseFiles(self, *_):
        return []


def configure(settings):
    attribute = QWebEngineSettings.WebAttribute
    for option in (
        attribute.JavascriptCanOpenWindows, attribute.JavascriptCanAccessClipboard,
        attribute.JavascriptCanPaste, attribute.LocalContentCanAccessFileUrls,
        attribute.LocalContentCanAccessRemoteUrls, attribute.AllowRunningInsecureContent,
        attribute.AllowGeolocationOnInsecureOrigins, attribute.FullScreenSupportEnabled,
        attribute.PluginsEnabled, attribute.PdfViewerEnabled, attribute.NavigateOnDropEnabled,
        attribute.DnsPrefetchEnabled, attribute.HyperlinkAuditingEnabled,
    ):
        settings.setAttribute(option, False)
    for option in (
        attribute.ScreenCaptureEnabled, attribute.WebRTCPublicInterfacesOnly,
        attribute.PlaybackRequiresUserGesture, attribute.ScrollAnimatorEnabled,
    ):
        settings.setAttribute(option, True)
    settings.setUnknownUrlSchemePolicy(
        QWebEngineSettings.UnknownUrlSchemePolicy.DisallowUnknownUrlSchemes
    )


def initial_size(available):
    # Leave room for native window decorations. A 751px viewport can put
    # a call form's submit button underneath a fixed bottom navigation bar.
    return QSize(1160, 920).boundedTo(available - QSize(16, 48)).expandedTo(QSize(600, 400))


class SiteWindow(QWidget):
    def __init__(self, url, preferences=Preferences()):
        super().__init__()
        self.initial_url = url
        self.site = origin(url)
        if not self.site:
            raise ValueError("An HTTPS site is required")
        self.setWindowTitle(f"Genez Explorer · {self.site}")
        self.resize(initial_size(self.screen().availableGeometry().size()))
        self.setMinimumSize(600, 400)
        self.setStyleSheet("""
            QWidget#toolbar { background: #16212b; }
            QWidget#toolbar QLabel { color: #e7edf4; }
            QLabel#brand { font-weight: 700; }
            QLabel#access { background: #203642; color: #c5f7ef; padding: 6px 12px; }
            QFrame#permissions { background: #1b2b37; }
            QFrame#permissions QLabel { color: #e7edf4; }
            QWidget#toolbar QPushButton, QFrame#permissions QPushButton {
                color: #e7edf4; background: #243847; border: 1px solid #536e80;
                padding: 6px 10px; border-radius: 6px;
            }
            QWidget#toolbar QPushButton:checked, QWidget#toolbar QPushButton:hover,
            QFrame#permissions QPushButton:hover { background: #325665; }
            QWidget#toolbar QPushButton:focus, QFrame#permissions QPushButton:focus {
                border-color: #69decf;
            }
            QWidget#toolbar QPushButton:disabled, QFrame#permissions QPushButton:disabled {
                color: #92a4b1; background: #1d2b37; border-color: #354c5c;
            }
            QPushButton { padding: 7px 12px; }
            QPushButton#exit { color: #f0fbff; background: #334858; border: 1px solid #688292;
                               border-radius: 7px; }
            QPushButton#exit:hover, QPushButton#exit:focus { background: #436578; }
        """)
        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(0)
        toolbar = QWidget()
        toolbar.setObjectName("toolbar")
        layout.addWidget(toolbar)
        bar = QHBoxLayout(toolbar)
        brand = QLabel(ui_text("Genez  ·  Session temporaire", "Genez  ·  Temporary session"))
        brand.setObjectName("brand")
        bar.addWidget(brand)
        location = QLabel(self.site)
        location.setTextFormat(Qt.TextFormat.PlainText)
        location.setTextInteractionFlags(Qt.TextInteractionFlag.TextSelectableByMouse)
        location.setWordWrap(True)
        bar.addWidget(location, 1)
        self.manage = QPushButton(ui_text("Autorisations", "Permissions"))
        self.manage.setCheckable(True)
        bar.addWidget(self.manage)
        self.local_peers = QPushButton(ui_text("WebRTC local", "Local WebRTC"))
        self.local_enabled = False
        self.local_peers.setToolTip(ui_text("Permettre les appels directs entre appareils du réseau local.", "Allow direct calls between devices on the local network."))
        self.local_peers.setEnabled(False)
        bar.addWidget(self.local_peers)
        close = QPushButton(ui_text("Couper et fermer", "Disconnect and close"))
        close.setObjectName("exit")
        close.setToolTip(ui_text("Arrêter les accès au micro, à la caméra et aux autres services. Effacer la session.", "Stop microphone, camera and other access. Clear this session."))
        close.clicked.connect(self.close)
        bar.addWidget(close)

        self.closed = False
        self.access = Access(self)
        self.monitor = InputMonitor(self)
        self.status = QLabel(ui_text("Connexion…", "Connecting…"))
        self.status.setObjectName("access")
        self.status.setWordWrap(True)
        layout.addWidget(self.status)
        self.controls = AccessPanel(self)
        layout.addWidget(self.controls)
        self.manage.toggled.connect(self._manage)
        self.local_peers.clicked.connect(self.access.local_peers)

        self.notice = QPushButton()
        self.notice.setVisible(False)
        self.notice.clicked.connect(self._activate_notice)
        layout.addWidget(self.notice)
        self.notification = None
        self.timeout = QTimer(self)
        self.timeout.setSingleShot(True)
        self.timeout.timeout.connect(self._dismiss)

        self.profile = QWebEngineProfile()
        if not self.profile.isOffTheRecord():
            raise RuntimeError("An ephemeral profile is required")
        self.profile.setHttpCacheType(QWebEngineProfile.HttpCacheType.MemoryHttpCache)
        self.profile.setPersistentCookiesPolicy(
            QWebEngineProfile.PersistentCookiesPolicy.NoPersistentCookies
        )
        self.profile.setPersistentPermissionsPolicy(
            QWebEngineProfile.PersistentPermissionsPolicy.StoreInMemory
        )
        # Configure this off-the-record profile before creating the first page.
        if preferences.languages:
            self.profile.setHttpAcceptLanguage(",".join(preferences.languages))
        if preferences.user_agent:
            self.profile.setHttpUserAgent(preferences.user_agent)
        self.requests = SessionRequests(self.site, self.profile, preferences)
        self.profile.setUrlRequestInterceptor(self.requests)
        self.profile.downloadRequested.connect(lambda download: download.cancel())
        self.profile.setNotificationPresenter(self._present)
        configure(self.profile.settings())
        self.view = QWebEngineView(self)
        self.view.setContextMenuPolicy(Qt.ContextMenuPolicy.NoContextMenu)
        self.view.setAcceptDrops(False)
        layout.addWidget(self.view, 1)
        self._create_page()

    def _create_page(self):
        self.page = SessionPage(self.site, self.profile, self.view)
        self.view.setPage(self.page)
        if self.local_enabled:
            self.page.settings().setAttribute(QWebEngineSettings.WebAttribute.WebRTCPublicInterfacesOnly, False)
        self.page.permissionRequested.connect(self.access.request)
        self.page.desktopMediaRequested.connect(self.access.desktop)
        self.page.fileSystemAccessRequested.connect(lambda request: request.reject())
        self.page.registerProtocolHandlerRequested.connect(lambda request: request.reject())
        self.page.certificateError.connect(lambda error: error.rejectCertificate())
        self.page.loadStarted.connect(self._start)
        self.page.loadFinished.connect(self._loaded)
        self.page.windowCloseRequested.connect(self.close)
        self.page.renderProcessTerminated.connect(self.close)

    def replace_document(self):
        # A reload can be cancelled by beforeunload. Dispose the old page
        # first, without giving its scripts a chance to keep a track alive.
        self._start()
        old = self.page
        self._create_page()
        if not sip.isdeleted(old):
            sip.delete(old)
        self.access.clear_document()
        self.refresh_access()
        self.open_site()

    def show_permissions(self):
        # The parent can reveal the panel, never answer a dialog.
        if self.closed:
            return
        if self.isMinimized():
            self.showNormal()
        self.manage.setChecked(True)
        target = self.access.dialog or self
        target.raise_()
        target.activateWindow()
        QApplication.alert(target, 3000)

    def _manage(self, visible):
        self.controls.setVisible(visible)
        self.manage.setText(ui_text("Masquer les autorisations", "Hide permissions") if visible
                            else ui_text("Autorisations", "Permissions"))
        if visible:
            self.check_input(force=True)
        else:
            self.controls.check.stop()
        self.refresh_access()

    def changeEvent(self, event):
        super().changeEvent(event)
        if (event.type() == QEvent.Type.ActivationChange and hasattr(self, "controls")
                and not self.isActiveWindow()):
            self.controls.check.stop()
        if (event.type() in (QEvent.Type.ActivationChange, QEvent.Type.WindowStateChange)
                and hasattr(self, "access") and not self.closed and self.isActiveWindow()):
            self.access.wake()
            if MIC in self.access.grants or self.manage.isChecked():
                self.check_input()

    def check_input(self, force=False):
        self.monitor.check(force)

    def refresh_access(self):
        if self.closed:
            return
        if self.manage.isChecked():
            self.controls.update_rows(self.access, self.monitor)
        text = status_text(self.access, self.monitor)
        if not text and not self.access.ready:
            text = (ui_text("Connexion…", "Connecting…") if self.access.loading else
                    ui_text("Chargement refusé ou interrompu", "Loading blocked or interrupted"))
        self.status.setText(text)
        self.status.setVisible(bool(text))

    def _abort(self):
        self.controls.check.stop()
        # A failed load may leave the old document and its capture intact.
        # Never clear the grant indicators before releasing that document.
        self.access.cancel()
        self.local_peers.setEnabled(False)
        self.refresh_access()

    def open_site(self):
        self.view.load(self.initial_url)

    def _start(self):
        self.controls.check.stop()
        self.access.begin_load()
        self.require_playback_gesture()
        self._dismiss()
        self.local_peers.setEnabled(False)
        for permission in self.profile.listAllPermissions():
            permission.reset()
        self.refresh_access()

    def _loaded(self, ok):
        if ok and not self.closed and origin(self.page.url()) == self.site:
            self.local_peers.setEnabled(not self.local_enabled)
            self.access.loaded()
        else:
            self._abort()

    def require_playback_gesture(self):
        self.page.settings().setAttribute(QWebEngineSettings.WebAttribute.PlaybackRequiresUserGesture, True)

    def allow_call_playback(self):
        # A remote participant can join long after the local click. Apply the
        # user's consent to this page only, before handing it the microphone.
        self.page.settings().setAttribute(QWebEngineSettings.WebAttribute.PlaybackRequiresUserGesture, False)

    def enable_local_peers(self):
        self.local_enabled = True
        self.local_peers.setText(ui_text("WebRTC local activé", "Local WebRTC on"))
        self.page.settings().setAttribute(QWebEngineSettings.WebAttribute.WebRTCPublicInterfacesOnly, False)
        self.local_peers.setEnabled(False)
        self.access.ready = False
        self.open_site()

    def _present(self, notification):
        # Session-only notifications avoid storing private messages in OS history.
        if (not self.access.ready or Kind.Notifications not in self.access.grants
                or origin(notification.origin()) != self.site):
            notification.close()
            return
        self._dismiss()
        self.notification = notification
        notification.closed.connect(self._dismiss)
        text = f"{notification.title()[:120]}   {notification.message()[:120]}"
        plain = "".join(c if c.isprintable() else " " for c in text)
        self.notice.setText(ui_text("Notification du site   ·   ", "Site notification   ·   ") + " ".join(plain.split())[:120].replace("&", "&&"))
        self.notice.show()
        notification.show()
        self.timeout.start(8000)
        QApplication.alert(self, 4000)

    def _activate_notice(self):
        if self.notification is not None:
            self.notification.click()
            self._dismiss()

    def _dismiss(self):
        self.timeout.stop()
        self.notice.hide()
        notification, self.notification = self.notification, None
        if notification is not None:
            notification.closed.disconnect(self._dismiss)
            notification.close()

    def hideEvent(self, event):
        self.controls.check.stop()
        super().hideEvent(event)

    def closeEvent(self, event):
        self.closed = True
        self.controls.check.stop()
        self.access.cancel()
        self._dismiss()
        self.access.clear_document()
        self.monitor.stop()
        super().closeEvent(event)

    def shutdown(self):
        # Invoked even when the parent closes the pipe mid-prompt. Destroy the
        # page before its profile. Do not let beforeunload hold a capture open.
        if not sip.isdeleted(self.view):
            self.close()
            sip.delete(self.view)
            sip.delete(self.profile)
