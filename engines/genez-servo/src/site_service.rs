//! The page gets an inherited, private socket, never proxy or vault secrets.
use genez_gpu::channel::{Channel, Packet};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io,
    net::TcpStream,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

type Waiting = Arc<Mutex<HashMap<u64, mpsc::SyncSender<Packet>>>>;
struct Client {
    channel: Channel,
    waiting: Waiting,
    next: AtomicU64,
    routed: bool,
}
fn error() -> io::Error {
    io::Error::other("Browser service unavailable")
}
pub fn install() -> io::Result<()> {
    let routed = std::env::var_os("GENEZ_ROUTE_REQUIRED").is_some();
    let Some(channel) = Channel::from_inherited_env("GENEZ_SITE_FD")? else {
        return if routed { Err(error()) } else { Ok(()) };
    };
    channel.set_write_timeout(Some(Duration::from_secs(2)))?;
    let reader = channel.try_clone()?;
    let waiting: Waiting = Default::default();
    let responses = waiting.clone();
    std::thread::Builder::new()
        .name("genez-site".into())
        .spawn(move || {
            while let Ok(packet) = reader.recv_bounded(1024, 256 * 1024, 1) {
                let Some(id) = packet.header["id"].as_u64() else {
                    break;
                };
                let Ok(mut map) = responses.lock() else { break };
                if let Some(tx) = map.remove(&id) {
                    let _ = tx.send(packet);
                }
            }
            let _ = reader.shutdown();
            if let Ok(mut map) = responses.lock() {
                map.clear();
            }
        })?;
    if !servo::genez::install(Box::new(Client {
        channel,
        waiting,
        next: AtomicU64::new(1),
        routed,
    })) {
        return Err(error());
    }
    Ok(())
}
impl Client {
    fn ask(&self, mut header: Value, body: &[u8]) -> io::Result<Packet> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        header["id"] = json!(id);
        let (tx, rx) = mpsc::sync_channel(1);
        {
            let mut map = self.waiting.lock().map_err(|_| error())?;
            if map.len() >= 64 {
                return Err(error());
            }
            map.insert(id, tx);
        }
        let timeout = if header["op"] == "connect" { 12 } else { 2 };
        let result = self.channel.send_parts(&header, body, &[]).and_then(|_| {
            rx.recv_timeout(Duration::from_secs(timeout))
                .map_err(|_| error())
        });
        if result.is_err() {
            self.waiting.lock().map_err(|_| error())?.remove(&id);
        }
        let reply = result?;
        if reply.header["ok"] != true {
            return Err(error());
        }
        Ok(reply)
    }
}
impl servo::genez::SiteService for Client {
    fn routed(&self) -> bool {
        self.routed
    }
    fn connect(&self, host: &str, port: u16) -> io::Result<TcpStream> {
        let mut reply = self.ask(json!({"op":"connect","host":host,"port":port}), &[])?;
        Ok(TcpStream::from(reply.fds.pop().ok_or_else(error)?))
    }
    fn commit(&self, url: &str) {
        let _ = self.ask(json!({"op":"commit","url":url}), &[]);
    }
    fn header(&self, url: &str, http: bool, navigation: bool, safe: bool) -> Option<String> {
        let answer = self
            .ask(
                json!({"op":"header","url":url,"http":http,"navigation":navigation,"safe":safe}),
                &[],
            )
            .ok()?;
        String::from_utf8(answer.payload)
            .ok()
            .filter(|s| !s.is_empty())
    }
    fn store(&self, url: &str, http: bool, navigation: bool, raw: &str) -> bool {
        self.ask(
            json!({"op":"set","url":url,"http":http,"navigation":navigation}),
            raw.as_bytes(),
        )
        .is_ok_and(|r| r.payload == [1])
    }
    fn list(&self, url: &str) -> Vec<String> {
        self.ask(json!({"op":"list","url":url}), &[])
            .ok()
            .and_then(|p| serde_json::from_slice(&p.payload).ok())
            .unwrap_or_default()
    }
}
