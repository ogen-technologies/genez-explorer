use std::collections::{BTreeMap, VecDeque};

use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventKind {
    Request,
    Cookie,
    Script,
    Storage,
    Metadata,
    Security,
}

impl EventKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Request => "Requête",
            Self::Cookie => "Cookie",
            Self::Script => "Script",
            Self::Storage => "Stockage",
            Self::Metadata => "Métadonnées",
            Self::Security => "Sécurité",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventOutcome {
    Allowed,
    Blocked,
    Observed,
    Failed,
}

impl EventOutcome {
    pub fn label(self) -> &'static str {
        match self {
            Self::Allowed => "Autorisé",
            Self::Blocked => "Bloqué",
            Self::Observed => "Observé",
            Self::Failed => "Échec",
        }
    }
}

/// Event producers must use metadata, never response bodies, cookie values,
/// authentication headers, or storage contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalysisEvent {
    pub sequence: u64,
    pub tab_id: u64,
    pub domain: String,
    pub kind: EventKind,
    pub outcome: EventOutcome,
    pub resource: String,
    pub detail: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AnalysisStats {
    pub events: usize,
    pub blocked: usize,
    pub bytes: u64,
    pub domains: usize,
}

/// An in-memory ring of bounded metadata. No persistence is performed here.
#[derive(Debug, Clone)]
pub struct AnalysisStore {
    enabled: bool,
    events: VecDeque<AnalysisEvent>,
    capacity: usize,
    dropped: u64,
    next_sequence: u64,
    domain_counts: BTreeMap<String, usize>,
    blocked: usize,
    total_bytes: u128,
}

impl AnalysisStore {
    /// Upper bound prevents an accidental unbounded UI setting.
    pub const MAX_CAPACITY: usize = 10_000;
    pub const MAX_DOMAIN_BYTES: usize = 253;
    pub const MAX_RESOURCE_BYTES: usize = 2_048;
    pub const MAX_DETAIL_BYTES: usize = 1_024;

    pub fn new(capacity: usize) -> Self {
        Self {
            events: VecDeque::new(),
            enabled: true,
            capacity: capacity.min(Self::MAX_CAPACITY),
            dropped: 0,
            next_sequence: 1,
            domain_counts: BTreeMap::new(),
            blocked: 0,
            total_bytes: 0,
        }
    }

    /// Assign a monotonic session sequence and redact before retaining data.
    /// Cookie details are excluded entirely; only a cookie name or URL remains.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.clear();
        }
    }
    pub fn push(&mut self, mut event: AnalysisEvent) {
        if !self.enabled {
            return;
        }
        if self.capacity == 0 {
            self.dropped = self.dropped.saturating_add(1);
            return;
        }
        event.sequence = self.next_sequence;
        self.next_sequence = self.next_sequence.saturating_add(1);
        event.domain = event.domain.trim_end_matches('.').to_ascii_lowercase();
        truncate_utf8(&mut event.domain, Self::MAX_DOMAIN_BYTES);
        event.resource = redacted_resource(&event.resource);
        if event.kind == EventKind::Cookie {
            if !Url::parse(&event.resource)
                .is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
            {
                // A Set-Cookie-like resource is reduced to its name.
                event.resource = event
                    .resource
                    .split(['=', ';', '\r', '\n'])
                    .next()
                    .unwrap_or("Cookie")
                    .to_owned();
                if !event.resource.bytes().all(is_cookie_name_byte) {
                    event.resource = "Cookie".to_owned();
                }
            }
            event.detail = "Valeur du cookie exclue du journal.".to_owned();
        }
        truncate_utf8(&mut event.resource, Self::MAX_RESOURCE_BYTES);
        truncate_utf8(&mut event.detail, Self::MAX_DETAIL_BYTES);
        if self.events.len() == self.capacity {
            if let Some(evicted) = self.events.pop_front() {
                self.remove_stats(&evicted);
            }
            self.dropped = self.dropped.saturating_add(1);
        }
        if !event.domain.is_empty() {
            *self.domain_counts.entry(event.domain.clone()).or_default() += 1;
        }
        self.blocked += usize::from(event.outcome == EventOutcome::Blocked);
        self.total_bytes += u128::from(event.bytes);
        self.events.push_back(event);
    }

    pub fn events(&self) -> impl DoubleEndedIterator<Item = &AnalysisEvent> + ExactSizeIterator {
        self.events.iter()
    }

    /// Read-only indexed access for a virtualized analysis view.
    pub fn indexed_events(&self) -> &VecDeque<AnalysisEvent> {
        &self.events
    }

    /// Clear retained events and the eviction count. Session IDs stay monotonic.
    pub fn clear(&mut self) {
        self.events.clear();
        self.dropped = 0;
        self.domain_counts.clear();
        self.blocked = 0;
        self.total_bytes = 0;
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn stats(&self) -> AnalysisStats {
        AnalysisStats {
            events: self.events.len(),
            blocked: self.blocked,
            bytes: self.total_bytes.min(u128::from(u64::MAX)) as u64,
            domains: self.domain_counts.len(),
        }
    }

    pub fn domains(&self) -> Vec<String> {
        self.domain_counts.keys().cloned().collect()
    }

    fn remove_stats(&mut self, event: &AnalysisEvent) {
        if let Some(count) = self.domain_counts.get_mut(&event.domain) {
            *count -= 1;
            if *count == 0 {
                self.domain_counts.remove(&event.domain);
            }
        }
        self.blocked -= usize::from(event.outcome == EventOutcome::Blocked);
        self.total_bytes -= u128::from(event.bytes);
    }
}

/// Remove URL credentials, query parameters, and fragments from retained logs.
/// Invalid URLs remain labels, bounded by the store when they are retained.
pub fn redacted_resource(resource: &str) -> String {
    let parsed = if resource.starts_with("//") {
        Url::parse(&format!("https:{resource}"))
    } else {
        Url::parse(resource)
    };
    let Ok(mut url) = parsed else {
        if resource.contains("://") {
            return "[URL invalide masquée]".to_owned();
        }
        // Even relative resources must not retain query/fragment tokens.
        return resource
            .split(['?', '#'])
            .next()
            .unwrap_or_default()
            .to_owned();
    };
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    if !matches!(url.scheme(), "http" | "https") {
        // Non-web URLs may embed a document, script, or sensitive local path.
        return format!("{}:[contenu masqué]", url.scheme());
    }
    url.to_string()
}

fn is_cookie_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

fn truncate_utf8(value: &mut String, max_bytes: usize) {
    if value.len() > max_bytes {
        let mut boundary = max_bytes;
        while !value.is_char_boundary(boundary) {
            boundary -= 1;
        }
        value.truncate(boundary);
    }
    // Truncation alone retains the original allocation. Copy only bounded text
    // so a small retained field cannot keep a massive response buffer alive.
    if value.capacity() > max_bytes {
        *value = value.as_str().to_owned();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(domain: &str) -> AnalysisEvent {
        AnalysisEvent {
            sequence: 0,
            tab_id: 1,
            domain: domain.to_owned(),
            kind: EventKind::Request,
            outcome: EventOutcome::Observed,
            resource: "https://user:password@example.com/path?token=secret#private".to_owned(),
            detail: "Ressource découverte".to_owned(),
            bytes: 50,
        }
    }

    #[test]
    fn ring_retains_newest_events_and_counts_evictions() {
        let mut store = AnalysisStore::new(2);
        store.push(event("Example.com."));
        store.push(event("b.test"));
        store.push(event("c.test"));
        assert_eq!(store.dropped(), 1);
        assert_eq!(
            store
                .events()
                .map(|event| event.sequence)
                .collect::<Vec<_>>(),
            vec![2, 3]
        );
        assert_eq!(store.domains(), vec!["b.test", "c.test"]);
        assert_eq!(
            store.stats(),
            AnalysisStats {
                events: 2,
                blocked: 0,
                bytes: 100,
                domains: 2
            }
        );
        store.clear();
        assert_eq!(store.stats(), AnalysisStats::default());
        assert_eq!(store.dropped(), 0);
        store.push(event("a.test"));
        assert_eq!(store.events().next().unwrap().sequence, 4);
    }

    #[test]
    fn redaction_excludes_url_secrets_and_cookie_values() {
        let mut store = AnalysisStore::new(2);
        store.push(event("example.com"));
        assert_eq!(
            store.events().next().unwrap().resource,
            "https://example.com/path"
        );
        let mut cookie = event("example.com");
        cookie.kind = EventKind::Cookie;
        cookie.resource = "session=super-secret; HttpOnly".to_owned();
        cookie.detail = "session=super-secret; HttpOnly".to_owned();
        store.push(cookie);
        let retained = store.events().next_back().unwrap();
        assert_eq!(retained.resource, "session");
        assert!(!retained.detail.contains("super-secret"));
        assert_eq!(redacted_resource("/profile?secret=1#private"), "/profile");
        assert_eq!(
            redacted_resource("data:text/html,secret"),
            "data:[contenu masqué]"
        );
        assert_eq!(
            redacted_resource("//user:password@example.com/path?secret"),
            "https://example.com/path"
        );
        assert_eq!(
            redacted_resource("https://user:password@example.com:invalid/path"),
            "[URL invalide masquée]"
        );
    }

    #[test]
    fn payloads_remain_bounded_at_valid_utf8_boundaries() {
        let mut store = AnalysisStore::new(1);
        let mut oversized = event(&"é".repeat(300));
        oversized.resource = "é".repeat(2_000);
        oversized.detail = "🦀".repeat(1_000);
        oversized.outcome = EventOutcome::Blocked;
        store.push(oversized);
        let retained = store.events().next().unwrap();
        assert!(retained.domain.len() <= AnalysisStore::MAX_DOMAIN_BYTES);
        assert!(retained.resource.len() <= AnalysisStore::MAX_RESOURCE_BYTES);
        assert!(retained.detail.len() <= AnalysisStore::MAX_DETAIL_BYTES);
        assert!(retained.domain.capacity() <= AnalysisStore::MAX_DOMAIN_BYTES);
        assert!(retained.resource.capacity() <= AnalysisStore::MAX_RESOURCE_BYTES);
        assert!(retained.detail.capacity() <= AnalysisStore::MAX_DETAIL_BYTES);
        assert_eq!(store.stats().blocked, 1);
    }

    #[test]
    fn short_payload_cannot_retain_an_oversized_allocation() {
        let mut store = AnalysisStore::new(1);
        let mut oversized = event("example.com");
        oversized.detail = String::with_capacity(1_000_000);
        oversized.detail.push_str("Métadonnée");
        store.push(oversized);
        assert!(
            store.events().next().unwrap().detail.capacity() <= AnalysisStore::MAX_DETAIL_BYTES
        );
    }

    #[test]
    fn zero_capacity_retains_nothing_and_excessive_capacity_is_capped() {
        let mut store = AnalysisStore::new(0);
        store.push(event("example.com"));
        assert_eq!(store.events().count(), 0);
        assert_eq!(store.dropped(), 1);
        assert_eq!(
            AnalysisStore::new(usize::MAX).capacity(),
            AnalysisStore::MAX_CAPACITY
        );
    }

    #[test]
    fn byte_totals_saturate_instead_of_overflowing() {
        let mut store = AnalysisStore::new(2);
        let mut big = event("example.com");
        big.bytes = u64::MAX;
        store.push(big);
        store.push(event("example.com"));
        assert_eq!(store.stats().bytes, u64::MAX);
        store.push(event("other.test"));
        assert_eq!(store.stats().bytes, 100);
    }
}
