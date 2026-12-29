/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Fetch owns policy, Origin, cookies and HSTS. The upgrade uses its final URL
//! and headers. Only a validated connection can be handed to the DOM.

mod transport;

use std::io;
use std::sync::Arc;
use std::time::Duration;

use async_tungstenite::WebSocketStream;
use async_tungstenite::tokio::{ConnectStream, client_async_tls_with_connector_and_config};
use headers::{
    Authorization, Connection, HeaderMapExt, SecWebsocketKey, SecWebsocketVersion, Upgrade,
};
use http::HeaderMap;
use http::header::{self, HeaderValue};
use net_traits::request::{Request, RequestBuilder, RequestMode};
use net_traits::{WebSocketDomAction, WebSocketNetworkEvent};
use profile_traits::generic_callback::GenericCallback as ProfileGenericCallback;
use servo_base::generic_channel::CallbackSetter;
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tungstenite::error::{Error, ProtocolError, UrlError};
use tungstenite::handshake::client::Response;
use tungstenite::protocol::WebSocketConfig;

use crate::async_runtime::spawn_task;
use crate::connector::TlsConfig;
use crate::hosts::replace_host;
use transport::DomChannel;

type Events = ProfileGenericCallback<WebSocketNetworkEvent>;

// One runtime per Genez tab. Hold a slot across TCP, TLS and the open connection.
const MAX_CONNECTIONS: usize = 64;
static CONNECTIONS: Semaphore = Semaphore::const_new(MAX_CONNECTIONS);
pub(crate) fn has_connections() -> bool {
    CONNECTIONS.available_permits() != MAX_CONNECTIONS
}
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);

/// <https://websockets.spec.whatwg.org/#concept-websocket-establish>
pub fn create_handshake_request(request: RequestBuilder) -> Result<Request, Error> {
    let mut headers = HeaderMap::new();
    headers.typed_insert(Upgrade::websocket());
    headers.typed_insert(Connection::upgrade());
    headers.typed_insert(SecWebsocketKey::from(rand::random::<[u8; 16]>()));
    headers.typed_insert(SecWebsocketVersion::V13);

    if let RequestMode::WebSocket { ref protocols, .. } = request.mode
        && !protocols.is_empty()
    {
        headers.insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_str(&protocols.join(", "))?,
        );
    }
    if request.url.password().is_some() || !request.url.username().is_empty() {
        headers.typed_insert(Authorization::basic(
            request.url.username(),
            request.url.password().unwrap_or(""),
        ));
    }
    Ok(request.headers(headers).build())
}

/// Tungstenite checks the selected protocol. Also reject duplicate fields
/// and extensions for which no codec was negotiated.
fn negotiated_protocol(headers: &HeaderMap, offered: &[String]) -> Result<Option<String>, Error> {
    if headers.get_all(header::SEC_WEBSOCKET_ACCEPT).iter().count() != 1 {
        return Err(Error::Protocol(
            ProtocolError::SecWebSocketAcceptKeyMismatch,
        ));
    }
    if headers.contains_key(header::SEC_WEBSOCKET_EXTENSIONS) {
        return Err(Error::Protocol(ProtocolError::InvalidHeader(Box::new(
            header::SEC_WEBSOCKET_EXTENSIONS,
        ))));
    }
    let mut values = headers.get_all(header::SEC_WEBSOCKET_PROTOCOL).iter();
    match (values.next(), values.next()) {
        (None, None) if offered.is_empty() => Ok(None),
        (Some(value), None) if offered.iter().any(|p| p.as_bytes() == value.as_bytes()) => {
            Ok(Some(value.to_str()?.to_owned()))
        }
        _ => Err(Error::Protocol(ProtocolError::InvalidHeader(Box::new(
            header::SEC_WEBSOCKET_PROTOCOL,
        )))),
    }
}

async fn connect(
    client: &Request,
    tls: TlsConfig,
) -> Result<(WebSocketStream<ConnectStream>, Response), Error> {
    let mut url = client.current_url();
    let scheme = match url.scheme() {
        "https" => "wss",
        "http" if client.original_url().scheme() == "ws" => "ws",
        _ => return Err(Error::Url(UrlError::UnsupportedUrlScheme)),
    };
    url.as_mut_url()
        .set_scheme(scheme)
        .map_err(|_| Error::Url(UrlError::UnsupportedUrlScheme))?;
    let host = url.host_str().ok_or(Error::Url(UrlError::NoHostName))?;
    let port = url
        .port_or_known_default()
        .ok_or(Error::Url(UrlError::NoHostName))?;
    let authority = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    // Use the validated HTTP fields directly. Never serialize sensitive values
    // through a string builder or generate a second Sec-WebSocket-Key.
    let mut request = http::Request::get(url.as_str()).body(())?;
    request.headers_mut().clone_from(&client.headers);
    request
        .headers_mut()
        .insert(header::HOST, HeaderValue::from_str(&authority)?);
    let host = replace_host(host.trim_matches(['[', ']']));
    let socket = if crate::genez::routed() {
        crate::genez::connect(host.into_owned(), port).await?
    } else {
        TcpStream::connect((host.as_ref(), port)).await?
    };
    socket.set_nodelay(true)?;
    let config = WebSocketConfig::default()
        .read_buffer_size(16 * 1024)
        .write_buffer_size(32 * 1024)
        .max_write_buffer_size(net_traits::WEBSOCKET_SEND_BYTES + 128 * 1024)
        .max_frame_size(Some(16 * 1024 * 1024))
        .max_message_size(Some(16 * 1024 * 1024));
    let connector = TlsConnector::from(Arc::new(tls));
    client_async_tls_with_connector_and_config(request, socket, Some(connector), Some(config)).await
}

pub(crate) struct UpgradeReady {
    socket: WebSocketStream<ConnectStream>,
    events: Events,
    dom: DomChannel,
    protocol_in_use: Option<String>,
    slot: SemaphorePermit<'static>,
}

impl UpgradeReady {
    /// Called after Fetch has committed the HTTP 101 response exactly once.
    pub(crate) fn start(self) {
        let Self {
            socket,
            events,
            dom,
            protocol_in_use,
            slot,
        } = self;
        if dom.closed()
            || events
                .send(WebSocketNetworkEvent::ConnectionEstablished { protocol_in_use })
                .is_err()
        {
            return;
        }
        spawn_task(async move {
            let _slot = slot;
            transport::run(socket, events, dom).await;
        });
    }
}

pub(crate) async fn start_websocket(
    events: Events,
    protocols: &[String],
    client: &Request,
    tls_config: TlsConfig,
    actions: CallbackSetter<WebSocketDomAction>,
) -> Result<(Response, UpgradeReady), Error> {
    let slot = CONNECTIONS
        .try_acquire()
        .map_err(|_| Error::Io(io::ErrorKind::WouldBlock.into()))?;
    let mut dom = DomChannel::new(actions);
    // Dropping the JS endpoint while CONNECTING cancels DNS/TCP/TLS/HTTP
    // without ever waiting for the lazy callback on the script thread.
    let (socket, response) = tokio::select! {
        biased;
        _ = dom.cancelled() => return Err(Error::ConnectionClosed),
        result = timeout(OPEN_TIMEOUT, connect(client, tls_config)) => {
            result.map_err(|_| Error::Io(io::ErrorKind::TimedOut.into()))??
        },
    };
    let protocol_in_use = negotiated_protocol(response.headers(), protocols)?;
    Ok((
        response,
        UpgradeReady {
            socket,
            events,
            dom,
            protocol_in_use,
            slot,
        },
    ))
}
