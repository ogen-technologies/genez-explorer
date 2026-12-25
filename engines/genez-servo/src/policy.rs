use std::cell::Cell;
use std::collections::HashMap;

use base64::Engine as _;
use genez_domain::security::{
    CompiledSecurityPolicy, JavascriptNetworkPolicy, PolicyDecision, RequestKind, SecurityProfile,
    SecuritySettings,
};
use url::Url;

use crate::protocol::{MAX_RESOURCE_BYTES, MAX_RESOURCES, MemoryResource};

#[derive(Clone, Debug)]
pub struct ResourceBytes {
    pub content_type: String,
    pub body: Vec<u8>,
}

/// Apply the page's JavaScript network rules to the corresponding HTTP origin.
/// The upgrade itself stays native, and can never become a brokered HTTP GET.
#[cfg(any(feature = "runtime", test))]
pub(crate) fn websocket_allowed(policy: &CompiledSecurityPolicy, top: &Url, socket: &Url) -> bool {
    let scheme = match socket.scheme() {
        "ws" => "http",
        "wss" => "https",
        _ => return false,
    };
    let mut target = socket.clone();
    target.set_scheme(scheme).is_ok() && policy.evaluate(top, &target, RequestKind::Fetch).allowed
}

/// Per-document policy, bootstrap resources and transport selection.
pub struct OfflineDocument {
    pub url: Url,
    pub policy: CompiledSecurityPolicy,
    pub resources: HashMap<Url, ResourceBytes>,
    pub javascript: bool,
    pub brokered: bool,
    pub headers: Vec<(String, String)>,
    pub local: bool,
    pub javascript_network: JavascriptNetworkPolicy,
    pub native_network: bool,
    initial_document_used: Cell<bool>,
}

impl OfflineDocument {
    pub fn new(
        url: &str,
        html: String,
        resources: Vec<MemoryResource>,
        settings: &SecuritySettings,
    ) -> Result<Self, String> {
        Self::new_with_local(url, html, resources, settings, false)
    }

    pub fn new_with_local(
        url: &str,
        html: String,
        resources: Vec<MemoryResource>,
        settings: &SecuritySettings,
        local: bool,
    ) -> Result<Self, String> {
        Self::new_with_body(url, html, None, resources, settings, local)
    }

    pub fn new_with_body(
        url: &str,
        html: String,
        body_base64: Option<String>,
        resources: Vec<MemoryResource>,
        settings: &SecuritySettings,
        local: bool,
    ) -> Result<Self, String> {
        if url.len() > 8192 {
            return Err("Document URL exceeds 8192 bytes".into());
        }
        let mut url = Url::parse(url).map_err(|e| e.to_string())?;
        url.set_fragment(None);
        if local && (url.as_str() != "https://genez.local/welcome" || !resources.is_empty()) {
            return Err(
                "Local documents require the exact built-in welcome URL and no external bundle"
                    .into(),
            );
        }
        let policy = settings.compile()?;
        let decision = policy.evaluate(&url, &url, RequestKind::Document);
        if !decision.allowed && !local {
            return Err(decision.reason);
        }
        let (body, content_type) = match body_base64 {
            Some(encoded) => {
                if !html.is_empty() {
                    return Err("Open accepts either html or body_base64, never both".into());
                }
                if encoded.len() > MAX_RESOURCE_BYTES.div_ceil(3) * 4 {
                    return Err("Encoded HTML exceeds the 2 MiB document limit".into());
                }
                let body = base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .map_err(|_| "Invalid base64 HTML body")?;
                // Without an HTTP charset, Servo must inspect the original
                // BOM/meta bytes and retain that encoding for form submission.
                (body, "text/html")
            }
            None => (html.into_bytes(), "text/html; charset=utf-8"),
        };
        if body.len() > MAX_RESOURCE_BYTES || resources.len() > MAX_RESOURCES {
            return Err("Document or resource count exceeds the adapter limit".into());
        }
        let mut map = HashMap::new();
        map.insert(
            url.clone(),
            ResourceBytes {
                content_type: content_type.into(),
                body,
            },
        );
        let mut total_bytes = map
            .values()
            .map(|resource| resource.body.len())
            .sum::<usize>();
        for resource in resources {
            if resource.url.len() > 8192
                || resource.body.len() > MAX_RESOURCE_BYTES
                || resource.content_type.len() > 128
                || resource.content_type.chars().any(char::is_control)
            {
                return Err("Resource exceeds the size or content-type limit".into());
            }
            total_bytes = total_bytes.saturating_add(resource.body.len());
            if total_bytes > 6 * 1024 * 1024 {
                return Err("Memory bundle exceeds 6 MiB".into());
            }
            let mut resource_url = url.join(&resource.url).map_err(|e| e.to_string())?;
            resource_url.set_fragment(None);
            if !matches!(resource_url.scheme(), "http" | "https")
                || !resource_url.username().is_empty()
                || resource_url.password().is_some()
            {
                return Err("Memory resources require credential-free HTTP(S) URLs".into());
            }
            if map
                .insert(
                    resource_url,
                    ResourceBytes {
                        content_type: resource.content_type,
                        body: resource.body.into_bytes(),
                    },
                )
                .is_some()
            {
                return Err("Duplicate memory resource URL".into());
            }
        }
        Ok(Self {
            url,
            policy,
            resources: map,
            javascript: settings.javascript && settings.profile != SecurityProfile::LockedDown,
            brokered: false,
            headers: Vec::new(),
            local,
            native_network: settings.profile == SecurityProfile::Standard && !local,
            initial_document_used: Cell::new(false),
            javascript_network: if settings.javascript
                && settings.profile != SecurityProfile::LockedDown
                && !local
            {
                settings.javascript_network
            } else {
                JavascriptNetworkPolicy::DenyAll
            },
        })
    }

    pub fn take_initial_document(&self) -> bool {
        !self.initial_document_used.replace(true)
    }

    pub fn skip_initial_document(&self) {
        self.initial_document_used.set(true);
    }

    pub fn resource(&self, target: &Url, kind: RequestKind) -> Result<&ResourceBytes, String> {
        let decision = self.decision(target, kind);
        if !decision.allowed {
            return Err(decision.reason);
        }
        self.resources.get(target).ok_or_else(|| {
            "Offline adapter: resource absent from broker-supplied memory bundle".into()
        })
    }

    pub fn decision(&self, target: &Url, kind: RequestKind) -> PolicyDecision {
        if self.local {
            return PolicyDecision {
                allowed: target == &self.url && kind == RequestKind::Document,
                reason: "Built-in local document: all subresources and outbound navigations are disabled".into(),
            };
        }
        self.policy.evaluate(&self.url, target, kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn websocket_uses_the_initiator_and_javascript_network_policy() {
        let page = Url::parse("https://games.example/").unwrap();
        let policy = SecuritySettings::default().compile().unwrap();
        let allowed = |socket| websocket_allowed(&policy, &page, &Url::parse(socket).unwrap());
        assert!(allowed("wss://realtime.example:8443/feed"));
        assert!(!allowed("https://realtime.example/feed"));
        assert!(!allowed("ws://127.0.0.1:8090/feed"));
        assert!(!allowed("wss://[::1]/feed"));
        assert!(!allowed("wss://user:secret@realtime.example/feed"));

        let settings = SecuritySettings {
            javascript: false,
            ..SecuritySettings::default()
        };
        let policy = settings.compile().unwrap();
        assert!(!websocket_allowed(
            &policy,
            &page,
            &Url::parse("wss://games.example/feed").unwrap()
        ));
    }

    #[test]
    fn original_html_bytes_keep_legacy_encoding_and_binary_bom() {
        for bytes in [
            b"<meta charset=windows-1252><form><input name=q value='caf\xe9'></form>".as_slice(),
            b"\xff\xfe<\0p\0>\0\xe9\0<\0/\0p\0>\0".as_slice(),
        ] {
            let document = OfflineDocument::new_with_body(
                "https://fixture.test/",
                String::new(),
                Some(base64::engine::general_purpose::STANDARD.encode(bytes)),
                vec![],
                &SecuritySettings::default(),
                false,
            )
            .unwrap();
            let source = document.resources.get(&document.url).unwrap();
            assert_eq!(source.body, bytes);
            assert_eq!(source.content_type, "text/html");
        }
    }

    #[test]
    fn string_documents_keep_explicit_unicode_encoding() {
        let html = "<title>café ⚡</title>";
        let document = OfflineDocument::new(
            "https://fixture.test/",
            html.into(),
            vec![],
            &SecuritySettings::default(),
        )
        .unwrap();
        let source = document.resources.get(&document.url).unwrap();
        assert_eq!(source.body, html.as_bytes());
        assert_eq!(source.content_type, "text/html; charset=utf-8");
    }

    #[test]
    fn ambiguous_invalid_or_oversized_encoded_html_is_rejected() {
        let encoded = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        let settings = SecuritySettings::default();
        for (html, body) in [
            ("<p>Other source</p>", encoded(b"<p>Original source</p>")),
            ("", "!!!!".into()),
            // One extra decoded byte can share the same encoded length as
            // the limit: both pre-decode and post-decode checks are required.
            ("", encoded(&vec![b'x'; MAX_RESOURCE_BYTES + 1])),
            ("", encoded(&vec![b'x'; MAX_RESOURCE_BYTES + 2])),
        ] {
            assert!(
                OfflineDocument::new_with_body(
                    "https://fixture.test/",
                    html.into(),
                    Some(body),
                    vec![],
                    &settings,
                    false,
                )
                .is_err()
            );
        }
        let at_limit = OfflineDocument::new_with_body(
            "https://fixture.test/",
            String::new(),
            Some(encoded(&vec![b'x'; MAX_RESOURCE_BYTES])),
            vec![],
            &settings,
            false,
        )
        .unwrap();
        assert_eq!(
            at_limit.resources.get(&at_limit.url).unwrap().body.len(),
            MAX_RESOURCE_BYTES
        );
    }

    #[test]
    fn bundle_does_not_authorize_third_party_or_missing_requests() {
        let settings = SecuritySettings::for_profile(SecurityProfile::Strict);
        let document = OfflineDocument::new(
            "https://fixture.test/",
            "<p>OK</p>".into(),
            vec![MemoryResource {
                url: "https://tracker.test/x.js".into(),
                content_type: "text/javascript".into(),
                body: "fetch('/leak')".into(),
            }],
            &settings,
        )
        .unwrap();
        assert!(
            document
                .resource(
                    &Url::parse("https://tracker.test/x.js").unwrap(),
                    RequestKind::Script
                )
                .is_err()
        );
        assert!(
            document
                .resource(
                    &Url::parse("https://fixture.test/missing").unwrap(),
                    RequestKind::Other
                )
                .is_err()
        );
        assert!(
            document
                .resource(&document.url, RequestKind::Document)
                .is_ok()
        );
    }

    #[test]
    fn scripts_and_non_http_schemes_remain_denied() {
        let settings = SecuritySettings {
            javascript: false,
            ..SecuritySettings::for_profile(SecurityProfile::Strict)
        };
        let document =
            OfflineDocument::new("https://fixture.test/", "".into(), vec![], &settings).unwrap();
        assert!(
            document
                .resource(&document.url, RequestKind::Script)
                .is_err()
        );
        assert!(OfflineDocument::new("file:///etc/passwd", "".into(), vec![], &settings).is_err());
        assert!(
            OfflineDocument::new("http://fixture.test/", "".into(), vec![], &settings).is_err()
        );
    }
    #[test]
    fn locked_down_can_open_only_the_trusted_local_document() {
        let settings =
            SecuritySettings::for_profile(genez_domain::security::SecurityProfile::LockedDown);
        let document = OfflineDocument::new_with_local(
            "https://genez.local/welcome",
            "<p>offline</p>".into(),
            vec![],
            &settings,
            true,
        )
        .unwrap();
        assert!(
            document
                .resource(&document.url, RequestKind::Document)
                .is_ok()
        );
        assert!(!document.javascript);
        for target in ["https://genez.local/other", "https://example.com/"] {
            assert!(
                !document
                    .decision(&Url::parse(target).unwrap(), RequestKind::Document)
                    .allowed
            );
        }
        assert!(
            !document
                .decision(&document.url, RequestKind::Script)
                .allowed
        );
        assert!(
            OfflineDocument::new_with_local(
                "https://other.test/welcome",
                String::new(),
                vec![],
                &settings,
                true
            )
            .is_err()
        );
        let contradictory = SecuritySettings {
            javascript: true,
            ..settings
        };
        assert!(
            !OfflineDocument::new_with_local(
                "https://genez.local/welcome",
                String::new(),
                vec![],
                &contradictory,
                true
            )
            .unwrap()
            .javascript
        );
    }
}
