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
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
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

impl SiteService {
    pub fn start(
        socket: Channel,
        open: &PageOpen,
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
        let open_host = open.url.host_str().unwrap_or_default().to_owned();
        let channel = Arc::new(socket.try_clone()?);
        let count = Arc::new(AtomicUsize::new(0));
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
                        let route = state.settings.route.clone();
                        let allowed_local = crate::routes::explicit_local(&open_host)
                            && state
                                .top
                                .host_str()
                                .is_some_and(crate::routes::explicit_local);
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
                        if count.load(Ordering::Acquire) < 24 {
                            let channel = channel.clone();
                            let count = count.clone();
                            let cancelled = state.cancelled.clone();
                            let stop = state.stopped.clone();
                            count.fetch_add(1, Ordering::AcqRel);
                            if std::thread::Builder::new()
                                .name("genez-connect".into())
                                .spawn(move || {
                                    let stream = if !allowed_local
                                        && crate::routes::explicit_local(&host)
                                    {
                                        Err(io::Error::other("Destination locale bloquée."))
                                    } else {
                                        match route {
                                            Some(route) => {
                                                crate::routes::connect(&route, &host, port)
                                            }
                                            None => {
                                                crate::routes::direct(&host, port, allowed_local)
                                            }
                                        }
                                    };
                                    count.fetch_sub(1, Ordering::AcqRel);
                                    if crate::worker_launcher::require_navigation().is_err()
                                        || cancelled.load(Ordering::Acquire)
                                        || stop.load(Ordering::Acquire)
                                    {
                                        return;
                                    }
                                    if let Ok(stream) = stream {
                                        let _ = channel.send_parts(
                                            &json!({"id":id,"ok":true}),
                                            &[],
                                            &[stream.as_fd()],
                                        );
                                    } else {
                                        let _ = channel.send_parts(
                                            &json!({"id":id,"ok":false}),
                                            &[],
                                            &[],
                                        );
                                    }
                                })
                                .is_err()
                            {
                                break;
                            }
                            continue;
                        }
                    }
                    let result = state.request(&packet);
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
                let _ = channel.shutdown();
            })?;
        Ok(Self(socket))
    }
}
