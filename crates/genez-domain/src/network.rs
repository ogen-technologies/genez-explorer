//! Only the parent owns credentials. A session stores opaque route IDs.
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(pub String);
impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}
impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum RouteKind {
    HttpConnect,
    Socks5,
    Vpn,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub id: String,
    pub name: String,
    pub kind: RouteKind,
    pub host: String,
    pub port: u16,
    pub user: Secret,
    pub password: Secret,
}
impl Route {
    pub fn validate(&self) -> Result<(), String> {
        if !valid_id(&self.id)
            || self.name.trim().is_empty()
            || self.name.len() > 80
            || self.name.chars().any(char::is_control)
            || self.host.is_empty()
            || self.host.len() > 253
        {
            return Err("Nom ou adresse de route invalide.".into());
        }
        if self.kind == RouteKind::Vpn {
            if self.host.len() > 15
                || self.host == "lo"
                || self.host == "."
                || self.host == ".."
                || !self
                    .host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                || self.port != 0
                || !self.user.0.is_empty()
                || !self.password.0.is_empty()
            {
                return Err("Indiquez le nom d’une interface VPN Linux.".into());
            }
        } else if self.port == 0
            || url::Host::parse(&self.host).is_err()
            || self.host.contains(['@', '/', '?', '#', '%', '\\'])
            || self.host.chars().any(char::is_whitespace)
            || self.user.0.contains(':')
            || self.user.0.len() > 255
            || self.password.0.len() > 255
            || self.user.0.is_empty() != self.password.0.is_empty()
            || self
                .user
                .0
                .chars()
                .chain(self.password.0.chars())
                .any(char::is_control)
        {
            return Err("Vérifiez l’hôte, le port et les identifiants du proxy.".into());
        }
        Ok(())
    }
}
pub fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
pub const DIRECT: &str = "direct";

#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkConfig {
    pub routes: Vec<Route>,
    /// None means direct, never silently resolve an unknown ID to direct.
    pub default_route: Option<String>,
}
impl NetworkConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.routes.len() > 32 {
            return Err("Maximum de 32 routes par profil.".into());
        }
        for (index, r) in self.routes.iter().enumerate() {
            r.validate()?;
            if self.routes[..index]
                .iter()
                .any(|other| other.id == r.id || other.name == r.name)
            {
                return Err("Cette route existe déjà.".into());
            }
        }
        if self.default_route.as_deref() == Some(DIRECT) {
            return Err("Route par défaut invalide.".into());
        }
        self.resolve(None).map(|_| ())
    }
    pub fn resolve(&self, selected: Option<&str>) -> Result<Option<&Route>, String> {
        match selected.or(self.default_route.as_deref()) {
            Some(DIRECT) | None => Ok(None),
            Some(id) => self
                .routes
                .iter()
                .find(|r| r.id == id)
                .map(Some)
                .ok_or_else(|| {
                    "Route indisponible. Choisissez un accès réseau pour cet onglet.".into()
                }),
        }
    }
}

pub fn local(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip.to_canonical() {
        IpAddr::V4(v) => {
            v.is_loopback()
                || v.is_private()
                || v.is_unspecified()
                || v.is_link_local()
                || v.is_multicast()
                || v.is_broadcast()
                || v.octets()[0] == 0
                || (v.octets()[0] == 100 && (64..=127).contains(&v.octets()[1]))
        }
        IpAddr::V6(v) => {
            v.is_loopback()
                || v.is_unspecified()
                || v.is_multicast()
                || v.is_unique_local()
                || v.is_unicast_link_local()
        }
    }
}
pub fn explicit_local(host: &str) -> bool {
    host.trim_end_matches('.').eq_ignore_ascii_case("localhost")
        || host.trim_matches(['[', ']']).parse().is_ok_and(local)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn proxy() -> Route {
        Route {
            id: "c".repeat(32),
            name: "Bibliothèque".into(),
            kind: RouteKind::Socks5,
            host: "proxy.test".into(),
            port: 1080,
            user: Secret("test-account".into()),
            password: Secret("private-value".into()),
        }
    }

    #[test]
    fn overrides_are_explicit_and_unknown_routes_never_fall_back() {
        let proxy = proxy();
        let mut network = NetworkConfig {
            default_route: Some(proxy.id.clone()),
            routes: vec![proxy.clone()],
        };
        network.validate().unwrap();
        assert_eq!(network.resolve(None).unwrap(), Some(&proxy));
        assert!(network.resolve(Some(DIRECT)).unwrap().is_none());
        assert!(network.resolve(Some(&"f".repeat(32))).is_err());
        assert!(!format!("{network:?}").contains("test-account"));
        assert!(!format!("{network:?}").contains("private-value"));
        network.routes.clear();
        assert!(network.validate().is_err());
        assert!(network.resolve(None).is_err());
    }
    #[test]
    fn rejects_proxy_url_injection_and_invalid_interface_names() {
        let mut route = proxy();
        for host in [
            "user@proxy.test",
            "proxy.test/path",
            "example.test:8080",
            r"127.0.0.1\path",
            "host\r\n",
        ] {
            route.host = host.into();
            assert!(route.validate().is_err());
        }
        route.kind = RouteKind::Vpn;
        route.port = 0;
        route.password = Secret::default();
        route.user = Secret::default();
        for host in ["lo", "../tun0", "wg0:8080", "wg 0"] {
            route.host = host.into();
            assert!(route.validate().is_err());
        }
        route.host = "wg0".into();
        route.validate().unwrap();
    }
}
