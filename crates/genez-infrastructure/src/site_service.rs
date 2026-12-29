//! Per-worker private channel. Worker identities, cookie policy and network
//! routes are fixed by the parent. There is no TCP listener on localhost.
use genez_application::{
    site_cookies::{Access, CookieStore},
    PageOpen,
};
use genez_domain::security::SecuritySettings;
use genez_gpu::channel::{Channel, Packet};
use serde_json::json;
use std::{
    io,
    os::fd::AsFd,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use url::Url;

pub(crate) struct SiteService(Channel);
impl Drop for SiteService {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

struct Context {
    top: Url,
    settings: SecuritySettings,
    store: Arc<Mutex<CookieStore>>,
    cancelled: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
}
impl Context {
    fn request(&mut self, packet: &Packet) -> Option<Vec<u8>> {
        let header = &packet.header;
        let op = header["op"].as_str()?;
        let raw = header["url"].as_str()?;
        if raw.len() > 16384 || packet.payload.len() > 4096 {
            return None;
        }
        let url = Url::parse(raw).ok()?;
        if !matches!(url.scheme(), "http" | "https" | "ws" | "wss") || !url.has_host() {
            return None;
        }
        if op == "commit" && matches!(url.scheme(), "http" | "https") {
            self.top = url;
            return Some(vec![]);
        }
        let mut access = Access::resource(
            &self.settings,
            &url,
            &self.top,
            header["navigation"].as_bool().unwrap_or(false),
        );
        access.safe = header["safe"].as_bool().unwrap_or(false);
        access.http = header["http"].as_bool().unwrap_or(false);
        let mut store = self.store.lock().ok()?;
        if self.cancelled.load(Ordering::Acquire) || self.stopped.load(Ordering::Acquire) {
            return None;
        }
        match op {
            "header" => Some(store.header(&access).unwrap_or_default().into_bytes()),
            "list" => serde_json::to_vec(&store.dom_list(&access)).ok(),
            "set" => Some(vec![u8::from(
                store.set(&access, std::str::from_utf8(&packet.payload).ok()?),
            )]),
            _ => None,
        }
    }
}

// A queued connect must leave time for DNS and the TCP handshake within the
// worker's 12 s RPC budget. An expired request never opens a new socket.
const MAX_QUEUE_WAIT: Duration = Duration::from_secs(5);

struct Connector {
    channel: Arc<Channel>,
    cancelled: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
    route: Option<Arc<genez_domain::network::Route>>,
    local_page: AtomicBool,
    closed: AtomicBool,
}

impl Connector {
    fn active(&self) -> bool {
        !self.closed.load(Ordering::Acquire)
            && !self.cancelled.load(Ordering::Acquire)
            && !self.stopped.load(Ordering::Acquire)
            && crate::worker_launcher::require_navigation().is_ok()
    }

    fn connect(&self, id: u64, host: &str, port: u16, local: bool, queued: Instant) {
        if !self.active() {
            return;
        }
        // A later top-level commit can revoke local access, never grant it
        // retroactively to a request from a public document.
        let local = local && self.local_page.load(Ordering::Acquire);
        let stream = if queued.elapsed() > MAX_QUEUE_WAIT
            || (!local && crate::routes::explicit_local(host))
        {
            None
        } else {
            match &self.route {
                Some(route) => crate::routes::connect(route, host, port),
                None => crate::routes::direct(host, port, local),
            }
            .ok()
        };
        if !self.active() {
            return;
        }
        if let Some(stream) = stream.filter(|_| !local || self.local_page.load(Ordering::Acquire)) {
            let _ = self
                .channel
                .send_parts(&json!({"id":id,"ok":true}), &[], &[stream.as_fd()]);
        } else {
            let _ = self
                .channel
                .send_parts(&json!({"id":id,"ok":false}), &[], &[]);
        }
    }
}

impl SiteService {
    pub fn start(
        socket: Channel,
        open: &PageOpen,
        connections: crate::broker_pool::Registration,
        store: Arc<Mutex<CookieStore>>,
        stopped: Arc<AtomicBool>,
    ) -> io::Result<Self> {
        socket.set_write_timeout(Some(Duration::from_secs(3)))?;
        let mut state = Context {
            top: open.url.clone(),
            settings: open.settings.clone(),
            store,
            cancelled: open.cancelled.clone(),
            stopped,
        };
        let policy = open.settings.compile().map_err(io::Error::other)?;
        let opened_locally = open
            .url
            .host_str()
            .is_some_and(crate::routes::explicit_local);
        let channel = Arc::new(socket.try_clone()?);
        let connector = Arc::new(Connector {
            channel: channel.clone(),
            cancelled: state.cancelled.clone(),
            stopped: state.stopped.clone(),
            route: state.settings.route.clone(),
            local_page: AtomicBool::new(opened_locally),
            closed: AtomicBool::new(false),
        });
        std::thread::Builder::new()
            .name("genez-site".into())
            .spawn(move || {
                while let Ok(packet) = channel.recv_bounded(64 * 1024, 4096, 0) {
                    if crate::worker_launcher::require_navigation().is_err()
                        || state.cancelled.load(Ordering::Acquire)
                        || state.stopped.load(Ordering::Acquire)
                        || !packet.fds.is_empty()
                    {
                        break;
                    }
                    let Some(id) = packet.header["id"].as_u64() else {
                        break;
                    };
                    if packet.header["op"] == "connect" {
                        let Some(host) = packet.header["host"]
                            .as_str()
                            .filter(|s| s.len() <= 253)
                            .map(str::to_owned)
                        else {
                            break;
                        };
                        let Some(port) = packet.header["port"]
                            .as_u64()
                            .and_then(|n| u16::try_from(n).ok())
                        else {
                            break;
                        };
                        if policy.permits_host(&host) {
                            let connector = connector.clone();
                            let local = connector.local_page.load(Ordering::Acquire);
                            let queued = Instant::now();
                            if connections
                                .submit(move || connector.connect(id, &host, port, local, queued))
                            {
                                continue;
                            }
                        }
                        if channel
                            .send_parts(&json!({"id":id,"ok":false}), &[], &[])
                            .is_err()
                        {
                            break;
                        }
                        continue;
                    }
                    let result = state.request(&packet);
                    if packet.header["op"] == "commit" && result.is_some() {
                        connector.local_page.store(
                            opened_locally
                                && state
                                    .top
                                    .host_str()
                                    .is_some_and(crate::routes::explicit_local),
                            Ordering::Release,
                        );
                    }
                    if channel
                        .send_parts(
                            &json!({"id":id,"ok":result.is_some()}),
                            result.as_deref().unwrap_or_default(),
                            &[],
                        )
                        .is_err()
                    {
                        break;
                    }
                }
                connector.closed.store(true, Ordering::Release);
                drop(connections);
                let _ = channel.shutdown();
            })?;
        Ok(Self(socket))
    }
}
