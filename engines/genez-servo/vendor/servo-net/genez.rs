/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Installed once before the browser creates a WebView. Standalone Servo keeps
//! the upstream store. A failed operation never falls back to another store.
use cookie::Cookie;
use net_traits::CookieSource;
use servo_url::ServoUrl;
use std::io;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::Semaphore;

// The guard moves into the task before scheduling. Cancellation, errors and
// streamed responses therefore share the same end-of-work signal.
static FETCHES: AtomicUsize = AtomicUsize::new(0);

pub(crate) struct FetchGuard;

impl FetchGuard {
    pub(crate) fn begin() -> Self {
        FETCHES.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for FetchGuard {
    fn drop(&mut self) {
        FETCHES.fetch_sub(1, Ordering::Relaxed);
    }
}

pub fn network_busy() -> bool {
    FETCHES.load(Ordering::Relaxed) != 0 || crate::websocket_loader::has_connections()
}

pub trait SiteService: Send + Sync {
    fn routed(&self) -> bool;
    fn connect(&self, host: &str, port: u16) -> io::Result<std::net::TcpStream>;
    fn commit(&self, url: &str);
    fn header(&self, url: &str, http: bool, navigation: bool, safe: bool) -> Option<String>;
    fn store(&self, url: &str, http: bool, navigation: bool, raw: &str) -> bool;
    fn list(&self, url: &str) -> Vec<String>;
}
static SERVICE: OnceLock<Box<dyn SiteService>> = OnceLock::new();
pub fn install(service: Box<dyn SiteService>) -> bool {
    SERVICE.set(service).is_ok()
}
pub fn service() -> Option<&'static dyn SiteService> {
    SERVICE.get().map(Box::as_ref)
}
pub fn routed() -> bool {
    service().is_some_and(SiteService::routed)
}

// Bound both the waiting futures and blocking tasks before entering the private
// site channel. Leave slots for cookie and navigation operations. Hyper may
// cancel a pending connect as soon as it can reuse an existing HTTP/2 session.
static CONNECT_REQUESTS: Semaphore = Semaphore::const_new(256);
static CONNECTING: Semaphore = Semaphore::const_new(12);

pub async fn connect(host: String, port: u16) -> io::Result<tokio::net::TcpStream> {
    let service = service().ok_or_else(|| io::Error::other("No route"))?;
    let _admission = CONNECT_REQUESTS
        .try_acquire()
        .map_err(|_| io::Error::other("Connection queue full"))?;
    let permit = tokio::time::timeout(Duration::from_secs(3), CONNECTING.acquire())
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
        .map_err(io::Error::other)?;
    let stream = tokio::task::spawn_blocking(move || {
        // The channel operation can outlive a cancelled async request.
        let _permit = permit;
        service.connect(&host, port)
    })
    .await
    .map_err(io::Error::other)??;
    stream.set_nonblocking(true)?;
    tokio::net::TcpStream::from_std(stream)
}
pub fn dom_list(url: &ServoUrl, name: Option<&str>) -> Option<Vec<Cookie<'static>>> {
    Some(
        service()?
            .list(url.as_str())
            .into_iter()
            .filter_map(|s| Cookie::parse(s).ok())
            .filter(|c| name.is_none_or(|n| c.name() == n) && c.http_only() != Some(true))
            .collect(),
    )
}
pub fn store(url: &ServoUrl, source: CookieSource, cookie: &Cookie<'_>) -> Option<bool> {
    Some(service()?.store(
        url.as_str(),
        source == CookieSource::HTTP,
        false,
        &cookie.to_string(),
    ))
}
