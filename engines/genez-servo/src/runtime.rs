//! The Servo owner and all WebViews stay on the creating thread. Stdin and
//! event-loop wakeups cross the boundary as owned messages, never JS handles.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::os::fd::{AsFd, OwnedFd};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::SyncSender;
use std::time::{Duration, Instant};

use base64::Engine as _;
use dpi::PhysicalSize;
use genez_domain::security::{
    CookiePolicy, JavascriptNetworkPolicy, RequestKind, SecurityProfile, SecuritySettings,
    StoragePolicy,
};
use genez_worker::{BROKER_DEADLINE, BROKER_SLOTS};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use servo::{
    ConsoleLogLevel, DeviceIntPoint, DeviceIntRect, DeviceIntSize, DevicePoint, DeviceVector2D,
    EventLoopWaker, InputEvent, Key, KeyState, KeyboardEvent, LoadStatus, Modifiers, MouseButton,
    MouseButtonAction, MouseButtonEvent, MouseLeftViewportEvent, MouseMoveEvent, NavigationRequest,
    Opts, PermissionRequest, Preferences, RefreshDriver, RenderingContext, Scroll, Servo,
    ServoBuilder, ServoDelegate, ServoError, SoftwareRenderingContext, StorageType,
    WebResourceLoad, WebResourceResponse, WebView, WebViewBuilder, WebViewDelegate,
};
use url::Url;

use crate::frame_transport::{FrameHistory, PoolEpochs, ReadbackPool, SurfaceSlots};
use crate::policy::{OfflineDocument, websocket_allowed};
use crate::protocol::{
    Command, Event, InputModifiers, MAX_RAW_FRAME_BYTES, MAX_RESOURCE_BYTES, MAX_TABS,
    MouseButton as ProtocolMouseButton, PointerAction, Request, StorageSite,
};
use genez_gpu::channel::{GpuResponse, Packet};
use genez_gpu::{Context as GpuContext, DisplayLease, ImportedSurface, SurfaceDescriptor};

const MAX_EVENTS: usize = 2048;
const MAX_PENDING: usize = 64;
type Events = Rc<RefCell<VecDeque<Event>>>;
use crate::frame_clock::{FRAME_DURATION, FrameCallback, FrameClock, REFRESH_RATE_HZ};

impl RefreshDriver for FrameClock {
    fn observe_next_frame(&self, callback: FrameCallback) {
        self.observe(callback);
    }
}

fn renderer_is_software(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "llvmpipe",
        "softpipe",
        "swrast",
        "software",
        "swiftshader",
        "lavapipe",
    ]
    .iter()
    .any(|backend| name.contains(backend))
}

fn observed_url(url: &Url) -> String {
    if url.as_str().len() <= 8192 {
        return url.to_string();
    }
    "about:genez-uri-omitted".into()
}

/// Every inbound load is immediately owned by this guard. Both its destructor
/// and the patched raw load cancel; native transport requires an explicit grant.
struct GuardedLoad {
    load: Option<WebResourceLoad>,
    url: Url,
}

impl GuardedLoad {
    fn new(load: WebResourceLoad) -> Self {
        let url = load.request().url.clone();
        Self {
            load: Some(load),
            url,
        }
    }

    fn respond(mut self, response: WebResourceResponse, body: Vec<u8>) {
        if let Some(load) = self.load.take() {
            let mut intercepted = load.intercept(response);
            intercepted.send_body_data(body);
            intercepted.finish();
        }
    }

    fn websocket(self, events: &Events, tab: Option<u64>, allowed: bool) {
        // Paths and query strings can contain bearer tokens.
        emit(
            events,
            Event::Resource {
                tab,
                url: self.url.origin().ascii_serialization(),
                kind: "WebSocket".into(),
                allowed,
                reason: if allowed {
                    "WebSocket upgrade delegated to Servo".into()
                } else {
                    "WebSocket denied by the selected security settings".into()
                },
                bytes: 0,
            },
        );
        if allowed {
            self.allow_native();
        }
    }

    fn allow_native(mut self) {
        if let Some(load) = self.load.take() {
            load.allow_native();
        }
    }
}

impl Drop for GuardedLoad {
    fn drop(&mut self) {
        if let Some(load) = self.load.take() {
            load.intercept(
                WebResourceResponse::new(self.url.clone()).status_code(StatusCode::FORBIDDEN),
            )
            .cancel();
        }
    }
}

struct PendingLoad {
    load: GuardedLoad,
    url: Url,
    kind: RequestKind,
    destination: String,
    deadline: Instant,
    // None once the event has been sent to the host.
    queued: Option<Event>,
    document: Rc<OfflineDocument>,
}

#[derive(Default)]
struct PendingState {
    next: u64,
    loads: HashMap<(u64, u64), PendingLoad>,
    retired: VecDeque<(u64, u64)>,
}

impl PendingState {
    fn dispatch(&mut self, events: &Events, now: Instant) {
        let active = self
            .loads
            .values()
            .filter(|load| load.queued.is_none())
            .count();
        for _ in active..BROKER_SLOTS {
            // Order blocking scripts and styles first, then FIFO. The bounded
            // request lifetime and total page budget also bound starvation.
            let Some((_, next)) = self
                .loads
                .iter_mut()
                .filter(|(_, load)| load.queued.is_some() && load.deadline > now)
                .min_by_key(|((_, id), load)| {
                    (
                        !matches!(load.kind, RequestKind::Script | RequestKind::Stylesheet),
                        *id,
                    )
                })
            else {
                break;
            };
            if let Some(mut event) = next.queued.take() {
                if let Event::ResourceRequest { timeout_ms, .. } = &mut event {
                    *timeout_ms = next.deadline.duration_since(now).as_millis() as u64;
                }
                emit(events, event);
            }
        }
    }

    fn retire(&mut self, events: &Events, now: Instant, close: Option<u64>) {
        let retired = &mut self.retired;
        self.loads.retain(|&(tab, request), pending| {
            if Some(tab) != close && pending.deadline > now {
                return true;
            }
            if pending.queued.is_none() {
                if retired.len() >= 2 * MAX_PENDING {
                    retired.pop_front();
                }
                retired.push_back((tab, request));
            }
            if Some(tab) != close {
                emit(
                    events,
                    Event::Resource {
                        tab: Some(tab),
                        url: observed_url(&pending.url),
                        kind: pending.destination.clone(),
                        allowed: false,
                        reason: "Broker resource deadline exceeded".into(),
                        bytes: 0,
                    },
                );
            }
            false // GuardedLoad cancels the dropped request.
        });
        self.dispatch(events, now);
    }

    fn take_response(
        &mut self,
        events: &Events,
        key: (u64, u64),
        now: Instant,
    ) -> Result<Option<PendingLoad>, String> {
        // Reject responses for unsent requests, even if a different request
        // expires and would free a slot during this very update.
        if self
            .loads
            .get(&key)
            .is_some_and(|load| load.queued.is_some())
        {
            return Err("Unknown broker request".into());
        }
        self.retire(events, now, None);
        if let Some(index) = self.retired.iter().position(|old| *old == key) {
            self.retired.remove(index);
            return Ok(None);
        }
        let load = self.loads.remove(&key).ok_or("Unknown broker request")?;
        self.dispatch(events, now);
        Ok(Some(load))
    }
}
type Pending = Rc<RefCell<PendingState>>;

/// Preserve server CSP and MIME while imposing a second, independent policy.
/// Multiple CSP headers intersect; inserting a new header would lose the
/// server's restrictions. Cookies and transfer headers never cross the broker.
fn response_headers(
    source: &[(String, String)],
    default_content_type: Option<&str>,
    javascript: bool,
    document: bool,
    javascript_network: JavascriptNetworkPolicy,
) -> Result<HeaderMap, String> {
    profile_response_headers(
        source,
        default_content_type,
        javascript,
        document,
        javascript_network,
        false,
    )
}

fn profile_response_headers(
    source: &[(String, String)],
    default_content_type: Option<&str>,
    javascript: bool,
    document: bool,
    javascript_network: JavascriptNetworkPolicy,
    native_network: bool,
) -> Result<HeaderMap, String> {
    if source.len() > 128 {
        return Err("Response exceeds 128 headers".into());
    }
    let mut total = 0usize;
    let mut headers = HeaderMap::new();
    for (name, value) in source {
        total = total.saturating_add(name.len()).saturating_add(value.len());
        if name.len() > 256 || value.len() > 16 * 1024 || total > 64 * 1024 {
            return Err("Response headers exceed the size limit".into());
        }
        let name =
            HeaderName::from_bytes(name.as_bytes()).map_err(|_| "Invalid response header name")?;
        let value = HeaderValue::from_str(value).map_err(|_| "Invalid response header value")?;
        if matches!(
            name.as_str(),
            "content-length"
                | "content-encoding"
                | "connection"
                | "keep-alive"
                | "proxy-authenticate"
                | "proxy-authorization"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "upgrade"
        ) {
            continue;
        }
        if !native_network && matches!(name.as_str(), "set-cookie" | "set-cookie2" | "cookie") {
            continue;
        }
        headers.append(name, value);
    }
    if !headers.contains_key("content-type")
        && let Some(content_type) = default_content_type
    {
        headers.insert(
            "content-type",
            HeaderValue::from_str(content_type).map_err(|_| "Invalid content type")?,
        );
    }
    if native_network {
        return Ok(headers);
    }
    headers.insert("cache-control", HeaderValue::from_static("no-store"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    // Preserve the server's CORS headers. The native HTTP interception hook
    // runs after Origin construction and before transport, retaining CORS.
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    if document {
        let scripts = if javascript {
            "'unsafe-inline' https: http:"
        } else {
            "'none'"
        };
        let script_sandbox = if javascript { " allow-scripts" } else { "" };
        let connections = match javascript_network {
            JavascriptNetworkPolicy::DenyAll => "'none'",
            JavascriptNetworkPolicy::SameOriginRead => "'self'",
            JavascriptNetworkPolicy::CorsRead => "https: http:",
        };
        let csp = format!(
            "sandbox allow-same-origin allow-forms{script_sandbox}; default-src 'none'; script-src {scripts}; style-src 'unsafe-inline' https: http:; img-src https: http: data:; font-src https: http: data:; connect-src {connections}; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action https: http:"
        );
        headers.append(
            "content-security-policy",
            HeaderValue::from_str(&csp).map_err(|_| "Invalid enforced CSP")?,
        );
    }
    Ok(headers)
}

pub enum LoopMessage {
    Image(Packet),
    Request(Request),
    Wake,
    InputError(String),
    EndOfInput,
}

#[derive(Clone)]
pub struct Waker(pub SyncSender<LoopMessage>);

impl EventLoopWaker for Waker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(self.clone())
    }
    fn wake(&self) {
        let _ = self.0.try_send(LoopMessage::Wake);
    }
}

fn emit(events: &Events, event: Event) {
    let mut queue = events.borrow_mut();
    if let Event::Favicon { tab, .. } = &event {
        queue.retain(
            |queued| !matches!(queued, Event::Favicon { tab: previous, .. } if previous == tab),
        );
    }
    if let Event::Cursor { tab, .. } = &event {
        queue.retain(
            |queued| !matches!(queued, Event::Cursor { tab: previous, .. } if previous == tab),
        );
    }
    if let Event::MediaStatus { kind, .. } = &event {
        queue.retain(|queued| !matches!(queued, Event::MediaStatus { kind: previous, .. } if previous == kind));
    }
    if let Event::Frame { tab } = &event
        && queue
            .iter()
            .any(|queued| matches!(queued, Event::Frame { tab: old } if old == tab))
    {
        return;
    }
    if queue.len() == MAX_EVENTS {
        // A console/resource burst must not discard an acknowledged command
        // or its binary frame before the stdout writer can drain the queue.
        if let Some(index) = queue.iter().position(Event::is_discardable) {
            queue.remove(index);
        } else if event.is_discardable() {
            return;
        } else if let Some(index) = queue.iter().position(|queued| {
            matches!(
                queued,
                Event::Title { .. }
                    | Event::Load { .. }
                    | Event::History { .. }
                    | Event::Navigation { .. }
            )
        }) {
            queue.remove(index);
        } else {
            // Command intake is paused while stdout is congested, so request
            // results cannot legitimately fill this queue on their own.
            panic!("Servo request-result event queue exceeded its bounded capacity");
        }
    }
    queue.push_back(event);
}

struct GlobalDelegate {
    events: Events,
    policy: genez_domain::security::CompiledSecurityPolicy,
    native_network: Rc<Cell<bool>>,
}

impl ServoDelegate for GlobalDelegate {
    fn notify_error(&self, error: ServoError) {
        emit(
            &self.events,
            Event::Error {
                id: None,
                tab: None,
                message: format!("Servo: {error:?}"),
            },
        );
    }

    fn load_web_resource(&self, load: WebResourceLoad) {
        let load = GuardedLoad::new(load);
        let url = load.url.clone();
        if matches!(url.scheme(), "ws" | "wss") {
            // Workers without a WebView still have the Origin computed by Fetch.
            // A missing/opaque initiator cannot establish a trustworthy policy context.
            let origin = load
                .load
                .as_ref()
                .and_then(|load| load.request().headers.get(http::header::ORIGIN))
                .and_then(|value| value.to_str().ok())
                .and_then(|value| Url::parse(value).ok());
            let allowed = self.native_network.get()
                && origin.is_some_and(|top| websocket_allowed(&self.policy, &top, &url));
            return load.websocket(&self.events, None, allowed);
        }
        let native_network = self.native_network.get()
            && match url.scheme() {
                "http" | "https" => self.policy.evaluate(&url, &url, RequestKind::Other).allowed,
                "blob" | "data" | "about" => true,
                _ => false,
            };
        emit(
            &self.events,
            Event::Resource {
                tab: None,
                url: observed_url(&url),
                kind: "Background".into(),
                allowed: native_network,
                reason: if native_network {
                    "Native Servo background request".into()
                } else {
                    "Background network is disabled".into()
                },
                bytes: 0,
            },
        );
        if native_network {
            load.allow_native();
        }
    }

    fn show_console_message(&self, level: ConsoleLogLevel, message: String) {
        emit(
            &self.events,
            Event::Console {
                tab: None,
                level: format!("{level:?}"),
                message,
            },
        );
    }
}

#[path = "controls.rs"]
mod controls;

struct TabDelegate {
    controls: Rc<controls::Controls>,
    tab: u64,
    document: Rc<OfflineDocument>,
    frame_dirty: Rc<FrameInvalidation>,
    frame_history: Rc<RefCell<FrameHistory>>,
    events: Events,
    pending: Pending,
}

// Reduce Servo's premultiplied pixels in-place by area. No source-sized
// allocation or image decoder is needed in the trusted desktop process.
fn favicon_pixels(icon: &servo::Image) -> Option<Vec<u8>> {
    use servo::PixelFormat::*;
    let (w, h) = (icon.width as usize, icon.height as usize);
    if !(1..=1024).contains(&w) || !(1..=1024).contains(&h) {
        return None;
    }
    let channels = match icon.format {
        K8 => 1,
        KA8 => 2,
        RGB8 => 3,
        RGBA8 | BGRA8 => 4,
    };
    let bytes = icon.data();
    if bytes.len() != w * h * channels {
        return None;
    }
    use genez_domain::interaction::FAVICON_SIDE as SIDE;
    let mut out = Vec::with_capacity(SIDE * SIDE * 4);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let mut sum = [0u32; 4];
            let mut count = 0;
            for row in y * h / SIDE..((y + 1) * h / SIDE).max(y * h / SIDE + 1) {
                for col in x * w / SIDE..((x + 1) * w / SIDE).max(x * w / SIDE + 1) {
                    let p = &bytes[(row * w + col) * channels..];
                    let sample = match icon.format {
                        K8 => [p[0], p[0], p[0], 255],
                        KA8 => [p[0], p[0], p[0], p[1]],
                        RGB8 => [p[0], p[1], p[2], 255],
                        RGBA8 => [p[0], p[1], p[2], p[3]],
                        BGRA8 => [p[2], p[1], p[0], p[3]],
                    };
                    for (dst, src) in sum.iter_mut().zip(sample) {
                        *dst += u32::from(src);
                    }
                    count += 1;
                }
            }
            for channel in &sum[..3] {
                out.push(((channel * 255 + sum[3] / 2) / sum[3].max(1)).min(255) as u8);
            }
            out.push(((sum[3] + count / 2) / count) as u8);
        }
    }
    Some(out)
}

impl WebViewDelegate for TabDelegate {
    fn screen_geometry(&self, view: WebView) -> Option<servo::ScreenGeometry> {
        // The page surface is our virtual display. Never expose the monitor,
        // desktop position, window decorations or the user's work area.
        // Servo applies HiDPI conversion separately from page zoom.
        let size = view.size().to_i32();
        Some(servo::ScreenGeometry {
            size,
            available_size: size,
            window_rect: DeviceIntRect::from_origin_and_size(DeviceIntPoint::new(0, 0), size),
        })
    }

    fn notify_cursor_changed(&self, _: WebView, cursor: servo::Cursor) {
        emit(
            &self.events,
            Event::Cursor {
                tab: self.tab,
                cursor: cursor_name(cursor),
            },
        );
    }

    fn notify_history_changed(&self, view: WebView, entries: Vec<Url>, current: usize) {
        if servo::prefs::get().genez_disable_history {
            if entries.len() > 1 {
                view.clear_session_history();
            }
            return;
        }
        if !self.document.native_network || entries.is_empty() || current >= entries.len() {
            return;
        }
        let start = current
            .saturating_sub(63)
            .min(entries.len().saturating_sub(128));
        let end = (start + 128).min(entries.len());
        let entries = entries[start..end].iter().map(observed_url).collect();
        emit(
            &self.events,
            Event::History {
                tab: self.tab,
                entries,
                current: current - start,
            },
        );
    }

    fn notify_url_changed(&self, _: WebView, url: Url) {
        self.controls.clear();
        self.frame_history.borrow_mut().clear();
        emit(
            &self.events,
            Event::Navigation {
                tab: self.tab,
                url: observed_url(&url),
            },
        );
    }
    fn notify_favicon_changed(&self, _: WebView) {
        self.frame_dirty.icon_changed.set(true);
    }

    fn notify_page_title_changed(&self, _: WebView, title: Option<String>) {
        emit(
            &self.events,
            Event::Title {
                tab: self.tab,
                title,
            },
        );
    }
    fn notify_load_status_changed(&self, _: WebView, status: LoadStatus) {
        if status == LoadStatus::Started {
            self.frame_dirty.icon_changed.set(false);
            self.frame_dirty.scroll.set(None);
            self.frame_history.borrow_mut().clear();
        }
        emit(
            &self.events,
            Event::Load {
                tab: self.tab,
                status: format!("{status:?}"),
            },
        );
    }
    fn notify_new_frame_ready(&self, webview: WebView) {
        // A frame-ready notification is invalidation, not a second rendering
        // pass. Paint only when the host requests a visible frame; this also
        // avoids swapping away the backbuffer before readback.
        if self.frame_dirty.needs_export_paint() {
            // Servo's stable PNG API waits until all pending rendering has
            // been consumed. Only an explicitly pending export may request
            // painting here; hidden interactive tabs remain demand-driven.
            webview.paint();
            self.frame_dirty.painted();
        }
        if self.frame_dirty.invalidate() {
            emit(&self.events, Event::Frame { tab: self.tab });
        }
    }
    fn notify_closed(&self, _: WebView) {
        emit(&self.events, Event::Closed { tab: self.tab });
    }
    fn notify_crashed(&self, _: WebView, reason: String, _: Option<String>) {
        emit(
            &self.events,
            Event::Error {
                id: None,
                tab: Some(self.tab),
                message: reason,
            },
        );
    }
    fn notify_status_text_changed(&self, _: WebView, status: Option<String>) {
        self.controls.link(status);
    }
    fn show_embedder_control(&self, _: WebView, control: servo::EmbedderControl) {
        self.controls.show(control);
    }
    fn request_authentication(&self, view: WebView, request: servo::AuthenticationRequest) {
        if self.document.native_network {
            self.controls.auth(&view, request);
        }
    }

    fn request_permission(&self, _: WebView, request: PermissionRequest) {
        request.deny();
    }

    fn request_navigation(&self, view: WebView, request: NavigationRequest) {
        if self.document.native_network {
            let url = &request.url;
            let top = view.url().unwrap_or_else(|| self.document.url.clone());
            let allowed = url.as_str().len() <= 8192
                && match url.scheme() {
                    "http" | "https" => {
                        self.document
                            .policy
                            .evaluate(&top, url, RequestKind::Document)
                            .allowed
                    }
                    "blob" | "data" | "about" => true,
                    _ => false,
                };
            if allowed {
                request.allow();
            } else {
                request.deny();
            }
            return;
        }
        let mut target = request.url.clone();
        target.set_fragment(None);
        if target == self.document.url {
            request.allow();
            return;
        }
        // Servo's public NavigationRequest does not distinguish top-level
        // navigations from child frames. Let bounded HTTP(S) requests reach
        // load_web_resource, where is_for_main_frame is available. Every load
        // is intercepted there; this never enables Servo's network fallback.
        if target.as_str().len() <= 8192
            && matches!(target.scheme(), "http" | "https")
            && target.username().is_empty()
            && target.password().is_none()
        {
            request.allow();
        } else {
            emit(
                &self.events,
                Event::Resource {
                    tab: Some(self.tab),
                    url: target.to_string(),
                    kind: "Document".into(),
                    allowed: false,
                    reason: "Navigation requires a bounded credential-free HTTP(S) URL".into(),
                    bytes: 0,
                },
            );
            request.deny();
        }
    }

    fn load_web_resource(&self, view: WebView, load: WebResourceLoad) {
        let guarded = GuardedLoad::new(load);
        let request = guarded
            .load
            .as_ref()
            .expect("guard owns the load")
            .request();
        let mut url = request.url.clone();
        let response_url = request.url.clone();
        url.set_fragment(None);
        if matches!(url.scheme(), "ws" | "wss") {
            let top = view.url().unwrap_or_else(|| self.document.url.clone());
            let allowed = self.document.native_network
                && websocket_allowed(&self.document.policy, &top, &url);
            return guarded.websocket(&self.events, Some(self.tab), allowed);
        }
        let destination = format!("{:?}", request.destination);
        let method = request.method.to_string();
        let kind = match destination.as_str() {
            "Document" if request.is_for_main_frame => RequestKind::Document,
            "Document" | "Iframe" | "Frame" => RequestKind::Frame,
            "Script" | "Worker" | "SharedWorker" | "ServiceWorker" => RequestKind::Script,
            "Style" => RequestKind::Stylesheet,
            "Image" => RequestKind::Image,
            "Audio" | "Video" | "Track" => RequestKind::Media,
            "None" => RequestKind::Fetch,
            _ => RequestKind::Other,
        };
        if self.document.native_network {
            let top = view.url().unwrap_or_else(|| self.document.url.clone());
            let allowed = match url.scheme() {
                "http" | "https" => self.document.policy.evaluate(&top, &url, kind).allowed,
                "blob" | "data" | "about" => true,
                _ => false,
            };
            if !allowed {
                emit(
                    &self.events,
                    Event::Resource {
                        tab: Some(self.tab),
                        url: observed_url(&url),
                        kind: destination,
                        allowed: false,
                        reason: "Request denied by the selected security settings".into(),
                        bytes: 0,
                    },
                );
                return;
            }
            let bootstrap = kind == RequestKind::Document
                && url == self.document.url
                && self.document.take_initial_document();
            let memory = if url == self.document.url && !bootstrap {
                None
            } else {
                self.document.resources.get(&url)
            };
            if let Some(resource) = memory {
                let document = matches!(kind, RequestKind::Document | RequestKind::Frame);
                let source = if bootstrap {
                    self.document.headers.as_slice()
                } else {
                    &[]
                };
                let Ok(headers) = profile_response_headers(
                    source,
                    Some(&resource.content_type),
                    self.document.javascript,
                    document,
                    self.document.javascript_network,
                    true,
                ) else {
                    return;
                };
                guarded.respond(
                    WebResourceResponse::new(response_url).headers(headers),
                    resource.body.clone(),
                );
                return;
            }
            emit(
                &self.events,
                Event::Resource {
                    tab: Some(self.tab),
                    url: observed_url(&url),
                    kind: destination,
                    allowed: true,
                    reason: "Native Servo request; response remains inside the page process".into(),
                    bytes: 0,
                },
            );
            guarded.allow_native();
            return;
        }
        // A top-level form is still a navigation, but the host can only reopen
        // GET requests. Reject bodies before emitting NavigationRequested so
        // POST can never be converted into a GET, including the current URL.
        if kind == RequestKind::Document && method != "GET" {
            emit(
                &self.events,
                Event::Resource {
                    tab: Some(self.tab),
                    url: observed_url(&url),
                    kind: destination,
                    allowed: false,
                    reason: "Top-level navigations support GET only; request bodies are disabled"
                        .into(),
                    bytes: 0,
                },
            );
            return;
        }
        let decision = self.document.decision(&url, kind);
        if kind == RequestKind::Document && url != self.document.url {
            // Navigation is a request to the host, never a subresource grant.
            // Local pages can therefore expose normal user links while the
            // host's LockedDown policy still refuses any outbound navigation.
            let decision =
                self.document
                    .policy
                    .evaluate(&self.document.url, &url, RequestKind::Document);
            if self.document.brokered && method == "GET" && decision.allowed {
                emit(
                    &self.events,
                    Event::NavigationRequested {
                        tab: self.tab,
                        url: request.url.to_string(),
                    },
                );
            }
            emit(
                &self.events,
                Event::Resource {
                    tab: Some(self.tab),
                    url: observed_url(&url),
                    kind: destination,
                    allowed: false,
                    reason: if decision.allowed {
                        "Top-level navigation returned to trusted browser".into()
                    } else {
                        decision.reason
                    },
                    bytes: 0,
                },
            );
            return; // Guard cancels; the host must authorize and reopen the page.
        }
        let supported_method = matches!(method.as_str(), "GET" | "HEAD")
            || (method == "OPTIONS"
                && request
                    .headers
                    .contains_key("access-control-request-method"));
        if !supported_method || !decision.allowed || url.as_str().len() > 8192 {
            emit(
                &self.events,
                Event::Resource {
                    tab: Some(self.tab),
                    url: observed_url(&url),
                    kind: destination,
                    allowed: false,
                    reason: if !decision.allowed {
                        decision.reason
                    } else {
                        "Only bounded GET/HEAD reads and CORS preflights are supported".into()
                    },
                    bytes: 0,
                },
            );
            if kind == RequestKind::Frame {
                // Servo 0.7 can leave a cancelled child-frame load pending.
                // Finish a synthetic, empty 403 document instead: no bytes
                // leave the process and the parent load can complete.
                if let Ok(headers) = response_headers(
                    &[],
                    Some("text/plain"),
                    false,
                    true,
                    JavascriptNetworkPolicy::DenyAll,
                ) {
                    guarded.respond(
                        WebResourceResponse::new(url)
                            .status_code(StatusCode::FORBIDDEN)
                            .headers(headers),
                        Vec::new(),
                    );
                }
            }
            return;
        }
        if let Some(resource) = self.document.resources.get(&url) {
            let document = kind == RequestKind::Document && url == self.document.url;
            let source = if document {
                self.document.headers.as_slice()
            } else {
                &[]
            };
            match response_headers(
                source,
                Some(&resource.content_type),
                self.document.javascript,
                document,
                self.document.javascript_network,
            ) {
                Ok(headers) => {
                    emit(
                        &self.events,
                        Event::Resource {
                            tab: Some(self.tab),
                            url: observed_url(&url),
                            kind: destination,
                            allowed: true,
                            reason: "Broker-supplied memory bytes; no network".into(),
                            bytes: resource.body.len(),
                        },
                    );
                    guarded.respond(
                        WebResourceResponse::new(url).headers(headers),
                        resource.body.clone(),
                    );
                }
                Err(reason) => emit(
                    &self.events,
                    Event::Resource {
                        tab: Some(self.tab),
                        url: observed_url(&url),
                        kind: destination,
                        allowed: false,
                        reason,
                        bytes: 0,
                    },
                ),
            }
            return;
        }
        if !self.document.brokered
            || !matches!(
                destination.as_str(),
                "Style" | "Script" | "Image" | "Font" | "None"
            )
        {
            emit(
                &self.events,
                Event::Resource {
                    tab: Some(self.tab),
                    url: observed_url(&url),
                    kind: destination,
                    allowed: false,
                    reason:
                        "Resource is absent from the offline bundle or its destination is disabled"
                            .into(),
                    bytes: 0,
                },
            );
            return;
        }
        let mut state = self.pending.borrow_mut();
        if state.loads.len() >= MAX_PENDING {
            emit(
                &self.events,
                Event::Resource {
                    tab: Some(self.tab),
                    url: observed_url(&url),
                    kind: destination,
                    allowed: false,
                    reason: "Broker pending resource limit reached".into(),
                    bytes: 0,
                },
            );
            return;
        }
        let Some(next) = state.next.checked_add(1) else {
            return;
        };
        if request.headers.len() > 128
            || request
                .headers
                .iter()
                .map(|(name, value)| name.as_str().len() + value.as_bytes().len())
                .sum::<usize>()
                > 64 * 1024
        {
            return;
        }
        let headers = request
            .headers
            .iter()
            .map(|(name, value)| {
                value
                    .to_str()
                    .map(|value| (name.as_str().to_owned(), value.to_owned()))
            })
            .collect::<Result<Vec<_>, _>>();
        let Ok(headers) = headers else {
            return;
        };
        let now = Instant::now();
        state.next = next;
        state.loads.insert(
            (self.tab, next),
            PendingLoad {
                load: guarded,
                queued: Some(Event::ResourceRequest {
                    tab: self.tab,
                    request: next,
                    timeout_ms: 0,
                    url: observed_url(&url),
                    kind: destination.clone(),
                    method,
                    headers,
                }),
                url,
                kind,
                destination,
                deadline: now + BROKER_DEADLINE,
                document: self.document.clone(),
            },
        );
        state.dispatch(&self.events, now);
    }

    fn show_console_message(&self, _: WebView, level: ConsoleLogLevel, message: String) {
        emit(
            &self.events,
            Event::Console {
                tab: Some(self.tab),
                level: format!("{level:?}"),
                message,
            },
        );
    }
}

#[derive(Default)]
struct FrameInvalidation {
    icon_changed: Cell<bool>,
    dirty: Cell<bool>,
    pending_exports: Cell<usize>,
    scroll: Cell<Option<genez_domain::interaction::RootScroll>>,
}

impl FrameInvalidation {
    /// Servo can repeatedly announce the same unpainted frame on every spin.
    /// Forward only the transition; a hidden tab retains one dirty frame.
    fn invalidate(&self) -> bool {
        !self.dirty.replace(true)
    }

    fn painted(&self) {
        self.dirty.set(false);
    }

    fn begin_export(&self) -> Result<(), String> {
        let pending = self.pending_exports.get();
        if pending >= MAX_PENDING {
            return Err("Too many pending PNG exports".into());
        }
        self.pending_exports.set(pending + 1);
        Ok(())
    }

    fn finish_export(&self) {
        self.pending_exports
            .set(self.pending_exports.get().saturating_sub(1));
    }

    fn needs_export_paint(&self) -> bool {
        self.pending_exports.get() > 0
    }
}

fn cursor_name(cursor: servo::Cursor) -> &'static str {
    match cursor {
        servo::Cursor::None => "none",
        servo::Cursor::Default => "default",
        servo::Cursor::Pointer => "pointer",
        servo::Cursor::ContextMenu => "context-menu",
        servo::Cursor::Help => "help",
        servo::Cursor::Progress => "progress",
        servo::Cursor::Wait => "wait",
        servo::Cursor::Cell => "cell",
        servo::Cursor::Crosshair => "crosshair",
        servo::Cursor::Text => "text",
        servo::Cursor::VerticalText => "vertical-text",
        servo::Cursor::Alias => "alias",
        servo::Cursor::Copy => "copy",
        servo::Cursor::Move => "move",
        servo::Cursor::NoDrop => "no-drop",
        servo::Cursor::NotAllowed => "not-allowed",
        servo::Cursor::Grab => "grab",
        servo::Cursor::Grabbing => "grabbing",
        servo::Cursor::EResize => "e-resize",
        servo::Cursor::NResize => "n-resize",
        servo::Cursor::NeResize => "ne-resize",
        servo::Cursor::NwResize => "nw-resize",
        servo::Cursor::SResize => "s-resize",
        servo::Cursor::SeResize => "se-resize",
        servo::Cursor::SwResize => "sw-resize",
        servo::Cursor::WResize => "w-resize",
        servo::Cursor::EwResize => "ew-resize",
        servo::Cursor::NsResize => "ns-resize",
        servo::Cursor::NeswResize => "nesw-resize",
        servo::Cursor::NwseResize => "nwse-resize",
        servo::Cursor::ColResize => "col-resize",
        servo::Cursor::RowResize => "row-resize",
        servo::Cursor::AllScroll => "all-scroll",
        servo::Cursor::ZoomIn => "zoom-in",
        servo::Cursor::ZoomOut => "zoom-out",
    }
}

fn native_mouse_button(button: ProtocolMouseButton) -> (MouseButton, u8) {
    match button {
        ProtocolMouseButton::Primary => (MouseButton::Primary, 1),
        ProtocolMouseButton::Secondary => (MouseButton::Secondary, 2),
        ProtocolMouseButton::Middle => (MouseButton::Auxiliary, 4),
        ProtocolMouseButton::Back => (MouseButton::Back, 8),
        ProtocolMouseButton::Forward => (MouseButton::Forward, 16),
    }
}

/// Servo 0.7 mouse events inherit modifiers from its native keyboard state.
/// egui reports modifier snapshots rather than standalone modifier-key events.
fn synchronize_modifiers(tab: &Tab, value: InputModifiers) {
    let mut desired = Modifiers::empty();
    desired.set(Modifiers::CONTROL, value.ctrl);
    desired.set(Modifiers::ALT, value.alt);
    desired.set(Modifiers::SHIFT, value.shift);
    desired.set(Modifiers::META, value.meta);
    let previous = tab.modifiers.replace(desired);
    for (flag, key, code) in [
        (
            Modifiers::CONTROL,
            servo::NamedKey::Control,
            servo::Code::ControlLeft,
        ),
        (Modifiers::ALT, servo::NamedKey::Alt, servo::Code::AltLeft),
        (
            Modifiers::SHIFT,
            servo::NamedKey::Shift,
            servo::Code::ShiftLeft,
        ),
        (
            Modifiers::META,
            servo::NamedKey::Meta,
            servo::Code::MetaLeft,
        ),
    ] {
        if previous.contains(flag) != desired.contains(flag) {
            tab.view
                .notify_input_event(InputEvent::Keyboard(KeyboardEvent::new_without_event(
                    if desired.contains(flag) {
                        KeyState::Down
                    } else {
                        KeyState::Up
                    },
                    Key::Named(key),
                    code,
                    servo::Location::Left,
                    desired,
                    false,
                    false,
                )));
        }
    }
}

fn release_mouse_buttons(tab: &Tab) {
    let held = tab.mouse_buttons.replace(0);
    for button in [
        ProtocolMouseButton::Primary,
        ProtocolMouseButton::Secondary,
        ProtocolMouseButton::Middle,
        ProtocolMouseButton::Back,
        ProtocolMouseButton::Forward,
    ] {
        let (button, mask) = native_mouse_button(button);
        if held & mask != 0 {
            tab.view
                .notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                    MouseButtonAction::Up,
                    button,
                    DevicePoint::new(-1.0, -1.0).into(),
                )));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Visibility {
    Visible,
    Hidden,
    Trimmed,
}

struct Tab {
    controls: Rc<controls::Controls>,
    view: WebView,
    visibility: Cell<Visibility>,
    modifiers: Cell<Modifiers>,
    mouse_buttons: Cell<u8>,
    _context: Rc<SoftwareRenderingContext>,
    javascript: bool,
    document: Rc<OfflineDocument>,
    frame_dirty: Rc<FrameInvalidation>,
    frame_history: Rc<RefCell<FrameHistory>>,
    shared_context: std::cell::OnceCell<GpuContext>,
    gpu_ring: RefCell<Option<GpuRing>>,
    gpu_epochs: RefCell<PoolEpochs>,
    gpu_retired: RefCell<Vec<GpuRing>>,
}

struct GpuSlot {
    image: ImportedSurface,
    release: Option<OwnedFd>,
}
struct GpuRing {
    epoch: u64,
    slots: Vec<GpuSlot>,
    damage: crate::frame_transport::SlotDamage,
    direct: bool,
    partial: bool,
    ownership: SurfaceSlots,
    faulted: bool,
}
impl GpuRing {
    fn poll_releases(&mut self) -> Result<(), String> {
        if self.faulted {
            return Ok(());
        }
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if let Some(fence) = slot.release.as_ref()
                && genez_gpu::fence_ready(fence.as_fd()).map_err(|error| error.to_string())?
            {
                slot.release = None;
                self.ownership.signalled(index)?;
            }
        }
        Ok(())
    }
    fn free(&self) -> bool {
        self.ownership.free()
    }
}

impl Tab {
    /// Read the actual root scroll tree only on a requested paint. No page
    /// scripts, polling loop, nested element metrics or idle IPC traffic.
    fn report_scroll(&self, events: &Events, tab: u64) -> Option<f32> {
        use genez_domain::interaction::RootScroll;
        let root = self.view.root_vertical_scroll();
        let scroll = root
            .map(|(y, viewport, content)| RootScroll {
                position: y / (content - viewport),
                visible: viewport / content,
            })
            .filter(|s| s.valid());
        if self.frame_dirty.scroll.replace(scroll) != scroll {
            emit(events, Event::RootScroll { tab, scroll });
        }
        root.map(|(offset, _, _)| offset)
    }

    fn set_visible(&self, visible: bool) -> bool {
        if (self.visibility.get() == Visibility::Visible) == visible {
            return false;
        }
        self.visibility.set(if visible {
            Visibility::Visible
        } else {
            Visibility::Hidden
        });
        self.frame_history.borrow_mut().clear();
        if visible {
            self.view.show();
        } else {
            self.view.hide();
        }
        true
    }
}

/// Native driver initialization only. No Servo, web content or I/O threads
/// run until the launcher has applied the final sandbox to the whole process.
pub struct PreparedDisplay {
    software_renderer: bool,
    initial_context: Rc<SoftwareRenderingContext>,
    shared: Option<GpuContext>,
    frame_clock: Rc<FrameClock>,
    gpu_display: Option<DisplayLease>,
    refresh_rate_hz: u16,
    gpu_failure: Option<String>,
    gpu_formats: Vec<serde_json::Value>,
    image_channel: bool,
}

pub struct ServoActor {
    servo: Servo,
    tabs: HashMap<u64, Tab>,
    events: Events,
    settings: SecuritySettings,
    pending: Pending,
    native_network: Rc<Cell<bool>>,
    software_renderer: bool,
    initial_context: Option<Rc<SoftwareRenderingContext>>,
    initial_shared: Option<GpuContext>,
    frame_clock: Rc<FrameClock>,
    readback_pool: Arc<ReadbackPool>,
    next_frame_id: Cell<u64>,
    gpu_display: Option<DisplayLease>,
    images: RefCell<VecDeque<GpuResponse>>,
    omit_motion_acks: bool,
}

impl ServoActor {
    pub fn new(settings: SecuritySettings, waker: Waker) -> Result<Self, String> {
        Self::new_with_presentation(settings, waker, false, None)
    }

    pub fn new_with_presentation(
        settings: SecuritySettings,
        waker: Waker,
        image_channel: bool,
        bootstrap: Option<Result<DisplayLease, String>>,
    ) -> Result<Self, String> {
        let display = Self::prepare_display(image_channel, bootstrap)?;
        Self::with_display(settings, waker, display)
    }

    pub fn prepare_display(
        image_channel: bool,
        bootstrap: Option<Result<DisplayLease, String>>,
    ) -> Result<PreparedDisplay, String> {
        let (gpu_display, mut gpu_failure) = match bootstrap {
            Some(Ok(display)) => (Some(display), None),
            Some(Err(error)) => (None, Some(error)),
            None => (None, None),
        };
        let software_renderer = match std::env::var("GENEZ_SERVO_RENDERER").as_deref() {
            Ok("software") => true,
            Ok("auto") | Err(std::env::VarError::NotPresent) => false,
            _ => return Err("GENEZ_SERVO_RENDERER must be auto or software".into()),
        };
        // Report the actual adapter before Ready and reuse this tiny warm
        // context for the first page instead of creating a throwaway context.
        let refresh_rate_hz = match std::env::var("GENEZ_REFRESH_RATE_HZ") {
            Ok(value) => value
                .parse::<u16>()
                .ok()
                .filter(|hz| (24..=240).contains(hz))
                .ok_or("GENEZ_REFRESH_RATE_HZ must be an integer between 24 and 240")?,
            Err(std::env::VarError::NotPresent) => REFRESH_RATE_HZ,
            Err(_) => return Err("GENEZ_REFRESH_RATE_HZ must be valid UTF-8".into()),
        };
        let interval = if refresh_rate_hz == REFRESH_RATE_HZ {
            FRAME_DURATION
        } else {
            Duration::from_nanos(1_000_000_000_u64.div_ceil(u64::from(refresh_rate_hz)))
        };
        let frame_clock = Rc::new(FrameClock::new(Instant::now(), interval));
        let initial_context = Rc::new(Self::rendering_context(
            PhysicalSize::new(1, 1),
            software_renderer,
            frame_clock.clone(),
            gpu_display.clone(),
        )?);
        initial_context
            .make_current()
            .map_err(|error| format!("OpenGL context: {error:?}"))?;
        let mut gpu_formats = Vec::new();
        let mut shared = None;
        if let Some(display) = gpu_display
            .as_ref()
            .filter(|_| image_channel && !software_renderer)
        {
            match GpuContext::from_display_lease(display) {
                Ok(context) => {
                    gpu_formats.extend(
                        context
                            .capabilities()
                            .formats
                            .iter()
                            .filter_map(|format| serde_json::to_value(format).ok()),
                    );
                    if std::env::var("GENEZ_DIRECT_GPU").as_deref() != Ok("0") {
                        let _ = context.self_test_shared_surface();
                    }
                    shared = Some(context);
                }
                Err(error) => gpu_failure = Some(error),
            }
        }
        Ok(PreparedDisplay {
            software_renderer,
            initial_context,
            frame_clock,
            gpu_display,
            refresh_rate_hz,
            gpu_failure,
            gpu_formats,
            image_channel,
            shared,
        })
    }

    pub fn with_display(
        settings: SecuritySettings,
        waker: Waker,
        display: PreparedDisplay,
    ) -> Result<Self, String> {
        let policy = settings.compile()?;
        let PreparedDisplay {
            software_renderer,
            initial_context,
            frame_clock,
            gpu_display,
            refresh_rate_hz,
            gpu_failure,
            gpu_formats,
            image_channel,
            shared,
        } = display;
        let gpu_frames = !gpu_formats.is_empty();
        let renderer = initial_context.renderer_name();
        let renderer_backend = if renderer_is_software(&renderer) {
            "software"
        } else {
            "hardware"
        };
        #[cfg(feature = "native-media")]
        let audio_backend = genez_media_gstreamer::backend_name();
        #[cfg(not(feature = "native-media"))]
        let audio_backend = "disabled";
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let mut preferences = Preferences::default();
        Self::configure_preferences(&mut preferences, &settings);
        let web_animations = preferences.dom_web_animations_enabled;
        let media_source = preferences.media_source_enabled;
        let servo = ServoBuilder::default()
            .opts(Opts {
                temporary_storage: true,
                config_dir: None,
                ..Opts::default()
            })
            .preferences(preferences)
            .event_loop_waker(Box::new(waker))
            .build();
        let events = Rc::new(RefCell::new(VecDeque::new()));
        let clock_events = events.clone();
        frame_clock
            .on_interest(move |pending| emit(&clock_events, Event::FrameInterest { pending }));
        let native_network = Rc::new(Cell::new(settings.profile.native_network()));
        servo.set_delegate(Rc::new(GlobalDelegate {
            events: events.clone(),
            policy,
            native_network: native_network.clone(),
        }));
        emit(
            &events,
            Event::Ready {
                protocol: genez_worker::PROTOCOL,
                engine: "Servo",
                version: "0.7.0",
                network: if settings.profile.native_network() {
                    "native-servo"
                } else {
                    "policy-broker"
                },
                document_bytes: true,
                native_network: settings.profile.native_network(),
                native_navigation: true,
                site_service: servo::genez::service().is_some(),
                routed: servo::genez::routed(),
                raw_frames: true,
                delta_frames: true,
                renderer,
                renderer_backend,
                audio_backend,
                media_source,
                webgl: cfg!(feature = "webgl"),
                web_animations,
                refresh_rate_hz,
                focus_events: true,
                visibility_events: true,
                trim_hidden: true,
                advanced_input: true,
                dom_wheel: true,
                smooth_wheel: true,
                scroll_bands: true,
                scroll_patches: true,
                cursor_events: true,
                image_channel,
                gpu_frames,
                gpu_formats,
                gpu_failure,
                external_begin_frame: true,
            },
        );
        Ok(Self {
            servo,
            tabs: HashMap::new(),
            events,
            settings,
            pending: Rc::new(RefCell::new(PendingState::default())),
            native_network,
            software_renderer,
            initial_context: Some(initial_context),
            initial_shared: shared,
            frame_clock,
            readback_pool: Arc::new(ReadbackPool::default()),
            next_frame_id: Cell::new(0),
            gpu_display,
            images: RefCell::new(VecDeque::new()),
            omit_motion_acks: false,
        })
    }

    fn rendering_context(
        size: PhysicalSize<u32>,
        software: bool,
        frame_clock: Rc<FrameClock>,
        gpu_display: Option<DisplayLease>,
    ) -> Result<SoftwareRenderingContext, String> {
        if !software {
            if let Some(display) = gpu_display {
                match SoftwareRenderingContext::new_with_gpu_display(
                    size,
                    display,
                    Some(frame_clock.clone()),
                ) {
                    Ok(context) => return Ok(context),
                    Err(error) => eprintln!(
                        "Host GPU display unavailable ({error:?}); using the compatibility renderer"
                    ),
                }
            }
            match SoftwareRenderingContext::new_with_refresh_driver(size, true, frame_clock.clone())
            {
                Ok(context) => return Ok(context),
                Err(error) => {
                    eprintln!("Hardware rendering unavailable ({error:?}); using software")
                }
            }
        }
        SoftwareRenderingContext::new_with_refresh_driver(size, false, frame_clock)
            .map_err(|error| format!("OpenGL context unavailable: {error:?}"))
    }

    fn configure_preferences(preferences: &mut Preferences, settings: &SecuritySettings) {
        let native = settings.profile.native_network();
        preferences.user_agent = settings.user_agent.clone();
        preferences.genez_identity_languages = settings.identity.languages.join(",");
        preferences.genez_identity_accept_language = settings.identity.accept_language();
        preferences.genez_identity_platform = settings.identity.platform.clone();
        preferences.genez_identity_hardware_concurrency =
            settings.identity.hardware_concurrency.map_or(0, i64::from);
        preferences.intl_locale_override = settings.identity.languages[0].clone();
        preferences.genez_send_dnt = settings.send_dnt;
        preferences.genez_send_gpc = settings.send_gpc;
        preferences.dom_javascript_enabled =
            settings.javascript && settings.profile != SecurityProfile::LockedDown;
        // Servo 0.7 exposes inert Animation objects: Element.animate never
        // starts playback, and currentTime/getAnimations are not implemented.
        // Keep the experimental bindings hidden so feature detection can use
        // the site's CSS/rAF fallback rather than selecting a broken API.
        preferences.dom_web_animations_enabled = false;
        // Keep @font-face source selection (including woff2-variations),
        // shaping and WebRender rasterization on the same variable font axes.
        preferences.layout_variable_fonts_enabled = true;
        preferences.layout_container_queries_enabled = true;
        preferences.layout_css_has_selector_enabled = true;
        // A brokered profile must never invent a subresource request on a form
        // or a document which did not explicitly declare a site icon.
        preferences.dom_default_favicon_enabled = native;
        preferences.dom_intersection_observer_enabled = preferences.dom_javascript_enabled;
        preferences.dom_visual_viewport_enabled = preferences.dom_javascript_enabled;
        preferences.dom_webgl2_enabled = preferences.dom_javascript_enabled;
        #[cfg(feature = "native-media")]
        {
            preferences.media_source_enabled = preferences.dom_javascript_enabled
                && native
                && genez_media_gstreamer::mse::available();
        }
        preferences.network_enforce_tls_enabled = settings.https_only;
        preferences.genez_disable_history = settings.history_disabled;
        preferences.network_http_cache_disabled = !native || settings.history_disabled;
        preferences.network_http_disk_cache = String::new();
        preferences.network_http_proxy_uri = String::new();
        preferences.network_https_proxy_uri = String::new();
        preferences.network_local_directory_listing_enabled = false;
        // Servo exposes register() without ServiceWorkerContainer.ready and
        // always returns None for controller. Sites that feature-detect the
        // container can abort startup on ready.then(...). Keep the upstream
        // default until registration, activation and control work together.
        preferences.dom_serviceworker_enabled = false;
        preferences.dom_sharedworker_enabled = native && settings.javascript;
        preferences.dom_document_cookies_enabled = settings.cookies != CookiePolicy::RejectAll;
        preferences.dom_cookiestore_enabled = native && settings.cookies != CookiePolicy::RejectAll;
        preferences.dom_webstorage_enabled = Self::webstorage_enabled(settings);
        // The upstream backend does not yet provide atomic abort/rollback.
        preferences.dom_indexeddb_enabled = false;
        preferences.dom_storage_manager_api_enabled = native && Self::webstorage_enabled(settings);
        preferences.dom_geolocation_enabled = false;
        preferences.dom_notification_enabled = false;
        preferences.devtools_server_enabled = false;
    }

    fn webstorage_enabled(settings: &SecuritySettings) -> bool {
        settings.storage == StoragePolicy::PageMemory
            && settings.javascript
            && settings.profile != SecurityProfile::LockedDown
    }

    pub fn spin(&self) {
        self.retire_gpu_pools();
        for (&tab, target) in &self.tabs {
            if target.frame_dirty.icon_changed.replace(false)
                && let Some(url) = target.view.url()
                && matches!(url.scheme(), "http" | "https")
                && let Some(image) = target.view.favicon()
                && let Some(rgba) = favicon_pixels(&image)
            {
                emit(
                    &self.events,
                    Event::Favicon {
                        tab,
                        origin: url.origin().ascii_serialization(),
                        rgba: base64::engine::general_purpose::STANDARD.encode(rgba),
                    },
                );
            }
        }
        #[cfg(feature = "native-media")]
        for diagnostic in genez_media_gstreamer::take_diagnostics() {
            emit(
                &self.events,
                Event::MediaStatus {
                    kind: diagnostic.kind,
                    factory: diagnostic.factory,
                    detail: diagnostic.detail,
                },
            );
        }
        let now = Instant::now();
        self.frame_clock.advance(now);
        self.pending.borrow_mut().retire(&self.events, now, None);
        self.servo.spin_event_loop();
    }

    /// Only the embedding process decides when a tab is old enough. Recheck
    /// ownership and activity on the Servo thread before touching the painter.
    fn trim_hidden(&self, target: &Tab) -> bool {
        #[cfg(feature = "native-media")]
        if genez_media_gstreamer::media_in_use() {
            return false;
        }
        if target.visibility.get() != Visibility::Hidden
            || target.view.load_status() != LoadStatus::Complete
            || target.frame_dirty.pending_exports.get() != 0
            || target.mouse_buttons.get() != 0
            || !self.pending.borrow().loads.is_empty()
            || !self.images.borrow().is_empty()
            || !target.gpu_retired.borrow().is_empty()
            || target
                .gpu_ring
                .borrow()
                .as_ref()
                .is_some_and(|ring| !ring.free())
        {
            return false;
        }
        if !target
            .view
            .trim_hidden_renderer(genez_gpu::release_unused_render_memory)
        {
            return false;
        }
        target.visibility.set(Visibility::Trimmed);
        true
    }

    pub fn poll_interval(&self) -> Duration {
        // This only lengthens the fallback timeout. Commands, Servo wakes,
        // frame deadlines and fence retirement still preempt the idle wait.
        let trimmed = !self.tabs.is_empty()
            && self.tabs.values().all(|tab| {
                tab.visibility.get() == Visibility::Trimmed
                    && tab.view.load_status() == LoadStatus::Complete
                    && !tab.frame_dirty.needs_export_paint()
            })
            && self.pending.borrow().loads.is_empty();
        let interval = self.frame_clock.poll_interval(Instant::now(), trimmed);
        if self.tabs.values().any(|tab| {
            tab.gpu_ring
                .borrow()
                .as_ref()
                .is_some_and(|ring| ring.ownership.retiring() && !ring.faulted)
                || tab.gpu_retired.borrow().iter().any(|ring| !ring.faulted)
        }) {
            interval.min(Duration::from_millis(2))
        } else {
            interval
        }
    }
    // Keep the deque allocations across frames. Release the RefCell borrow
    // before handing each event to the owner’s bounded output queues.
    pub fn pop_event(&self) -> Option<Event> {
        self.events.borrow_mut().pop_front()
    }
    pub fn pop_image(&self) -> Option<GpuResponse> {
        self.images.borrow_mut().pop_front()
    }

    fn snapshot_gpu(&self, id: u64, tab: u64, epoch: u64) -> Result<(), String> {
        if self.images.borrow().len() >= 2 {
            return Err("GPU image output is backpressured".into());
        }
        let target = self.tab(tab)?;
        if target.visibility.get() != Visibility::Visible {
            return Err("GPU capture requires a visible page".into());
        }
        let mut ring = target.gpu_ring.borrow_mut();
        let ring = ring
            .as_mut()
            .filter(|ring| ring.epoch == epoch)
            .ok_or("GPU pool/epoch is not configured")?;
        if ring.faulted {
            return Err("GPU pool has an invalid release fence".into());
        }
        ring.poll_releases()?;
        let Some(slot) = ring.ownership.available() else {
            self.images
                .borrow_mut()
                .push_back(GpuResponse::Busy { id, tab, epoch });
            return Ok(());
        };
        let frame_id = self
            .next_frame_id
            .get()
            .checked_add(1)
            .ok_or("GPU frame id exhausted")?;
        target
            ._context
            .make_current()
            .map_err(|error| format!("GPU capture context: {error:?}"))?;
        let size = target._context.size();
        let image = &ring.slots[slot].image;
        if (image.descriptor().width, image.descriptor().height) != (size.width, size.height) {
            return Err("Stale GPU target size".into());
        }
        target.frame_history.borrow_mut().clear();
        let started = trace_render().then(Instant::now);
        let mut direct_paint = None;
        let direct = if ring.direct {
            image
                .render_direct(|fbo| {
                    let painted = target
                        ._context
                        .with_draw_target(fbo, || target.view.paint());
                    direct_paint = started.map(|_| Instant::now());
                    painted
                })
                .ok()
        } else {
            None
        };
        let (fence, painted, bytes) = if let Some(fence) = direct {
            (fence, direct_paint, 0)
        } else {
            // A failed probe or draw permanently disables direct output for
            // this pool. A fresh complete paint precedes the fallback blit.
            let reuse = !ring.direct && ring.partial && target._context.request_retained_paint();
            ring.direct = false;
            target.view.paint();
            target._context.prepare_for_rendering();
            let painted = started.map(|_| Instant::now());
            let damage = target._context.take_damage().filter(|_| reuse).map(|r| {
                crate::frame_transport::FrameRect {
                    x: r.min.x as u32,
                    y: r.min.y as u32,
                    width: r.width() as u32,
                    height: r.height() as u32,
                }
            });
            let rects = ring.damage.next(slot, damage);
            let mut regions = [[0; 4]; crate::frame_transport::MAX_SLOT_REGIONS];
            let mut bytes = 0;
            for (dest, rect) in regions.iter_mut().zip(rects) {
                *dest = [rect.x, rect.y, rect.width, rect.height];
                bytes += rect.byte_len().unwrap_or(0) as u64;
            }
            let fence = image.blit_regions(&regions[..rects.len()])?;
            (fence, painted, bytes)
        };
        ring.ownership.submitted(slot, frame_id)?;
        self.next_frame_id.set(frame_id);
        target.frame_dirty.painted();
        target.report_scroll(&self.events, tab);
        let timings = started.zip(painted).map(|(a, b)| {
            [
                (b - a).as_micros() as u64,
                b.elapsed().as_micros() as u64,
                0,
                bytes,
                self.frame_clock.take_callback_us(),
            ]
        });
        self.images.borrow_mut().push_back(GpuResponse::Frame {
            id,
            tab,
            epoch,
            frame_id,
            slot,
            width: size.width,
            height: size.height,
            direct: ring.direct,
            timings,
            fence,
        });
        Ok(())
    }

    /// Image descriptors are received on a private socket, never accepted from
    /// page JavaScript. Still validate all identities and bounds before import.
    pub fn image_message(&self, mut packet: Packet) {
        let tab = packet.header.get("tab").and_then(serde_json::Value::as_u64);
        let result = (|| -> Result<(), String> {
            if !packet.payload.is_empty() {
                return Err("GPU control packets cannot contain pixel bytes".into());
            }
            let tab = tab.ok_or("GPU packet has no tab")?;
            let releasing = packet
                .header
                .get("event")
                .and_then(serde_json::Value::as_str)
                == Some("gpu_release");
            let Some(target) = self.tabs.get(&tab) else {
                if releasing {
                    return Ok(());
                }
                return Err(format!("Unknown GPU tab {tab}"));
            };
            let epoch = packet
                .header
                .get("epoch")
                .and_then(serde_json::Value::as_u64)
                .filter(|epoch| *epoch > 0)
                .ok_or("Invalid GPU epoch")?;
            match packet
                .header
                .get("event")
                .and_then(serde_json::Value::as_str)
            {
                Some("gpu_pool") => {
                    target.gpu_epochs.borrow_mut().begin_import(
                        epoch,
                        target.gpu_ring.borrow().is_some(),
                        target.gpu_retired.borrow().len(),
                    )?;
                    let descriptors: Vec<SurfaceDescriptor> = serde_json::from_value(
                        packet
                            .header
                            .get("surfaces")
                            .cloned()
                            .ok_or("GPU surfaces absent")?,
                    )
                    .map_err(|_| "Invalid GPU surface descriptors")?;
                    if descriptors.len() != 3 || packet.fds.len() != 3 {
                        return Err(
                            "A GPU pool requires exactly three surfaces and descriptors".into()
                        );
                    }
                    let size = target._context.size();
                    let mut pool_bytes = 0_u64;
                    for descriptor in &descriptors {
                        descriptor.validate()?;
                        pool_bytes = pool_bytes
                            .checked_add(descriptor.byte_extent()?)
                            .ok_or("GPU pool byte count overflow")?;
                        if descriptor.width != size.width || descriptor.height != size.height {
                            return Err("GPU pool dimensions differ from page viewport".into());
                        }
                    }
                    if pool_bytes > 96 * 1024 * 1024 {
                        return Err(
                            "GPU pool exceeds 96 MiB; two generations are limited to 192 MiB"
                                .into(),
                        );
                    }
                    target
                        ._context
                        .make_current()
                        .map_err(|error| format!("GPU import context: {error:?}"))?;
                    if target.shared_context.get().is_none() {
                        let display = self
                            .gpu_display
                            .as_ref()
                            .ok_or("Host GPU bootstrap is unavailable")?;
                        let _ = target
                            .shared_context
                            .set(GpuContext::from_display_lease(display)?);
                    }
                    let context = target.shared_context.get().ok_or("Missing GPU context")?;
                    let direct = std::env::var("GENEZ_DIRECT_GPU").as_deref() != Ok("0")
                        && context.self_test_shared_surface().is_ok()
                        && descriptors
                            .iter()
                            .all(|d| context.validated_format() == Some(d.format_modifier()));
                    let mut slots = Vec::with_capacity(3);
                    for (descriptor, fd) in descriptors.iter().zip(packet.fds.drain(..)) {
                        let image = context.import_surface(descriptor, fd.as_fd())?;
                        slots.push(GpuSlot {
                            image,
                            release: None,
                        });
                    }
                    if let Some(mut previous) = target.gpu_ring.borrow_mut().replace(GpuRing {
                        epoch,
                        slots,
                        ownership: SurfaceSlots::default(),
                        direct,
                        partial: std::env::var("GENEZ_GPU_DAMAGE").as_deref() == Ok("1"),
                        damage: crate::frame_transport::SlotDamage::new(
                            target._context.size().width,
                            target._context.size().height,
                        ),
                        faulted: false,
                    }) {
                        previous.ownership.retire();
                        target.gpu_retired.borrow_mut().push(previous);
                    }
                    emit(&self.events, Event::GpuPoolReady { tab, epoch });
                }
                Some("gpu_release") => {
                    let slot = packet
                        .header
                        .get("slot")
                        .and_then(serde_json::Value::as_u64)
                        .filter(|slot| *slot < 3)
                        .ok_or("Invalid released GPU slot")?
                        as usize;
                    let frame_id = packet
                        .header
                        .get("frame_id")
                        .and_then(serde_json::Value::as_u64)
                        .filter(|frame| *frame > 0)
                        .ok_or("Invalid released GPU frame")?;
                    if packet.fds.len() != 1 {
                        return Err("GPU release requires one native fence".into());
                    }
                    let mut current = target.gpu_ring.borrow_mut();
                    let mut retired = target.gpu_retired.borrow_mut();
                    let ring = current
                        .as_mut()
                        .filter(|ring| ring.epoch == epoch)
                        .or_else(|| retired.iter_mut().find(|ring| ring.epoch == epoch));
                    let Some(ring) = ring else {
                        if target.gpu_epochs.borrow().known_absent(epoch) {
                            return Ok(());
                        }
                        return Err("GPU release references an unknown future epoch".into());
                    };
                    ring.ownership.release(slot, frame_id)?;
                    ring.slots[slot].release = packet.fds.pop();
                }
                Some("gpu_retire_pool") => {
                    if !packet.fds.is_empty() {
                        return Err("GPU pool retirement cannot carry descriptors".into());
                    }
                    let mut current = target.gpu_ring.borrow_mut();
                    let mut retired = target.gpu_retired.borrow_mut();
                    if let Some(ring) = current
                        .as_mut()
                        .filter(|ring| ring.epoch == epoch)
                        .or_else(|| retired.iter_mut().find(|ring| ring.epoch == epoch))
                    {
                        ring.ownership.retire();
                    } else if target.gpu_epochs.borrow().known_absent(epoch) {
                        // Packet handling is serial. A rejected import has
                        // already unwound and destroyed its partial imports
                        // before this later retirement packet can be handled.
                        emit(&self.events, Event::GpuPoolRetired { tab, epoch });
                    } else {
                        return Err("Cannot retire an unknown future GPU pool".into());
                    }
                }
                _ => return Err("Unsupported GPU image control event".into()),
            }
            Ok(())
        })();
        if let Err(reason) = result {
            emit(
                &self.events,
                Event::GpuFallback {
                    id: None,
                    tab,
                    reason,
                },
            );
        }
    }
    pub fn error(&self, id: Option<u64>, tab: Option<u64>, message: String) {
        emit(&self.events, Event::Error { id, tab, message });
    }

    /// Returns false only for an explicit process shutdown.
    pub fn handle(&mut self, request: Request) -> bool {
        let id = request.id;
        match self.apply(id, request.command) {
            Ok(keep_running) => keep_running,
            Err(message) => {
                self.error(Some(id), None, message);
                true
            }
        }
    }

    fn tab(&self, tab: u64) -> Result<&Tab, String> {
        self.tabs
            .get(&tab)
            .ok_or_else(|| format!("Unknown tab {tab}"))
    }

    fn storage_snapshot(&self, tab: u64, clear: bool) -> Result<(), String> {
        self.tab(tab)?;
        let types = StorageType::Local | StorageType::Session;
        let manager = self.servo.site_data_manager();
        if clear {
            // Use SiteDataManager's native names: registered domains or exact
            // hosts for IP/localhost, matching storage deletion normalization.
            // The browser owns one process per page, so all these sites belong
            // to the isolated page profile being cleared.
            let names: Vec<_> = manager
                .site_data(types)
                .into_iter()
                .map(|site| site.name())
                .collect();
            let names: Vec<_> = names.iter().map(String::as_str).collect();
            manager.clear_site_data(&names, types);
        }
        // Query messages follow clear messages on the same native channels.
        let sites = manager
            .site_data(types)
            .into_iter()
            .take(64)
            .map(|site| {
                let storage_types = site.storage_types();
                StorageSite {
                    site: site.name(),
                    local: storage_types.contains(StorageType::Local),
                    session: storage_types.contains(StorageType::Session),
                }
            })
            .collect();
        emit(
            &self.events,
            Event::Storage {
                tab,
                sites,
                cleared: clear,
            },
        );
        Ok(())
    }

    fn dimensions(width: u32, height: u32) -> Result<PhysicalSize<u32>, String> {
        if width == 0
            || height == 0
            || width > 4096
            || height > 4096
            || u64::from(width) * u64::from(height) > 8_388_608
        {
            return Err(
                "Viewport must contain 1..8,388,608 pixels with each dimension <=4096".into(),
            );
        }
        Ok(PhysicalSize::new(width, height))
    }

    fn apply(&mut self, id: u64, command: Command) -> Result<bool, String> {
        let omit_receipt = self.omit_motion_acks && command.is_continuous_motion();
        match command {
            Command::Open {
                tab,
                url,
                html,
                body_base64,
                native_navigation,
                resources,
                brokered,
                local,
                settings,
                headers,
                width,
                height,
                visible,
            } => {
                if self.tabs.contains_key(&tab) {
                    return Err("Close the existing tab before reusing its id".into());
                }
                if self.tabs.len() >= MAX_TABS {
                    return Err("Tab limit reached".into());
                }
                let size = Self::dimensions(width, height)?;
                let settings = settings.as_ref().unwrap_or(&self.settings);
                settings.validate()?;
                if settings.profile.native_network()
                    && self.tabs.values().any(|tab| tab.document.local != local)
                {
                    return Err("Local and networked pages require separate workers".into());
                }
                if native_navigation
                    && (!settings.profile.native_network()
                        || local
                        || !html.is_empty()
                        || body_base64.is_some()
                        || !resources.is_empty()
                        || !headers.is_empty())
                {
                    return Err("Native navigation requires a native profile, a non-local URL and no supplied document bytes, headers or bundle".into());
                }
                if settings.profile.native_network() != self.settings.profile.native_network()
                    || (settings.profile.native_network()
                        && (settings.profile != self.settings.profile
                            || settings.blocked_domains != self.settings.blocked_domains
                            || settings.https_only != self.settings.https_only
                            || settings.storage != self.settings.storage))
                    || (settings.cookies != CookiePolicy::RejectAll)
                        != (self.settings.cookies != CookiePolicy::RejectAll)
                    || (settings.profile.native_network()
                        && settings.javascript != self.settings.javascript)
                {
                    return Err("Network, cookie and JavaScript policies are process-wide; start a matching worker".into());
                }
                if settings.user_agent != self.settings.user_agent {
                    return Err(
                        "Servo User-Agent is process-wide; start a worker with matching settings"
                            .into(),
                    );
                }
                if settings.identity != self.settings.identity
                    || settings.send_dnt != self.settings.send_dnt
                    || settings.send_gpc != self.settings.send_gpc
                {
                    return Err("Browser identity and privacy signals are process-wide; start a worker with matching settings".into());
                }
                if Self::webstorage_enabled(settings) != Self::webstorage_enabled(&self.settings) {
                    return Err("Servo storage policy is process-wide; start a worker with matching settings".into());
                }
                let mut document = OfflineDocument::new_with_body(
                    &url,
                    html,
                    body_base64,
                    resources,
                    settings,
                    local,
                )?;
                document.brokered = brokered;
                document.headers = headers;
                if native_navigation {
                    document.skip_initial_document();
                }
                response_headers(
                    &document.headers,
                    None,
                    document.javascript,
                    true,
                    document.javascript_network,
                )?;
                let document = Rc::new(document);
                self.native_network.set(document.native_network);
                let context = match self.initial_context.take() {
                    Some(context) => {
                        context.resize(size);
                        context
                    }
                    None => Rc::new(Self::rendering_context(
                        size,
                        self.software_renderer,
                        self.frame_clock.clone(),
                        self.gpu_display.clone(),
                    )?),
                };
                context
                    .make_current()
                    .map_err(|e| format!("OpenGL context: {e:?}"))?;
                let frame_dirty = Rc::new(FrameInvalidation::default());
                let frame_history = Rc::new(RefCell::new(FrameHistory::default()));
                let controls = Rc::new(controls::Controls::new(tab, self.events.clone()));
                let delegate = Rc::new(TabDelegate {
                    controls: controls.clone(),
                    tab,
                    document: document.clone(),
                    frame_dirty: frame_dirty.clone(),
                    frame_history: frame_history.clone(),
                    events: self.events.clone(),
                    pending: self.pending.clone(),
                });
                let view = WebViewBuilder::new(&self.servo, context.clone())
                    .url(Url::parse(&url).map_err(|_| "Invalid initial document URL")?)
                    .delegate(delegate)
                    .clipboard_delegate(controls.clone())
                    .build();
                let target = Tab {
                    controls,
                    view,
                    visibility: Cell::new(Visibility::Visible),
                    _context: context,
                    javascript: document.javascript,
                    document,
                    frame_dirty,
                    frame_history,
                    shared_context: self
                        .initial_shared
                        .take()
                        .map(std::cell::OnceCell::from)
                        .unwrap_or_default(),
                    gpu_ring: RefCell::new(None),
                    gpu_epochs: RefCell::new(PoolEpochs::default()),
                    gpu_retired: RefCell::new(Vec::new()),
                    modifiers: Cell::new(Modifiers::empty()),
                    mouse_buttons: Cell::new(0),
                };
                target.set_visible(visible);
                self.tabs.insert(tab, target);
                emit(&self.events, Event::Accepted { id, tab });
            }
            Command::Navigate { tab, url } => {
                let target = self.tab(tab)?;
                if !target.document.native_network {
                    return Err("Native navigation requires a native profile".into());
                }
                if url.len() > 8192 {
                    return Err("Navigation URL exceeds 8192 bytes".into());
                }
                let url = Url::parse(&url).map_err(|_| "Invalid navigation URL")?;
                let top = target
                    .view
                    .url()
                    .unwrap_or_else(|| target.document.url.clone());
                let decision = target
                    .document
                    .policy
                    .evaluate(&top, &url, RequestKind::Document);
                if !decision.allowed {
                    return Err(decision.reason);
                }
                target.frame_history.borrow_mut().clear();
                target.view.load(url);
                emit(&self.events, Event::Accepted { id, tab });
            }
            Command::Reload { tab } => {
                let target = self.tab(tab)?;
                target.frame_history.borrow_mut().clear();
                target.view.reload();
                emit(&self.events, Event::Accepted { id, tab });
            }
            Command::EnableHistory { tab } => {
                let target = self.tab(tab)?;
                target.view.clear_session_history();
                let mut prefs = servo::prefs::get().clone();
                prefs.genez_disable_history = false;
                servo::prefs::set(prefs);
                emit(&self.events, Event::Accepted { id, tab });
            }
            Command::Back { tab } => {
                let target = self.tab(tab)?;
                if !servo::prefs::get().genez_disable_history && target.view.can_go_back() {
                    target.frame_history.borrow_mut().clear();
                    target.view.go_back(1);
                }
                emit(&self.events, Event::Accepted { id, tab });
            }
            Command::Forward { tab } => {
                let target = self.tab(tab)?;
                if !servo::prefs::get().genez_disable_history && target.view.can_go_forward() {
                    target.frame_history.borrow_mut().clear();
                    target.view.go_forward(1);
                }
                emit(&self.events, Event::Accepted { id, tab });
            }
            Command::Tool { tab, action } => {
                let target = self.tab(tab)?;
                target.controls.command(&target.view, action)?;
                emit(&self.events, Event::Accepted { id, tab });
            }
            Command::Stop { tab } => {
                self.tab(tab)?.view.stop_loading();
                emit(&self.events, Event::Accepted { id, tab });
            }
            Command::Ping { compact_history } => {
                // Servo consults this preference when committing/traversing a
                // document. Keep URL entries and same-document state. Only
                // inactive pipelines become reloadable on the next traversal.
                if compact_history && servo::prefs::get().session_history_max_length != 0 {
                    let mut prefs = servo::prefs::get().clone();
                    prefs.session_history_max_length = 0;
                    servo::prefs::set(prefs);
                }
                emit(&self.events, Event::Pong { id });
            }
            Command::ConfigurePresentation {
                external_clock,
                refresh_millihertz,
                omit_motion_acks,
            } => {
                self.frame_clock
                    .configure(external_clock, refresh_millihertz)?;
                self.omit_motion_acks = external_clock && omit_motion_acks;
                emit(&self.events, Event::Accepted { id, tab: 0 });
            }
            Command::BeginFrame { sequence } => self.frame_clock.begin_frame(sequence)?,
            Command::SnapshotGpu { tab, epoch } => {
                let result = self.snapshot_gpu(id, tab, epoch);
                if let Err(reason) = result {
                    emit(
                        &self.events,
                        Event::GpuFallback {
                            id: Some(id),
                            tab: Some(tab),
                            reason,
                        },
                    );
                }
            }
            Command::InspectStorage { tab } => self.storage_snapshot(tab, false)?,
            Command::ClearStorage { tab } => self.storage_snapshot(tab, true)?,
            Command::ResourceResponse {
                tab,
                request,
                status,
                url,
                headers,
                body_base64,
                error,
            } => {
                let Some(pending) = self.pending.borrow_mut().take_response(
                    &self.events,
                    (tab, request),
                    Instant::now(),
                )?
                else {
                    return Ok(true);
                };
                if let Some(error) = error {
                    emit(
                        &self.events,
                        Event::Resource {
                            tab: Some(tab),
                            url: pending.url.to_string(),
                            kind: pending.destination,
                            allowed: false,
                            reason: error.chars().take(2048).collect(),
                            bytes: 0,
                        },
                    );
                    return Ok(true);
                }
                if url.len() > 8192 || body_base64.len() > MAX_RESOURCE_BYTES.div_ceil(3) * 4 {
                    return Err("Broker response exceeds the URL or body limit".into());
                }
                let mut url = Url::parse(&url).map_err(|_| "Invalid broker response URL")?;
                url.set_fragment(None);
                let decision = pending.document.decision(&url, pending.kind);
                if !decision.allowed {
                    return Err(format!("Broker response denied: {}", decision.reason));
                }
                if !(200..=599).contains(&status) {
                    return Err("Invalid broker response HTTP status".into());
                }
                let body = base64::engine::general_purpose::STANDARD
                    .decode(body_base64)
                    .map_err(|_| "Invalid broker response base64")?;
                if body.len() > MAX_RESOURCE_BYTES {
                    return Err("Broker response exceeds 2 MiB".into());
                }
                let headers = response_headers(
                    &headers,
                    None,
                    pending.document.javascript,
                    false,
                    pending.document.javascript_network,
                )?;
                let allowed = (200..300).contains(&status);
                emit(
                    &self.events,
                    Event::Resource {
                        tab: Some(tab),
                        url: observed_url(&url),
                        kind: pending.destination,
                        allowed,
                        reason: if allowed {
                            "Trusted broker response".into()
                        } else {
                            format!("HTTP {status}")
                        },
                        bytes: body.len(),
                    },
                );
                pending.load.respond(
                    WebResourceResponse::new(url)
                        .status_code(
                            StatusCode::from_u16(status).map_err(|_| "Invalid HTTP status")?,
                        )
                        .headers(headers),
                    body,
                );
            }
            Command::Wheel {
                tab,
                x,
                y,
                dx,
                dy,
                smooth,
            } => {
                if ![x, y, dx, dy].into_iter().all(f32::is_finite) {
                    return Err("Invalid wheel event".into());
                }
                let delta = servo::WheelDelta {
                    x: -f64::from(dx.clamp(-100_000., 100_000.)),
                    y: -f64::from(dy.clamp(-100_000., 100_000.)),
                    z: 0.,
                    mode: servo::WheelMode::DeltaPixel,
                };
                let view = &self.tab(tab)?.view;
                let wheel = servo::WheelEvent::new(delta, DevicePoint::new(x, y).into());
                if smooth {
                    view.notify_discrete_wheel_event(wheel);
                } else {
                    view.notify_input_event(servo::InputEvent::Wheel(wheel));
                }
                if !omit_receipt {
                    emit(&self.events, Event::Accepted { id, tab });
                }
            }
            Command::SeekRoot { tab, position } => {
                if !(0.0..=1.0).contains(&position) {
                    return Err("Invalid root scroll position".into());
                }
                self.tab(tab)?.view.seek_root_scroll(position);
                if !omit_receipt {
                    emit(&self.events, Event::Accepted { id, tab });
                }
            }
            Command::Scroll { tab, x, y, dx, dy } => {
                if ![x, y, dx, dy].into_iter().all(f32::is_finite) {
                    return Err("Scroll coordinates and deltas must be finite".into());
                }
                self.tab(tab)?.view.notify_scroll_event(
                    Scroll::Delta(
                        DeviceVector2D::new(
                            dx.clamp(-100_000., 100_000.),
                            dy.clamp(-100_000., 100_000.),
                        )
                        .into(),
                    ),
                    DevicePoint::new(x, y).into(),
                );
                if !omit_receipt {
                    emit(&self.events, Event::Accepted { id, tab });
                }
            }
            Command::Resize { tab, width, height } => {
                let size = Self::dimensions(width, height)?;
                let target = self.tab(tab)?;
                target
                    ._context
                    .make_current()
                    .map_err(|error| format!("GPU resize context: {error:?}"))?;
                if let Some(ring) = target.gpu_ring.borrow_mut().as_mut() {
                    ring.ownership.retire();
                }
                target.frame_history.borrow_mut().clear();
                target.view.resize(size);
                target.view.notify_screen_geometry_changed();
                emit(&self.events, Event::Accepted { id, tab });
            }
            Command::Evaluate { tab, script } => {
                let target = self.tab(tab)?;
                if !target.javascript {
                    return Err("JavaScript disabled by Genez security settings".into());
                }
                if script.len() > MAX_RESOURCE_BYTES {
                    return Err("Script exceeds size limit".into());
                }
                let events = self.events.clone();
                target
                    .view
                    .evaluate_javascript(script, move |result| match result {
                        Ok(value) => match serde_json::to_value(value) {
                            Ok(value) => emit(&events, Event::Evaluation { id, tab, value }),
                            Err(error) => emit(
                                &events,
                                Event::Error {
                                    id: Some(id),
                                    tab: Some(tab),
                                    message: error.to_string(),
                                },
                            ),
                        },
                        Err(error) => emit(
                            &events,
                            Event::Error {
                                id: Some(id),
                                tab: Some(tab),
                                message: format!("JavaScript: {error:?}"),
                            },
                        ),
                    });
            }
            Command::TrimHidden { tab } => {
                let scheduled = self.trim_hidden(self.tab(tab)?);
                emit(&self.events, Event::TrimResult { id, tab, scheduled });
            }
            Command::Visibility { tab, visible } => {
                let target = self.tab(tab)?;
                let changed = target.set_visible(visible);
                if changed && !visible {
                    self.readback_pool.clear();
                }
                if changed && visible {
                    // A hidden tab can already own an unconsumed invalidation.
                    // Re-announcing it on reveal makes a fresh capture possible
                    // without waiting for another animation or DOM mutation.
                    target.frame_dirty.invalidate();
                    emit(&self.events, Event::Frame { tab });
                }
                emit(&self.events, Event::Accepted { id, tab });
            }
            Command::Focus { tab, focused } => {
                let target = self.tab(tab)?;
                if !focused {
                    release_mouse_buttons(target);
                    synchronize_modifiers(target, InputModifiers::default());
                    target
                        .view
                        .notify_input_event(InputEvent::MouseLeftViewport(
                            MouseLeftViewportEvent::default(),
                        ));
                }
                target.view.set_focused(focused);
                emit(&self.events, Event::Accepted { id, tab });
            }
            Command::Pointer {
                tab,
                x,
                y,
                action,
                button,
                modifiers,
            } => {
                if !x.is_finite()
                    || !y.is_finite()
                    || x.abs() > 1_000_000.0
                    || y.abs() > 1_000_000.0
                {
                    return Err("Pointer coordinates must be finite and bounded".into());
                }
                let target = self.tab(tab)?;
                let view = &target.view;
                if matches!(action, PointerAction::Down) {
                    view.set_focused(true);
                }
                synchronize_modifiers(target, modifiers);
                let point = DevicePoint::new(x, y).into();
                view.notify_input_event(InputEvent::MouseMove(MouseMoveEvent::new(point)));
                let (button, mask) = native_mouse_button(button);
                match action {
                    PointerAction::Move => {}
                    PointerAction::Down => {
                        target.mouse_buttons.set(target.mouse_buttons.get() | mask);
                        view.notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                            MouseButtonAction::Down,
                            button,
                            point,
                        )));
                    }
                    PointerAction::Up => {
                        target.mouse_buttons.set(target.mouse_buttons.get() & !mask);
                        view.notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                            MouseButtonAction::Up,
                            button,
                            point,
                        )));
                    }
                }
                if !omit_receipt {
                    emit(&self.events, Event::Accepted { id, tab });
                }
            }
            Command::PointerLeave { tab } => {
                self.tab(tab)?
                    .view
                    .notify_input_event(InputEvent::MouseLeftViewport(
                        MouseLeftViewportEvent::default(),
                    ));
                emit(&self.events, Event::Accepted { id, tab });
            }
            Command::Key {
                tab,
                key,
                down,
                repeat,
                modifiers,
            } => {
                if key.len() > 128 {
                    return Err("DOM key exceeds size limit".into());
                }
                let key: Key = key.parse().map_err(|_| "Invalid DOM key".to_owned())?;
                let target = self.tab(tab)?;
                target.view.set_focused(true);
                synchronize_modifiers(target, modifiers);
                let mut event = KeyboardEvent::from_state_and_key(
                    if down { KeyState::Down } else { KeyState::Up },
                    key,
                );
                event.event.modifiers = target.modifiers.get();
                event.event.repeat = repeat;
                target.view.notify_input_event(InputEvent::Keyboard(event));
                emit(&self.events, Event::Accepted { id, tab });
            }
            Command::Text { tab, text } => {
                // Validate the entire batch before dispatch: a rejected paste
                // must not leave an unexpectedly truncated input value.
                if text.len() > 8192 || text.chars().count() > 4096 {
                    return Err("Text input exceeds 8192 bytes or 4096 Unicode characters".into());
                }
                let target = self.tab(tab)?;
                let view = &target.view;
                view.set_focused(true);
                // Text/paste is committed text, not Ctrl/Alt shortcuts. Keep
                // our cached modifier state aligned with these native events.
                synchronize_modifiers(target, InputModifiers::default());
                for character in text.chars() {
                    let key = Key::Character(character.to_string());
                    for state in [KeyState::Down, KeyState::Up] {
                        view.notify_input_event(InputEvent::Keyboard(
                            KeyboardEvent::from_state_and_key(state, key.clone()),
                        ));
                    }
                }
                emit(&self.events, Event::Accepted { id, tab });
            }
            Command::SnapshotDelta {
                tab,
                base_id,
                scroll_y,
                scroll_patches,
            } => {
                let target = self.tab(tab)?;
                let size = target._context.size();
                let byte_len = crate::frame_transport::checked_frame_len(size.width, size.height)
                    .ok_or("Delta frame exceeds 4096 per side or 32 MiB")?;
                let frame_id = self
                    .next_frame_id
                    .get()
                    .checked_add(1)
                    .ok_or("Native frame id exhausted")?;
                target
                    ._context
                    .make_current()
                    .map_err(|error| format!("OpenGL context: {error:?}"))?;
                let trace = trace_render();
                let start = trace.then(std::time::Instant::now);
                let retained =
                    target
                        .frame_history
                        .borrow()
                        .can_patch(base_id, size.width, size.height)
                        && target._context.request_retained_paint();
                target.view.paint();
                target.frame_dirty.painted();
                let painted = trace.then(std::time::Instant::now);
                let mut damage = target._context.take_damage();
                if retained && damage.is_none() {
                    // A failed retained render must never become a valid base.
                    target.view.paint();
                    damage = target._context.take_damage();
                    if damage.is_none() {
                        return Err("Retained and recovery paints failed".into());
                    }
                }
                let offset = target.report_scroll(&self.events, tab);
                let scroll_y = target
                    .frame_history
                    .borrow_mut()
                    .predict_scroll(offset, scroll_y);
                let full = DeviceIntRect::from_origin_and_size(
                    DeviceIntPoint::new(0, 0),
                    DeviceIntSize::new(size.width as i32, size.height as i32),
                );
                let region = damage
                    .filter(|r| {
                        retained
                            && (r == &DeviceIntRect::zero()
                                || (!r.is_empty() && full.contains_box(r)))
                    })
                    .unwrap_or(full);
                let partial = region != full;
                let bottom_up = retained && !partial && scroll_y.is_none();
                let rect = crate::frame_transport::FrameRect {
                    x: region.min.x as u32,
                    y: region.min.y as u32,
                    width: region.width() as u32,
                    height: region.height() as u32,
                };
                let read_bytes = rect
                    .byte_len()
                    .filter(|n| *n <= byte_len)
                    .ok_or("Invalid region")?;
                let pixels = if read_bytes == 0 {
                    crate::frame_transport::FramePixels::owned(Vec::new())
                } else {
                    // Device coordinates are top-left, GL reads from the lower left.
                    let source = DeviceIntRect::from_origin_and_size(
                        DeviceIntPoint::new(region.min.x, size.height as i32 - region.max.y),
                        region.size(),
                    );
                    let buffer = self.readback_pool.take(read_bytes);
                    let bytes = if bottom_up {
                        target._context.read_gl_rows(source, buffer)
                    } else {
                        target
                            ._context
                            .read_to_image_with_buffer(source, buffer)
                            .map(|image| image.into_raw())
                    }
                    .ok_or("No painted Servo delta frame is available")?;
                    self.readback_pool.share(bytes)
                };
                let read = trace.then(std::time::Instant::now);
                let shifted = scroll_y.filter(|_| !partial).and_then(|dy| {
                    target.frame_history.borrow_mut().try_scroll(
                        frame_id,
                        (size.width, size.height),
                        &pixels,
                        base_id,
                        dy,
                        scroll_patches,
                    )
                });
                let scroll_y = scroll_y.filter(|_| shifted.is_some());
                let packet = if let Some(packet) = shifted {
                    packet
                } else if partial || bottom_up {
                    target.frame_history.borrow_mut().patch(
                        frame_id,
                        base_id.ok_or("Missing regional base")?,
                        rect,
                        pixels,
                        bottom_up,
                    )?
                } else {
                    target.frame_history.borrow_mut().encode(
                        frame_id,
                        size.width,
                        size.height,
                        pixels,
                        base_id,
                    )?
                };
                let timings = match (start, painted, read) {
                    (Some(a), Some(b), Some(c)) => Some([
                        (b - a).as_micros() as u64,
                        (c - b).as_micros() as u64,
                        c.elapsed().as_micros() as u64,
                        read_bytes as u64,
                        self.frame_clock.take_callback_us(),
                    ]),
                    _ => None,
                };
                self.next_frame_id.set(frame_id);
                emit(
                    &self.events,
                    Event::FrameDelta {
                        id,
                        tab,
                        width: size.width,
                        height: size.height,
                        frame_id,
                        base_id: packet.base_id,
                        byte_len: packet.pixels.len(),
                        format: "rgba8",
                        rects: packet.rects,
                        timings,
                        scroll_y,
                        rgba: packet.pixels,
                    },
                );
            }
            Command::SnapshotRaw { tab } => {
                let target = self.tab(tab)?;
                let size = target._context.size();
                let byte_len = (size.width as usize)
                    .checked_mul(size.height as usize)
                    .and_then(|pixels| pixels.checked_mul(4))
                    .ok_or_else(|| "Raw frame dimensions overflow".to_owned())?;
                if size.width == 0
                    || size.height == 0
                    || size.width > 4096
                    || size.height > 4096
                    || byte_len > MAX_RAW_FRAME_BYTES
                {
                    return Err("Raw frame exceeds 4096 per side or 32 MiB".into());
                }
                target
                    ._context
                    .make_current()
                    .map_err(|error| format!("OpenGL context: {error:?}"))?;
                target.view.paint();
                target.frame_dirty.painted();
                target.report_scroll(&self.events, tab);
                let rect = DeviceIntRect::from_origin_and_size(
                    DeviceIntPoint::new(0, 0),
                    DeviceIntSize::new(size.width as i32, size.height as i32),
                );
                let image = target
                    ._context
                    .read_to_image(rect)
                    .ok_or_else(|| "No painted Servo frame is available".to_owned())?;
                emit(
                    &self.events,
                    Event::FrameRaw {
                        id,
                        tab,
                        width: size.width,
                        height: size.height,
                        byte_len,
                        format: "rgba8",
                        rgba: image.into_raw(),
                    },
                );
            }
            Command::Screenshot { tab, live } => {
                if live {
                    let target = self.tab(tab)?;
                    target
                        ._context
                        .make_current()
                        .map_err(|error| format!("OpenGL context: {error:?}"))?;
                    target.view.paint();
                    target.frame_dirty.painted();
                    let size = target._context.size();
                    let rect = DeviceIntRect::from_origin_and_size(
                        DeviceIntPoint::new(0, 0),
                        DeviceIntSize::new(size.width as i32, size.height as i32),
                    );
                    let image = target
                        ._context
                        .read_to_image(rect)
                        .ok_or_else(|| "No painted Servo frame is available".to_owned())?;
                    let mut png = Cursor::new(Vec::new());
                    image
                        .write_to(&mut png, image::ImageFormat::Png)
                        .map_err(|error| error.to_string())?;
                    emit(
                        &self.events,
                        Event::Screenshot {
                            id,
                            tab,
                            width: size.width,
                            height: size.height,
                            png_base64: base64::engine::general_purpose::STANDARD
                                .encode(png.into_inner()),
                        },
                    );
                    return Ok(true);
                }
                let events = self.events.clone();
                let target = self.tab(tab)?;
                let frame_dirty = target.frame_dirty.clone();
                frame_dirty.begin_export()?;
                target.view.take_screenshot(None, move |result| {
                    frame_dirty.finish_export();
                    match result {
                        Ok(image) => {
                            frame_dirty.painted();
                            let width = image.width();
                            let height = image.height();
                            let mut png = Cursor::new(Vec::new());
                            match image.write_to(&mut png, image::ImageFormat::Png) {
                                Ok(()) => emit(
                                    &events,
                                    Event::Screenshot {
                                        id,
                                        tab,
                                        width,
                                        height,
                                        png_base64: base64::engine::general_purpose::STANDARD
                                            .encode(png.into_inner()),
                                    },
                                ),
                                Err(error) => emit(
                                    &events,
                                    Event::Error {
                                        id: Some(id),
                                        tab: Some(tab),
                                        message: error.to_string(),
                                    },
                                ),
                            }
                        }
                        Err(error) => emit(
                            &events,
                            Event::Error {
                                id: Some(id),
                                tab: Some(tab),
                                message: format!("Screenshot: {error:?}"),
                            },
                        ),
                    }
                });
                // The dirty notification may already have been delivered and
                // coalesced before this command. Consume that existing frame
                // immediately so a stable export does not wait on itself.
                target.view.paint();
                target.frame_dirty.painted();
            }
            Command::Close { tab } => {
                self.pending
                    .borrow_mut()
                    .retire(&self.events, Instant::now(), Some(tab));
                if let Some(target) = self.tabs.get(&tab) {
                    let _ = target._context.make_current();
                    target.gpu_ring.borrow_mut().take();
                    target.gpu_retired.borrow_mut().clear();
                }
                self.tabs
                    .remove(&tab)
                    .ok_or_else(|| format!("Unknown tab {tab}"))?;
                emit(&self.events, Event::Closed { tab });
            }
            Command::Shutdown => {
                self.pending.borrow_mut().loads.clear();
                self.clear_gpu_rings();
                self.tabs.clear();
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn clear_gpu_rings(&self) {
        for target in self.tabs.values() {
            let _ = target._context.make_current();
            target.gpu_ring.borrow_mut().take();
            target.gpu_retired.borrow_mut().clear();
        }
    }

    fn retire_gpu_pools(&self) {
        for (&tab, target) in &self.tabs {
            if target.gpu_ring.borrow().is_none() && target.gpu_retired.borrow().is_empty() {
                continue;
            }
            let mut current = target.gpu_ring.borrow_mut();
            let mut retired = target.gpu_retired.borrow_mut();
            if let Err(error) = target._context.make_current() {
                // Never acknowledge deletion if the context could not be made
                // current: imported GL objects still retain this generation.
                let mut report = false;
                for ring in current.iter_mut().chain(retired.iter_mut()) {
                    report |= !ring.faulted;
                    ring.faulted = true;
                    ring.ownership.retire();
                }
                if report {
                    emit(
                        &self.events,
                        Event::GpuFallback {
                            id: None,
                            tab: Some(tab),
                            reason: format!("GPU retirement context: {error:?}"),
                        },
                    );
                }
                continue;
            }
            for ring in current.iter_mut().chain(retired.iter_mut()) {
                if let Err(reason) = ring.poll_releases() {
                    // An invalid fence never grants reuse or retirement. Keep
                    // its allocation owned until shutdown and report once.
                    ring.faulted = true;
                    ring.ownership.retire();
                    emit(
                        &self.events,
                        Event::GpuFallback {
                            id: None,
                            tab: Some(tab),
                            reason,
                        },
                    );
                }
            }
            if current
                .as_ref()
                .is_some_and(|ring| ring.ownership.retiring() && ring.free())
            {
                let epoch = current.take().expect("retiring current pool").epoch;
                emit(&self.events, Event::GpuPoolRetired { tab, epoch });
            }
            let mut index = 0;
            while index < retired.len() {
                if retired[index].ownership.retiring() && retired[index].free() {
                    let ring = retired.remove(index);
                    let epoch = ring.epoch;
                    drop(ring);
                    emit(&self.events, Event::GpuPoolRetired { tab, epoch });
                } else {
                    index += 1;
                }
            }
        }
    }
}

impl Drop for ServoActor {
    fn drop(&mut self) {
        self.pending.borrow_mut().loads.clear();
        self.clear_gpu_rings();
        self.tabs.clear();
    }
}

fn trace_render() -> bool {
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TRACE.get_or_init(|| std::env::var("GENEZ_RENDER_TRACE").as_deref() == Ok("1"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn broker_credits_are_reused_and_only_known_late_responses_are_discarded() {
        let now = Instant::now();
        let events = Events::default();
        let policy = SecuritySettings::for_servo(SecurityProfile::Balanced);
        let document = Rc::new(
            OfflineDocument::new("https://site.test/", String::new(), vec![], &policy).unwrap(),
        );
        let mut state = PendingState::default();
        for n in 1..=7 {
            let url = document.url.join(&n.to_string()).unwrap();
            state.loads.insert(
                (1, n),
                PendingLoad {
                    load: GuardedLoad {
                        load: None,
                        url: url.clone(),
                    },
                    document: document.clone(),
                    deadline: now
                        + if n == 1 {
                            Duration::from_secs(1)
                        } else {
                            BROKER_DEADLINE
                        },
                    kind: if n == 6 {
                        RequestKind::Script
                    } else {
                        RequestKind::Image
                    },
                    destination: String::new(),
                    queued: Some(Event::ResourceRequest {
                        tab: 1,
                        request: n,
                        timeout_ms: 0,
                        url: url.to_string(),
                        kind: String::new(),
                        method: "GET".into(),
                        headers: vec![],
                    }),
                    url,
                },
            );
            state.dispatch(&events, now);
        }
        assert_eq!(events.borrow().len(), BROKER_SLOTS);
        assert!(state.take_response(&events, (1, 7), now).is_err());
        assert!(state.take_response(&events, (1, 2), now).unwrap().is_some());
        assert!(matches!(
            events.borrow().back(),
            Some(Event::ResourceRequest { request: 6, .. })
        ));
        let later = now + Duration::from_secs(2);
        state.retire(&events, later, None);
        assert!(matches!(
            events.borrow().back(),
            Some(Event::ResourceRequest {
                request: 5,
                timeout_ms: 13000,
                ..
            })
        ));
        assert!(state.take_response(&events, (2, 1), later).is_err());
        assert!(
            state
                .take_response(&events, (1, 1), later)
                .unwrap()
                .is_none()
        );
        assert!(state.take_response(&events, (1, 1), later).is_err());
        state.retire(&events, later, Some(1));
        assert!(state.loads.is_empty());
        assert!(
            state
                .take_response(&events, (1, 3), later)
                .unwrap()
                .is_none()
        );
        assert!(state.take_response(&events, (1, 7), later).is_err());
    }

    #[test]
    fn incomplete_animation_bindings_remain_hidden_and_javascript_preferences_are_applied() {
        let mut settings = SecuritySettings::default();
        let mut preferences = Preferences::default();
        ServoActor::configure_preferences(&mut preferences, &settings);
        assert!(!preferences.dom_web_animations_enabled);
        assert!(preferences.dom_webgl2_enabled);
        assert!(preferences.dom_intersection_observer_enabled);
        assert!(preferences.dom_visual_viewport_enabled);
        settings.javascript = false;
        ServoActor::configure_preferences(&mut preferences, &settings);
        assert!(!preferences.dom_web_animations_enabled);
        assert!(!preferences.dom_webgl2_enabled);
        assert!(!preferences.dom_intersection_observer_enabled);
        assert!(!preferences.dom_visual_viewport_enabled);
    }

    #[test]
    fn incomplete_service_workers_do_not_affect_shared_workers() {
        for profile in [
            SecurityProfile::Standard,
            SecurityProfile::BalancedInteractive,
            SecurityProfile::Balanced,
            SecurityProfile::Strict,
            SecurityProfile::LockedDown,
        ] {
            let mut preferences = Preferences::default();
            let settings = SecuritySettings::for_profile(profile);
            ServoActor::configure_preferences(&mut preferences, &settings);
            assert!(!preferences.dom_serviceworker_enabled);
            assert_eq!(
                preferences.dom_sharedworker_enabled,
                profile.native_network() && settings.javascript
            );
        }
    }

    #[test]
    fn default_favicon_is_only_enabled_on_native_transports() {
        for profile in [
            SecurityProfile::Standard,
            SecurityProfile::BalancedInteractive,
            SecurityProfile::Strict,
            SecurityProfile::Balanced,
            SecurityProfile::LockedDown,
        ] {
            let mut preferences = Preferences::default();
            let settings = SecuritySettings::for_profile(profile);
            ServoActor::configure_preferences(&mut preferences, &settings);
            assert_eq!(
                preferences.dom_default_favicon_enabled,
                profile.native_network()
            );
        }
    }

    #[test]
    fn profile_identity_configures_native_getters_and_http_from_one_snapshot() {
        let mut settings = SecuritySettings::default();
        settings.identity.languages = vec!["fr-FR".into(), "en-US".into()];
        settings.identity.platform = "Linux x86_64".into();
        settings.identity.hardware_concurrency = Some(4);
        settings.send_dnt = true;
        settings.send_gpc = true;
        assert!(settings.validate().is_ok());
        let mut preferences = Preferences::default();
        ServoActor::configure_preferences(&mut preferences, &settings);
        assert_eq!(preferences.user_agent, settings.user_agent);
        assert_eq!(preferences.genez_identity_languages, "fr-FR,en-US");
        assert_eq!(
            preferences.genez_identity_accept_language,
            "fr-FR,en-US;q=0.9"
        );
        assert_eq!(preferences.intl_locale_override, "fr-FR");
        assert_eq!(preferences.genez_identity_platform, "Linux x86_64");
        assert_eq!(preferences.genez_identity_hardware_concurrency, 4);
        assert!(preferences.genez_send_dnt);
        assert!(preferences.genez_send_gpc);
        let defaults = SecuritySettings::default();
        ServoActor::configure_preferences(&mut preferences, &defaults);
        assert_eq!(preferences.genez_identity_hardware_concurrency, 0);
        assert!(!preferences.genez_send_dnt);
        assert!(!preferences.genez_send_gpc);
    }

    #[test]
    fn an_unpainted_frame_produces_one_invalidation_until_capture_consumes_it() {
        let dirty = FrameInvalidation::default();
        assert!(dirty.invalidate());
        for _ in 0..10_000 {
            assert!(!dirty.invalidate());
        }
        dirty.painted();
        assert!(dirty.invalidate());
        assert!(!dirty.invalidate());
    }

    #[test]
    fn stable_png_exports_enable_painting_only_until_all_callbacks_complete() {
        let dirty = FrameInvalidation::default();
        assert!(!dirty.needs_export_paint());
        dirty.begin_export().unwrap();
        dirty.begin_export().unwrap();
        assert!(dirty.needs_export_paint());
        dirty.finish_export();
        assert!(dirty.needs_export_paint());
        dirty.finish_export();
        assert!(!dirty.needs_export_paint());
        assert!(dirty.invalidate());
        assert!(
            !dirty.needs_export_paint(),
            "A hidden dirty tab must not repaint"
        );
    }

    #[test]
    fn native_diagnostic_pressure_preserves_the_outstanding_redraw_obligation() {
        let events = Rc::new(RefCell::new(VecDeque::new()));
        emit(&events, Event::Frame { tab: 1 });
        for _ in 0..MAX_EVENTS * 2 {
            emit(
                &events,
                Event::Console {
                    tab: None,
                    level: "info".into(),
                    message: "diagnostic".into(),
                },
            );
        }
        emit(&events, Event::Accepted { id: 9, tab: 1 });
        let queue = events.borrow();
        assert_eq!(queue.len(), MAX_EVENTS);
        assert!(
            queue
                .iter()
                .any(|event| matches!(event, Event::Frame { tab: 1 }))
        );
        assert!(matches!(queue.back(), Some(Event::Accepted { id: 9, .. })));
    }

    #[test]
    fn reports_software_from_the_actual_gl_renderer_name() {
        assert!(renderer_is_software("llvmpipe (LLVM 21.1, 256 bits)"));
        assert!(renderer_is_software("Google SwiftShader"));
        assert!(renderer_is_software("softpipe"));
        assert!(!renderer_is_software("AMD Radeon RX 6800 (radeonsi)"));
        assert!(!renderer_is_software("Mesa Intel(R) UHD Graphics 620"));
    }

    #[test]
    fn server_csp_is_preserved_and_intersected_with_sandbox() {
        let headers = response_headers(
            &[
                ("Content-Security-Policy".into(), "script-src 'none'".into()),
                (
                    "Content-Security-Policy".into(),
                    "img-src https://only.test".into(),
                ),
                ("Content-Type".into(), "application/xhtml+xml".into()),
            ],
            Some("text/html"),
            true,
            true,
            JavascriptNetworkPolicy::DenyAll,
        )
        .unwrap();
        let policies: Vec<_> = headers
            .get_all("content-security-policy")
            .iter()
            .map(|v| v.to_str().unwrap())
            .collect();
        assert_eq!(policies.len(), 3);
        assert_eq!(policies[0], "script-src 'none'");
        assert_eq!(policies[1], "img-src https://only.test");
        assert!(policies[2].contains("sandbox allow-same-origin allow-forms allow-scripts"));
        assert!(policies[2].contains("connect-src 'none'"));
        assert!(policies[2].contains("form-action https: http:"));
        assert_eq!(headers["content-type"], "application/xhtml+xml");
    }

    #[test]
    fn cookies_and_decoding_headers_are_removed_but_server_cors_is_preserved() {
        let headers = response_headers(
            &[
                ("Set-Cookie".into(), "private=value".into()),
                ("Content-Encoding".into(), "gzip".into()),
                ("Content-Length".into(), "999".into()),
                ("Connection".into(), "keep-alive".into()),
                ("Access-Control-Allow-Credentials".into(), "true".into()),
                (
                    "Access-Control-Allow-Origin".into(),
                    "https://only.test".into(),
                ),
                ("X-Content-Type-Options".into(), "invalid".into()),
            ],
            Some("image/png"),
            true,
            false,
            JavascriptNetworkPolicy::DenyAll,
        )
        .unwrap();
        for name in [
            "set-cookie",
            "content-encoding",
            "content-length",
            "connection",
        ] {
            assert!(!headers.contains_key(name));
        }
        assert_eq!(headers["x-content-type-options"], "nosniff");
        assert_eq!(headers["access-control-allow-origin"], "https://only.test");
        assert_eq!(headers["access-control-allow-credentials"], "true");
        assert_eq!(headers["content-type"], "image/png");
        assert!(
            !response_headers(&[], None, true, false, JavascriptNetworkPolicy::DenyAll)
                .unwrap()
                .contains_key("access-control-allow-origin")
        );
    }

    #[test]
    fn header_injection_and_budgets_are_rejected() {
        assert!(
            response_headers(
                &[(
                    "Content-Type".into(),
                    "text/html\r\nSet-Cookie: leak=1".into()
                )],
                None,
                true,
                true,
                JavascriptNetworkPolicy::DenyAll
            )
            .is_err()
        );
        assert!(
            response_headers(
                &vec![("X-Limit".into(), "x".into()); 129],
                None,
                true,
                true,
                JavascriptNetworkPolicy::DenyAll
            )
            .is_err()
        );
        assert!(
            response_headers(
                &[("X-Limit".into(), "x".repeat(16 * 1024 + 1))],
                None,
                true,
                true,
                JavascriptNetworkPolicy::DenyAll
            )
            .is_err()
        );
    }

    #[test]
    fn native_privacy_and_connect_policies_are_independent() {
        let mut settings = SecuritySettings::for_profile(SecurityProfile::Strict);
        let mut preferences = Preferences::default();
        ServoActor::configure_preferences(&mut preferences, &settings);
        assert!(!preferences.dom_document_cookies_enabled);
        assert!(!preferences.dom_webstorage_enabled);
        assert!(!preferences.dom_indexeddb_enabled);
        assert!(!preferences.dom_storage_manager_api_enabled);
        settings.storage = StoragePolicy::PageMemory;
        ServoActor::configure_preferences(&mut preferences, &settings);
        assert!(preferences.dom_webstorage_enabled);
        settings.profile = SecurityProfile::LockedDown;
        ServoActor::configure_preferences(&mut preferences, &settings);
        assert!(!preferences.dom_webstorage_enabled);
        for (policy, connect) in [
            (
                JavascriptNetworkPolicy::SameOriginRead,
                "connect-src 'self'",
            ),
            (
                JavascriptNetworkPolicy::CorsRead,
                "connect-src https: http:",
            ),
        ] {
            let headers = response_headers(&[], Some("text/html"), true, true, policy).unwrap();
            assert!(
                headers["content-security-policy"]
                    .to_str()
                    .unwrap()
                    .contains(connect)
            );
        }
    }
}
