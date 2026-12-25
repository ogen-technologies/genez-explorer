use cookie::{time::OffsetDateTime, Cookie, SameSite};
use genez_domain::security::CookiePolicy;
use std::collections::VecDeque;
use url::Url;

const MAX_COOKIES: usize = 256;
const MAX_COOKIE_BYTES: usize = 4096;
const MAX_COOKIE_HEADER: usize = 16 * 1024;

struct SessionCookie {
    tab: u64,
    host: String,
    name: String,
    value: String,
    path: String,
    secure: bool,
    expires: Option<OffsetDateTime>,
}

/// An intentionally conservative, host-only, per-tab session jar.
/// No persistence and no Domain cookies; values never leave the HTTP adapter.
///
/// Only explicit `SameSite=None; Secure` cookies are supported. Strict, Lax,
/// unspecified SameSite (normally Lax), and Partitioned cookies are rejected
/// until navigation carries the initiator and partition context they require.
#[derive(Default)]
pub(crate) struct SessionCookies {
    pub epoch: u64,
    pub sites: std::sync::Arc<std::sync::Mutex<crate::site_cookies::CookieStore>>,
    entries: VecDeque<SessionCookie>,
}

impl SessionCookies {
    pub fn discard_tab_sessions(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.entries.clear();
    }

    pub fn clear(&mut self) {
        self.discard_tab_sessions();
        if let Ok(mut sites) = self.sites.lock() {
            sites.clear();
        }
    }

    pub fn close_tab(&mut self, tab: u64) {
        self.entries.retain(|entry| entry.tab != tab);
    }

    pub fn header(
        &mut self,
        tab: u64,
        epoch: u64,
        url: &Url,
        policy: CookiePolicy,
    ) -> Option<String> {
        if epoch != self.epoch
            || matches!(policy, CookiePolicy::RejectAll)
            || url.scheme() != "https"
        {
            return None;
        }
        let now = OffsetDateTime::now_utc();
        self.entries
            .retain(|entry| entry.expires.is_none_or(|expiry| expiry > now));
        let host = url.host_str()?;
        let path = url.path();
        let mut matching: Vec<_> = self
            .entries
            .iter()
            .filter(|entry| {
                entry.tab == tab
                    && entry.host == host
                    && (!entry.secure || url.scheme() == "https")
                    && path_matches(path, &entry.path)
            })
            .collect();
        matching.sort_by_key(|entry| std::cmp::Reverse(entry.path.len()));
        let mut header = String::new();
        for entry in matching {
            let extra = entry.name.len() + entry.value.len() + 3;
            if header.len() + extra > MAX_COOKIE_HEADER {
                break;
            }
            if !header.is_empty() {
                header.push_str("; ");
            }
            header.push_str(&entry.name);
            header.push('=');
            header.push_str(&entry.value);
        }
        (!header.is_empty()).then_some(header)
    }

    /// Returns only a non-sensitive cookie name and a policy outcome.
    pub fn ingest(
        &mut self,
        tab: u64,
        epoch: u64,
        url: &Url,
        policy: CookiePolicy,
        header: &str,
    ) -> (String, bool) {
        if header.len() > MAX_COOKIE_BYTES {
            return ("cookie surdimensionné".into(), false);
        }
        let Ok(cookie) = Cookie::parse(header) else {
            return ("cookie invalide".into(), false);
        };
        let name = cookie.name();
        let valid_name = !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte));
        let valid_value = cookie.value().bytes().all(
            |byte| matches!(byte, 0x21 | 0x23..=0x2B | 0x2D..=0x3A | 0x3C..=0x5B | 0x5D..=0x7E),
        );
        let label = if valid_name {
            name.to_string()
        } else {
            "cookie invalide".into()
        };
        let secure = cookie.secure().unwrap_or(false);
        let supported_context = cookie.same_site() == Some(SameSite::None)
            && secure
            && cookie.partitioned() != Some(true);
        if epoch != self.epoch
            || matches!(policy, CookiePolicy::RejectAll)
            || !valid_name
            || !valid_value
            || cookie.domain().is_some()
            || !supported_context
            || (secure && url.scheme() != "https")
            || (name.starts_with("__Secure-") && (!secure || url.scheme() != "https"))
            || (name.starts_with("__Host-")
                && (!secure || url.scheme() != "https" || cookie.path() != Some("/")))
        {
            return (label, false);
        }
        let Some(host) = url.host_str() else {
            return (label, false);
        };
        let default_path = url
            .path()
            .rsplit_once('/')
            .map(|(prefix, _)| if prefix.is_empty() { "/" } else { prefix })
            .unwrap_or("/");
        let path = cookie
            .path()
            .filter(|path| path.starts_with('/'))
            .unwrap_or(default_path);
        if path.len() > 1024 {
            return (label, false);
        }
        // An HTTP response must never replace, delete, or shadow a Secure
        // cookie, even if support for non-Secure cookies is added later.
        if url.scheme() != "https"
            && self.entries.iter().any(|entry| {
                entry.tab == tab && entry.host == host && entry.name == name && entry.secure
            })
        {
            return (label, false);
        }
        self.entries.retain(|entry| {
            !(entry.tab == tab && entry.host == host && entry.name == name && entry.path == path)
        });
        let now = OffsetDateTime::now_utc();
        let expires = match cookie.max_age() {
            Some(age) if age.whole_seconds() <= 0 => return (label, true),
            Some(age) => now.checked_add(age),
            None => cookie.expires_datetime(),
        };
        if expires.is_some_and(|expiry| expiry <= now) {
            return (label, true);
        }
        if self.entries.len() == MAX_COOKIES {
            self.entries.pop_front();
        }
        self.entries.push_back(SessionCookie {
            tab,
            host: host.to_string(),
            name: name.to_string(),
            value: cookie.value().to_string(),
            path: path.to_string(),
            secure,
            expires,
        });
        (label, true)
    }
}

fn path_matches(request: &str, cookie: &str) -> bool {
    request == cookie
        || (request.starts_with(cookie)
            && (cookie.ends_with('/') || request.as_bytes().get(cookie.len()) == Some(&b'/')))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cookies_are_tab_host_and_path_isolated() {
        let mut jar = SessionCookies::default();
        let origin = Url::parse("https://example.com/account/index").unwrap();
        let policy = CookiePolicy::SessionFirstParty;
        assert!(
            jar.ingest(
                1,
                0,
                &origin,
                policy,
                "sid=secret; Secure; SameSite=None; HttpOnly; Path=/account"
            )
            .1
        );
        assert_eq!(
            jar.header(1, 0, &origin, policy).as_deref(),
            Some("sid=secret")
        );
        for (tab, uri) in [
            (2, "https://example.com/account"),
            (1, "https://sub.example.com/account"),
            (1, "https://example.com/accounting"),
            (1, "http://example.com/account"),
        ] {
            assert!(jar
                .header(tab, 0, &Url::parse(uri).unwrap(), policy)
                .is_none());
        }
    }
    #[test]
    fn purge_rejects_stale_writes_and_rejects_domain_cookies() {
        let mut jar = SessionCookies::default();
        let url = Url::parse("https://example.com/").unwrap();
        let policy = CookiePolicy::SessionFirstParty;
        assert!(
            !jar.ingest(
                1,
                0,
                &url,
                policy,
                "sid=value; Secure; SameSite=None; Domain=example.com"
            )
            .1
        );
        jar.clear();
        assert!(
            !jar.ingest(1, 0, &url, policy, "sid=value; Secure; SameSite=None")
                .1
        );
        assert!(jar.header(1, 1, &url, policy).is_none());
    }
    #[test]
    fn prefixes_and_deletion_are_enforced() {
        let mut jar = SessionCookies::default();
        let url = Url::parse("https://example.com/").unwrap();
        let policy = CookiePolicy::SessionFirstParty;
        assert!(
            !jar.ingest(1, 0, &url, policy, "__Host-id=value; Secure; SameSite=None")
                .1
        );
        assert!(
            jar.ingest(
                1,
                0,
                &url,
                policy,
                "sid=value; Secure; SameSite=None; Path=/"
            )
            .1
        );
        assert!(
            jar.ingest(
                1,
                0,
                &url,
                policy,
                "sid=gone; Secure; SameSite=None; Path=/; Max-Age=0"
            )
            .1
        );
        assert!(jar.header(1, 0, &url, policy).is_none());
    }

    #[test]
    fn unsupported_cookie_contexts_are_rejected_instead_of_weakened() {
        let mut jar = SessionCookies::default();
        let url = Url::parse("https://example.com/").unwrap();
        let policy = CookiePolicy::SessionFirstParty;
        for cookie in [
            "sid=value; Secure; SameSite=Strict",
            "sid=value; Secure; SameSite=Lax",
            "sid=value; Secure",
            "sid=value; SameSite=None",
            "sid=value; Secure; SameSite=None; Partitioned",
        ] {
            assert!(!jar.ingest(1, 0, &url, policy, cookie).1, "{cookie}");
        }
        assert!(jar.header(1, 0, &url, policy).is_none());
        assert!(
            jar.ingest(1, 0, &url, policy, "sid=value; Secure; SameSite=None")
                .1
        );
        assert_eq!(jar.header(1, 0, &url, policy).as_deref(), Some("sid=value"));
    }

    #[test]
    fn http_cannot_overwrite_delete_or_shadow_secure_cookies() {
        let mut jar = SessionCookies::default();
        let https = Url::parse("https://example.com/account/").unwrap();
        let http = Url::parse("http://example.com/account/").unwrap();
        let policy = CookiePolicy::SessionFirstParty;
        assert!(
            jar.ingest(
                1,
                0,
                &https,
                policy,
                "sid=good; Secure; SameSite=None; Path=/account"
            )
            .1
        );
        for attack in [
            "sid=evil; SameSite=None; Path=/account",
            "sid=gone; SameSite=None; Path=/account; Max-Age=0",
            "sid=evil; Secure; SameSite=None; Path=/account",
            "sid=evil; SameSite=None; Path=/",
        ] {
            assert!(!jar.ingest(1, 0, &http, policy, attack).1, "{attack}");
            assert_eq!(
                jar.header(1, 0, &https, policy).as_deref(),
                Some("sid=good")
            );
        }
        assert!(jar.header(1, 0, &http, policy).is_none());
    }
}
