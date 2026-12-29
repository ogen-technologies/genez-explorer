//! Only this parent-side adapter sees the proxy secrets. TLS for the destination
//! still terminates in the original HTTP/WS stack, with the original hostname.
use base64::{engine::general_purpose::STANDARD, Engine};
use genez_domain::network::{Route, RouteKind};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use socket2::{Domain, Protocol, Socket, Type};
use std::{
    io::{self, Read, Write},
    net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs},
    sync::Arc,
    time::Duration,
};
use zeroize::Zeroizing;
const TIMEOUT: Duration = Duration::from_secs(5);
fn unavailable() -> io::Error {
    io::Error::other("Route ou DNS indisponible")
}

pub(crate) fn interface_index(route: &Route) -> io::Result<i32> {
    if route.kind != RouteKind::Vpn {
        return Ok(0);
    }
    route.validate().map_err(|_| unavailable())?;
    let dir = std::path::Path::new("/sys/class/net").join(&route.host);
    let flags = std::fs::read_to_string(dir.join("flags"))?;
    let flags = u32::from_str_radix(flags.trim().trim_start_matches("0x"), 16)
        .map_err(|_| unavailable())?;
    // Only up, point-to-point or tun/tap devices, never an ordinary LAN.
    if flags & 1 == 0 || (flags & 0x10 == 0 && !dir.join("tun_flags").is_file()) {
        return Err(unavailable());
    }
    std::fs::read_to_string(dir.join("ifindex"))?
        .trim()
        .parse::<i32>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(unavailable)
}
/// Filter the actual addresses returned to the direct client. No second DNS
/// lookup occurs between the check and the connection. Literal IPs bypass
/// reqwest DNS and are checked at the request boundary.
pub(crate) struct PublicDns;
impl Resolve for PublicDns {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let allow_loopback = name
                .as_str()
                .trim_end_matches('.')
                .eq_ignore_ascii_case("localhost");
            let addresses: Vec<_> = tokio::net::lookup_host((name.as_str(), 0))
                .await?
                .filter(|address| {
                    if allow_loopback {
                        address.ip().to_canonical().is_loopback()
                    } else {
                        !local(address.ip())
                    }
                })
                .take(16)
                .collect();
            if addresses.is_empty() {
                return Err(unavailable().into());
            }
            Ok(Box::new(addresses.into_iter()) as Addrs)
        })
    }
}
struct TunnelDns(i32);
async fn resolve_tunnel(index: i32, host: &str) -> io::Result<Vec<SocketAddr>> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, 0)]);
    }
    let bus = zbus::Connection::system()
        .await
        .map_err(|_| unavailable())?;
    // ResolveHostname(ifindex, name, AF_UNSPEC, SD_RESOLVED_DNS).
    // No libc fallback or discovery protocols on any other interface.
    let response = bus
        .call_method(
            Some("org.freedesktop.resolve1"),
            "/org/freedesktop/resolve1",
            Some("org.freedesktop.resolve1.Manager"),
            "ResolveHostname",
            &(index, host, 0i32, 1u64),
        )
        .await
        .map_err(|_| unavailable())?;
    type Records = (Vec<(i32, i32, Vec<u8>)>, String, u64);
    let (addresses, _, _): Records = response.body().deserialize().map_err(|_| unavailable())?;
    let mut result = Vec::new();
    for (device, _, ip) in addresses {
        if device != index {
            continue;
        }
        let addr = match ip.len() {
            4 => IpAddr::from(<[u8; 4]>::try_from(ip).map_err(|_| unavailable())?),
            16 => IpAddr::from(<[u8; 16]>::try_from(ip).map_err(|_| unavailable())?),
            _ => continue,
        };
        result.push(SocketAddr::new(addr, 0));
    }
    if result.is_empty() {
        return Err(unavailable());
    }
    Ok(result)
}
impl Resolve for TunnelDns {
    fn resolve(&self, name: Name) -> Resolving {
        let index = self.0;
        Box::pin(async move {
            Ok(Box::new(
                resolve_tunnel(index, name.as_str())
                    .await?
                    .into_iter()
                    .filter(|a| !local(a.ip())),
            ) as Addrs)
        })
    }
}
pub(crate) fn apply(
    builder: reqwest::blocking::ClientBuilder,
    route: &Route,
    index: i32,
) -> Result<reqwest::blocking::ClientBuilder, String> {
    route.validate()?;
    if route.kind == RouteKind::Vpn {
        if index <= 0 {
            return Err("VPN indisponible.".into());
        }
        return Ok(builder
            .interface(&route.host)
            .dns_resolver(Arc::new(TunnelDns(index))));
    }
    let scheme = if route.kind == RouteKind::HttpConnect {
        "http"
    } else {
        "socks5h"
    };
    let mut url = url::Url::parse(&format!("{scheme}://{}:{}", route.host, route.port))
        .map_err(|_| "Adresse de proxy invalide.")?;
    if !route.user.0.is_empty() {
        url.set_username(&route.user.0)
            .map_err(|_| "Identifiant invalide.")?;
        url.set_password(Some(&route.password.0))
            .map_err(|_| "Mot de passe invalide.")?;
    }
    let proxy = reqwest::Proxy::all(url).map_err(|_| "Proxy invalide.")?;
    Ok(builder.proxy(proxy))
}

fn normalized(host: &str, port: u16) -> io::Result<String> {
    if port == 0
        || host.len() > 253
        || host.is_empty()
        || host
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(unavailable());
    }
    let ip = host.trim_matches(['[', ']']).parse::<IpAddr>().ok();
    let host = match ip {
        Some(ip) => ip.to_string(),
        None => match url::Host::parse(host).map_err(|_| unavailable())? {
            url::Host::Domain(d)
                if d.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b)) =>
            {
                d
            }
            _ => return Err(unavailable()),
        },
    };
    Ok(host)
}
pub(crate) use genez_domain::network::explicit_local;
use genez_domain::network::local;
pub(crate) fn direct(host: &str, port: u16, local_page: bool) -> io::Result<TcpStream> {
    crate::worker_launcher::require_navigation().map_err(io::Error::other)?;
    let host = normalized(host, port)?;
    let allow = local_page && explicit_local(&host);
    // Resolve once and connect to the checked address, including on retries.
    let stream = (host.as_str(), port)
        .to_socket_addrs()?
        .filter(|addr| allow || !local(addr.ip()))
        .take(6)
        .find_map(|addr| TcpStream::connect_timeout(&addr, TIMEOUT).ok())
        .ok_or_else(unavailable)?;
    stream.set_nodelay(true)?;
    Ok(stream)
}
pub(crate) fn connect(route: &Route, host: &str, port: u16) -> io::Result<TcpStream> {
    crate::worker_launcher::require_navigation().map_err(io::Error::other)?;
    route.validate().map_err(|_| unavailable())?;
    let host = normalized(host, port)?;
    let stream = if route.kind == RouteKind::Vpn {
        let index = interface_index(route)?;
        let addrs = futures_lite::future::block_on(resolve_tunnel(index, &host))?;
        let mut connected = None;
        for mut addr in addrs
            .into_iter()
            .filter(|addr| explicit_local(&host) || !local(addr.ip()))
            .take(6)
        {
            addr.set_port(port);
            let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
            socket.bind_device(Some(route.host.as_bytes()))?;
            if interface_index(route)? != index {
                return Err(unavailable());
            }
            if socket.connect_timeout(&addr.into(), TIMEOUT).is_ok() {
                connected = Some(TcpStream::from(socket));
                break;
            }
        }
        connected.ok_or_else(unavailable)?
    } else {
        let proxy = route.host.trim_matches(['[', ']']);
        let mut stream = (proxy, route.port)
            .to_socket_addrs()?
            .take(4)
            .find_map(|addr| TcpStream::connect_timeout(&addr, TIMEOUT).ok())
            .ok_or_else(unavailable)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        match route.kind {
            RouteKind::HttpConnect => http_tunnel(&mut stream, route, &host, port)?,
            RouteKind::Socks5 => socks_tunnel(&mut stream, route, &host, port)?,
            RouteKind::Vpn => unreachable!(),
        }
        stream.set_read_timeout(None)?;
        stream.set_write_timeout(None)?;
        stream
    };
    stream.set_nodelay(true)?;
    Ok(stream)
}
fn http_tunnel(s: &mut TcpStream, route: &Route, host: &str, port: u16) -> io::Result<()> {
    let authority = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let mut request = Zeroizing::new(format!(
        "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n"
    ));
    if !route.user.0.is_empty() {
        let plain = Zeroizing::new(format!("{}:{}", route.user.0, route.password.0));
        request.push_str("Proxy-Authorization: Basic ");
        STANDARD.encode_string(plain.as_bytes(), &mut request);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    s.write_all(request.as_bytes())?;
    let mut header = Vec::with_capacity(256);
    // Don't read past the CONNECT response into the tunneled protocol.
    while header.len() < 16384 {
        let mut byte = [0];
        s.read_exact(&mut byte)?;
        header.push(byte[0]);
        if header.ends_with(b"\r\n\r\n") {
            if header.starts_with(b"HTTP/1.1 200 ") || header.starts_with(b"HTTP/1.0 200 ") {
                return Ok(());
            }
            break;
        }
    }
    Err(unavailable())
}
fn socks_tunnel(s: &mut TcpStream, route: &Route, host: &str, port: u16) -> io::Result<()> {
    let method = if route.user.0.is_empty() { 0 } else { 2 };
    s.write_all(&[5, 1, method])?;
    let mut reply = [0; 2];
    s.read_exact(&mut reply)?;
    if reply != [5, method] {
        return Err(unavailable());
    }
    if method == 2 {
        let mut auth = Zeroizing::new(vec![1, route.user.0.len() as u8]);
        auth.extend_from_slice(route.user.0.as_bytes());
        auth.push(route.password.0.len() as u8);
        auth.extend_from_slice(route.password.0.as_bytes());
        s.write_all(&auth)?;
        s.read_exact(&mut reply)?;
        if reply != [1, 0] {
            return Err(unavailable());
        }
    }
    let mut target = vec![5, 1, 0];
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            target.push(1);
            target.extend(ip.octets());
        }
        Ok(IpAddr::V6(ip)) => {
            target.push(4);
            target.extend(ip.octets());
        }
        Err(_) => {
            target.extend([3, u8::try_from(host.len()).map_err(|_| unavailable())?]);
            target.extend(host.as_bytes());
        }
    }
    target.extend(port.to_be_bytes());
    s.write_all(&target)?;
    let mut status = [0; 4];
    s.read_exact(&mut status)?;
    if status[..3] != [5, 0, 0] {
        return Err(unavailable());
    }
    let len = match status[3] {
        1 => 4,
        4 => 16,
        3 => {
            s.read_exact(&mut reply[..1])?;
            usize::from(reply[0])
        }
        _ => return Err(unavailable()),
    };
    s.read_exact(&mut [0; 257][..len + 2])
}

#[cfg(test)]
mod tests {
    use super::*;
    use genez_application::{FetchRequest, NetworkPort};
    use genez_domain::{network::Secret, security::SecuritySettings};
    use std::{net::TcpListener, sync::atomic::AtomicBool};
    fn route(port: u16) -> Route {
        Route {
            id: "a".repeat(32),
            name: "Test".into(),
            kind: RouteKind::Socks5,
            host: "127.0.0.1".into(),
            port,
            user: Secret("alice".into()),
            password: Secret("test-only".into()),
        }
    }
    fn request(route: Route) -> FetchRequest {
        FetchRequest {
            url: url::Url::parse("http://origin.invalid/resource").unwrap(),
            settings: SecuritySettings {
                route: Some(Arc::new(route)),
                ..Default::default()
            },
            cookie_header: None,
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }
    #[test]
    fn unavailable_vpn_fails_before_dns_and_credentials_never_enter_worker_settings() {
        let mut r = route(9050);
        let settings = request(r.clone()).settings;
        assert!(!format!("{settings:?}").contains("test-only"));
        let serialized = serde_json::to_string(&settings).unwrap();
        assert!(!serialized.contains("test-only") && !serialized.contains("alice"));
        r.kind = RouteKind::Vpn;
        assert!(r.validate().is_err());
        r.user = Secret::default();
        r.password = Secret::default();
        r.port = 0;
        r.host = "gz-missing-vpn".into();
        assert!(r.validate().is_ok());
        assert!(connect(&r, "origin.invalid", 443).is_err());
        assert!(crate::HttpTransport::new()
            .unwrap()
            .fetch_bytes(&request(r))
            .is_err());
    }
    fn read_block(s: &mut TcpStream, len: usize) -> Vec<u8> {
        let mut bytes = vec![0; len];
        s.read_exact(&mut bytes).unwrap();
        bytes
    }
    fn server(listener: TcpListener, fetch: bool) {
        let (mut s, _) = listener.accept().unwrap();
        s.set_read_timeout(Some(TIMEOUT)).unwrap();
        let greeting = read_block(&mut s, 2);
        assert_eq!(greeting[0], 5);
        assert!(read_block(&mut s, greeting[1] as usize).contains(&2));
        s.write_all(&[5, 2]).unwrap();
        let auth = read_block(&mut s, 2);
        assert_eq!(auth, [1, 5]);
        assert_eq!(read_block(&mut s, 5), b"alice");
        let length = read_block(&mut s, 1)[0] as usize;
        assert_eq!(read_block(&mut s, length), b"test-only");
        s.write_all(&[1, 0]).unwrap();
        assert_eq!(read_block(&mut s, 4), [5, 1, 0, 3]);
        let length = read_block(&mut s, 1)[0] as usize;
        assert_eq!(read_block(&mut s, length), b"origin.invalid");
        assert_eq!(read_block(&mut s, 2), [0, 80]);
        s.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 80]).unwrap();
        if fetch {
            let mut req = vec![];
            while !req.ends_with(b"\r\n\r\n") && req.len() < 8192 {
                req.extend(read_block(&mut s, 1));
            }
            let text = String::from_utf8(req).unwrap().to_ascii_lowercase();
            assert!(text.starts_with("get /resource "));
            assert!(!text.contains("proxy-authorization"));
            s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 2\r\n\r\nok")
                .unwrap();
        }
    }
    #[test]
    #[ignore = "requires local TCP sockets"]
    fn socks_proxy_remote_dns_authentication_and_origin_headers() {
        for fetch in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let proxy = route(listener.local_addr().unwrap().port());
            let worker = std::thread::spawn(move || server(listener, fetch));
            if fetch {
                let response = crate::HttpTransport::new()
                    .unwrap()
                    .fetch_bytes(&request(proxy))
                    .unwrap();
                assert_eq!(response.body, b"ok");
            } else {
                connect(&proxy, "origin.invalid", 80).unwrap();
            }
            worker.join().unwrap();
        }
    }
}
