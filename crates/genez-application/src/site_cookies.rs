//! Profile-owned cookie storage. A request carries its top-level site and the
//! network identity, never a caller-selected profile. No cookie derives Debug.
use cookie::{time::OffsetDateTime, Cookie, SameSite};
use genez_domain::security::CookiePolicy;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    sync::OnceLock,
};
use url::Url;
use zeroize::Zeroize;

const LIMIT: usize = 2048;
const SITE_LIMIT: usize = 150;
const MAX_SIZE: usize = 4096;
const HEADER_LIMIT: usize = 16 * 1024;
const MAX_LIFETIME: i64 = 400 * 86400;

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
enum SiteRule {
    Strict,
    Lax,
    None,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    route: String,
    domain: String,
    host_only: bool,
    path: String,
    partition: Option<String>,
    name: String,
    value: String,
    secure: bool,
    http_only: bool,
    same_site: SiteRule,
    expires: Option<i64>,
    // Session mode still honors an earlier server expiry in RAM.
    #[serde(skip)]
    temporary: bool,
}
impl Entry {
    fn persistent(&self) -> bool {
        !self.temporary && self.expires.is_some()
    }
}
impl Drop for Entry {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SavedCookies(Vec<Entry>);
impl SavedCookies {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Default)]
pub struct CookieStore {
    entries: Vec<Entry>,
    revision: u64,
}

pub struct Access<'a> {
    pub route: &'a str,
    pub policy: CookiePolicy,
    pub url: &'a Url,
    pub top: &'a Url,
    pub http: bool,
    pub navigation: bool,
    pub safe: bool,
}
impl<'a> Access<'a> {
    pub fn resource(
        settings: &'a genez_domain::security::SecuritySettings,
        url: &'a Url,
        top: &'a Url,
        navigation: bool,
    ) -> Self {
        Self {
            route: settings
                .route
                .as_ref()
                .map_or(genez_domain::network::DIRECT, |r| r.id.as_str()),
            policy: settings.cookies,
            url,
            top,
            http: true,
            navigation,
            safe: true,
        }
    }
    fn secure(&self) -> bool {
        matches!(self.url.scheme(), "https" | "wss")
    }
    fn allowed(&self) -> bool {
        matches!(
            self.policy,
            CookiePolicy::Session | CookiePolicy::Persistent
        ) && matches!(self.url.scheme(), "http" | "https" | "ws" | "wss")
            && self.url.has_host()
            && self.top.has_host()
    }
}

#[derive(Default)]
struct SuffixRules {
    exact: HashSet<String>,
    wildcard: HashSet<String>,
    exceptions: HashSet<String>,
}

// Vendored Mozilla PSL, including private suffixes. Canonicalize Unicode rules
// once, so URL hosts and rules use the same ASCII representation.
fn registrable(host: &str) -> Option<&str> {
    if host.starts_with('[') || host.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    static RULES: OnceLock<SuffixRules> = OnceLock::new();
    let rules = RULES.get_or_init(|| {
        let mut rules = SuffixRules::default();
        for line in include_str!("public_suffix_list.dat")
            .lines()
            .map(str::trim)
        {
            if line.is_empty() || line.starts_with("//") {
                continue;
            }
            let (set, rule) = if let Some(rule) = line.strip_prefix("*.") {
                (&mut rules.wildcard, rule)
            } else if let Some(rule) = line.strip_prefix('!') {
                (&mut rules.exceptions, rule)
            } else {
                (&mut rules.exact, line)
            };
            if let Ok(url::Host::Domain(domain)) = url::Host::parse(rule) {
                set.insert(domain);
            }
        }
        rules
    });
    let mut suffix = host;
    let mut previous = None;
    loop {
        if rules.exceptions.contains(suffix) {
            return Some(suffix);
        }
        let next = suffix.split_once('.').map(|(_, s)| s);
        if next.is_none()
            || rules.exact.contains(suffix)
            || next.is_some_and(|s| rules.wildcard.contains(s))
        {
            return previous;
        }
        previous = Some(suffix);
        suffix = next?;
    }
}
fn site(url: &Url) -> String {
    let host = url.host_str().unwrap_or("");
    let scheme = match url.scheme() {
        "ws" => "http",
        "wss" => "https",
        s => s,
    };
    format!("{scheme}://{}", registrable(host).unwrap_or(host))
}
fn domain_matches(host: &str, domain: &str) -> bool {
    host == domain || host.strip_suffix(domain).is_some_and(|s| s.ends_with('.'))
}
fn path_matches(request: &str, path: &str) -> bool {
    request == path
        || request
            .strip_prefix(path)
            .is_some_and(|rest| path.ends_with('/') || rest.starts_with('/'))
}
fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

impl CookieStore {
    pub fn revision(&self) -> u64 {
        self.revision
    }
    fn dirty(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
    pub fn clear(&mut self) {
        if self.entries.iter().any(Entry::persistent) {
            self.dirty();
        }
        self.entries.clear();
    }
    pub fn snapshot(&self) -> SavedCookies {
        let now = now();
        SavedCookies(
            self.entries
                .iter()
                .filter(|e| e.persistent() && e.expires.is_some_and(|expiry| expiry > now))
                .cloned()
                .collect(),
        )
    }
    pub fn restore(&mut self, saved: SavedCookies) {
        let now = now();
        let original_len = saved.0.len();
        self.entries = saved
            .0
            .into_iter()
            .filter(|e| e.persistent() && e.expires.is_some_and(|expiry| expiry > now))
            .take(LIMIT)
            .collect();
        self.revision = u64::from(self.entries.len() != original_len);
    }
    fn expire(&mut self) {
        let now = now();
        self.remove_matching(|e| e.expires.is_some_and(|t| t <= now));
    }
    fn remove_matching(&mut self, matches: impl Fn(&Entry) -> bool) {
        let mut changed = false;
        self.entries.retain(|entry| {
            if !matches(entry) {
                return true;
            }
            changed |= entry.persistent();
            false
        });
        if changed {
            self.dirty();
        }
    }
    pub fn sites(&mut self) -> BTreeMap<String, usize> {
        self.expire();
        let mut sites = BTreeMap::new();
        for entry in &self.entries {
            *sites.entry(entry.domain.clone()).or_default() += 1;
        }
        sites
    }
    pub fn remove_site(&mut self, host: &str) {
        self.remove_matching(|e| e.domain == host);
    }

    fn matching(&mut self, a: &Access<'_>) -> Vec<&Entry> {
        if !a.allowed() {
            return vec![];
        }
        self.expire();
        let host = a.url.host_str().unwrap_or("");
        let target = site(a.url);
        let top = site(a.top);
        let same = target == top;
        let partition = if a.navigation { &target } else { &top };
        let mut result: Vec<_> = self
            .entries
            .iter()
            .filter(|e| {
                e.route == a.route
                    && (!e.http_only || a.http)
                    && (!e.secure || a.secure())
                    && (host == e.domain || (!e.host_only && domain_matches(host, &e.domain)))
                    && path_matches(a.url.path(), &e.path)
                    && e.partition
                        .as_ref()
                        .map_or(same || a.navigation, |s| s == partition)
                    && (same
                        || e.same_site == SiteRule::None
                        || (e.same_site == SiteRule::Lax && a.navigation && a.safe))
            })
            .collect();
        result.sort_by_key(|e| std::cmp::Reverse(e.path.len()));
        result
    }
    pub fn header(&mut self, a: &Access<'_>) -> Option<String> {
        let mut result = String::new();
        for e in self.matching(a) {
            if result.len() + e.name.len() + e.value.len() + 3 > HEADER_LIMIT {
                break;
            }
            if !result.is_empty() {
                result.push_str("; ");
            }
            result.push_str(&e.name);
            result.push('=');
            result.push_str(&e.value);
        }
        (!result.is_empty()).then_some(result)
    }
    /// DOM CookieStore metadata. Enforce the DOM boundary even on a malformed request.
    pub fn dom_list(&mut self, a: &Access<'_>) -> Vec<String> {
        if a.http {
            return vec![];
        }
        self.matching(a)
            .into_iter()
            .map(|e| {
                let mut c = Cookie::new(e.name.as_str(), e.value.as_str());
                c.set_path(e.path.as_str());
                if !e.host_only {
                    c.set_domain(e.domain.as_str());
                }
                c.set_secure(e.secure);
                c.set_same_site(match e.same_site {
                    SiteRule::Lax => SameSite::Lax,
                    SiteRule::None => SameSite::None,
                    SiteRule::Strict => SameSite::Strict,
                });
                if let Some(t) = e
                    .expires
                    .and_then(|t| OffsetDateTime::from_unix_timestamp(t).ok())
                {
                    c.set_expires(t);
                }
                c.to_string()
            })
            .collect()
    }
    pub fn set(&mut self, a: &Access<'_>, raw: &str) -> bool {
        if !a.allowed() || raw.len() > MAX_SIZE || raw.chars().any(|c| c.is_control() && c != '\t')
        {
            return false;
        }
        let Ok(c) = Cookie::parse(raw) else {
            return false;
        };
        let name = c.name();
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
            || c.value().chars().any(|c| c.is_control() || c == ';')
        {
            return false;
        }
        let host = a.url.host_str().unwrap_or("");
        let domain = if let Some(d) = c.domain() {
            let Ok(url::Host::Domain(d)) = url::Host::parse(d) else {
                return false;
            };
            if d.ends_with('.') || !domain_matches(host, &d) || registrable(&d).is_none() {
                return false;
            }
            d
        } else {
            host.to_owned()
        };
        let secure = c.secure() == Some(true);
        let http_only = c.http_only() == Some(true);
        let rule = match c.same_site() {
            Some(SameSite::Strict) => SiteRule::Strict,
            Some(SameSite::None) => SiteRule::None,
            _ => SiteRule::Lax,
        };
        let lower = name.to_ascii_lowercase();
        if (secure && !a.secure())
            || (http_only && !a.http)
            || (!secure
                && (rule == SiteRule::None
                    || c.partitioned() == Some(true)
                    || lower.starts_with("__secure-")
                    || lower.starts_with("__host-")))
            || (lower.starts_with("__host-") && (c.domain().is_some() || c.path() != Some("/")))
            || ((lower.starts_with("__http-") || lower.starts_with("__host-http-")) && !http_only)
        {
            return false;
        }
        let path = c.path().filter(|s| s.starts_with('/')).unwrap_or_else(|| {
            a.url
                .path()
                .rsplit_once('/')
                .map(|(s, _)| s)
                .filter(|s| !s.is_empty())
                .unwrap_or("/")
        });
        let target = site(a.url);
        let top = site(a.top);
        let third = !a.navigation && target != top;
        if third && rule != SiteRule::None {
            return false;
        }
        let partition = if third || c.partitioned() == Some(true) {
            Some(if a.navigation { target } else { top })
        } else {
            None
        };
        self.expire();
        if !a.secure()
            && self.entries.iter().any(|e| {
                e.route == a.route
                    && e.name == name
                    && e.secure
                    && e.partition == partition
                    && (domain_matches(&domain, &e.domain) || domain_matches(&e.domain, &domain))
                    && path_matches(path, &e.path)
            })
        {
            return false;
        }
        let old = self.entries.iter().position(|e| {
            e.route == a.route
                && e.domain == domain
                && e.partition == partition
                && e.path == path
                && e.name == name
        });
        if old.is_some_and(|i| self.entries[i].http_only && !a.http) {
            return false;
        }
        let now = now();
        let expiry = c
            .max_age()
            .map(|age| now.saturating_add(age.whole_seconds()))
            .or_else(|| c.expires_datetime().map(|t| t.unix_timestamp()))
            .map(|t| t.min(now + MAX_LIFETIME));
        if expiry.is_some_and(|t| t <= now) {
            if let Some(i) = old {
                if self.entries.remove(i).persistent() {
                    self.dirty();
                }
            }
            return true;
        }
        let entry = Entry {
            route: a.route.into(),
            name: name.into(),
            value: c.value().into(),
            domain,
            host_only: c.domain().is_none(),
            path: path.into(),
            partition,
            secure,
            http_only,
            same_site: rule,
            expires: expiry,
            temporary: a.policy != CookiePolicy::Persistent,
        };
        let mut changed = entry.persistent();
        if let Some(i) = old {
            changed |= self.entries[i].persistent();
            self.entries[i] = entry;
        } else {
            let mut same = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.route == a.route && e.domain == entry.domain);
            if let Some((first, _)) = same.next() {
                if same.count() + 1 >= SITE_LIMIT {
                    changed |= self.entries.remove(first).persistent();
                }
            }
            if self.entries.len() >= LIMIT {
                changed |= self.entries.remove(0).persistent();
            }
            self.entries.push(entry);
        }
        if changed {
            self.dirty();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use genez_domain::security::SecuritySettings;
    #[test]
    fn only_durable_changes_schedule_an_encrypted_checkpoint() {
        let settings = SecuritySettings::default();
        let url = Url::parse("https://session.example/").unwrap();
        let access = Access::resource(&settings, &url, &url, true);
        let mut jar = CookieStore::default();
        assert!(jar.set(&access, "s=abc"));
        let session = Access {
            policy: CookiePolicy::Session,
            ..access
        };
        assert!(jar.set(&session, "temporary=test; Max-Age=3600"));
        assert!(jar.snapshot().is_empty());
        assert_eq!(jar.revision(), 0);
        assert!(jar.set(&access, "s=longer; Max-Age=3600"));
        assert!(!jar.snapshot().is_empty());
        let revision = jar.revision();
        assert!(jar.set(&access, "s=temporary"));
        assert!(jar.snapshot().is_empty());
        assert!(jar.revision() > revision);
    }
    #[test]
    fn domain_path_lifetime_prefixes_and_non_http_access() {
        let settings = SecuritySettings::default();
        let url = Url::parse("https://id.example.co.uk/account/login").unwrap();
        let access = Access::resource(&settings, &url, &url, false);
        let mut jar = CookieStore::default();
        assert!(jar.set(
            &access,
            "sid=hidden; Domain=example.co.uk; HttpOnly; Secure; Max-Age=300"
        ));
        assert!(jar.set(&access, "__Host-token=public; Secure; Path=/"));
        assert!(!jar.set(
            &access,
            "__Host-token=bad; Secure; Domain=example.co.uk; Path=/"
        ));
        assert!(!jar.set(&access, "sid=bad; Domain=co.uk; Secure"));
        assert!(!jar.set(&access, "x=bad; Domain=other.co.uk"));
        assert!(!jar.set(&access, "x=bad; SameSite=None"));
        assert_eq!(
            jar.header(&access).as_deref(),
            Some("sid=hidden; __Host-token=public")
        );
        let dom = Access {
            http: false,
            ..access
        };
        assert_eq!(jar.header(&dom).as_deref(), Some("__Host-token=public"));
        assert!(!jar.set(
            &dom,
            "sid=replace; Domain=example.co.uk; Path=/account; Secure"
        ));
        assert!(!jar.set(&dom, "sid=; Domain=example.co.uk; Path=/account; Max-Age=0"));
        let sibling = Url::parse("https://app.example.co.uk/account").unwrap();
        let access = Access::resource(&settings, &sibling, &sibling, true);
        jar.restore(jar.snapshot());
        assert_eq!(jar.header(&access).as_deref(), Some("sid=hidden"));
        assert!(jar.set(
            &access,
            "sid=; Path=/account; Domain=example.co.uk; Max-Age=0; Secure"
        ));
        assert!(jar.header(&access).is_none());
    }
    #[test]
    fn third_party_isolation_routes_and_cross_site_navigation() {
        let settings = SecuritySettings::default();
        let a = Url::parse("https://a.example/").unwrap();
        let b = Url::parse("https://b.example/").unwrap();
        let cdn = Url::parse("https://cdn.example/").unwrap();
        let first = Access::resource(&settings, &cdn, &cdn, true);
        let mut jar = CookieStore::default();
        assert!(jar.set(&first, "a=strict; SameSite=Strict; Secure"));
        assert!(jar.set(&first, "b=lax"));
        assert!(jar.set(&first, "c=none; SameSite=None; Secure"));
        let third = Access::resource(&settings, &cdn, &a, false);
        assert!(jar.header(&third).is_none());
        assert!(!jar.set(&third, "d=third; SameSite=Lax"));
        assert!(jar.set(&third, "d=third; SameSite=None; Secure"));
        assert_eq!(jar.header(&third).as_deref(), Some("d=third"));
        assert!(jar.header(&Access { top: &b, ..third }).is_none());
        assert!(jar
            .header(&Access {
                route: "other",
                ..third
            })
            .is_none());
        let next = Access {
            navigation: true,
            ..third
        };
        assert_eq!(jar.header(&next).as_deref(), Some("b=lax; c=none"));
        assert_eq!(
            jar.header(&Access {
                safe: false,
                ..next
            })
            .as_deref(),
            Some("c=none")
        );
        assert_eq!(
            jar.header(&first).as_deref(),
            Some("a=strict; b=lax; c=none")
        );
        assert!(jar
            .header(&Access {
                policy: CookiePolicy::RejectAll,
                ..first
            })
            .is_none());
        jar.remove_site("cdn.example");
        assert!(jar.sites().is_empty());
    }
    #[test]
    fn public_suffix_wildcards_and_exceptions() {
        assert_eq!(registrable("foo.bar.co.uk"), Some("bar.co.uk"));
        assert_eq!(registrable("x.user.github.io"), Some("user.github.io"));
        assert_eq!(registrable("x.ck"), None);
        assert_eq!(registrable("a.www.ck"), Some("www.ck"));
        assert_eq!(registrable("127.0.0.1"), None);
    }
}
