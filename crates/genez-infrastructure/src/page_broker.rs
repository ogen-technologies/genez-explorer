//! The renderer has no socket access. Every subresource crosses this bounded
//! broker and is checked against an immutable policy at every redirect hop.
use base64::{engine::general_purpose::STANDARD, Engine};
use genez_application::{
    FetchRequest, HttpReadMethod, NetworkPort, PageOpen, ResourceRequestOptions, SessionKey,
};
use genez_domain::{
    analysis::{redacted_resource, AnalysisEvent, AnalysisStore, EventKind, EventOutcome},
    security::{CompiledSecurityPolicy, RequestKind, SecuritySettings},
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use url::Url;

const MAX_RESOURCE_BYTES: usize = 2 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 8 * 1024 * 1024;
const MAX_REQUESTS: usize = 128;
const WINDOW_REQUESTS: usize = 64;

#[derive(Debug, Deserialize)]
pub(crate) struct ResourceRequest {
    pub tab: u64,
    pub request: u64,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    pub url: String,
    pub kind: String,
    pub method: String,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
}

fn default_timeout_ms() -> u64 {
    genez_worker::BROKER_DEADLINE.as_millis() as u64
}

pub(crate) struct BrokerReply {
    pub response: Value,
    pub audits: Vec<AnalysisEvent>,
}

struct FetchedResource {
    url: Url,
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

pub(crate) struct Broker {
    key: SessionKey,
    top: Url,
    settings: SecuritySettings,
    policy: CompiledSecurityPolicy,
    local: bool,
    cancelled: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    network: Arc<dyn NetworkPort>,
    budget: Mutex<Budget>,
}

#[derive(Default)]
struct Budget {
    requests: usize,
    bytes: usize,
    recent: VecDeque<Instant>,
}

impl Broker {
    pub fn new(
        open: &PageOpen,
        network: Arc<dyn NetworkPort>,
        stop: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        Ok(Self {
            key: open.key,
            top: open.url.clone(),
            settings: open.settings.clone(),
            policy: open.settings.compile()?,
            local: open.local,
            cancelled: open.cancelled.clone(),
            stop,
            network,
            budget: Mutex::default(),
        })
    }

    #[cfg(test)]
    fn fetch(&self, request: ResourceRequest) -> BrokerReply {
        self.fetch_until(request, Instant::now() + genez_worker::BROKER_DEADLINE)
    }

    pub fn fetch_until(&self, request: ResourceRequest, deadline: Instant) -> BrokerReply {
        let mut audits = Vec::new();
        let result = self.fetch_inner(&request, deadline, &mut audits);
        let response = match result {
            Ok(FetchedResource {
                url,
                status,
                headers,
                body,
            }) => json!({
                "id": 0, "command": "resource_response", "tab": request.tab,
                "request": request.request, "status": status, "url": url.as_str(),
                "headers": headers, "body_base64": STANDARD.encode(body), "error": null,
            }),
            Err(reason) => {
                audits.push(audit(
                    self.key,
                    &request.url,
                    EventKind::Security,
                    EventOutcome::Blocked,
                    reason,
                    0,
                ));
                refused(&request, reason)
            }
        };
        BrokerReply { response, audits }
    }

    fn fetch_inner(
        &self,
        request: &ResourceRequest,
        deadline: Instant,
        audits: &mut Vec<AnalysisEvent>,
    ) -> Result<FetchedResource, &'static str> {
        if request.tab != self.key.tab || request.url.len() > 8_192 || request.kind.len() > 64 {
            return Err("Requête du moteur invalide.");
        }
        let font = request.kind.eq_ignore_ascii_case("font");
        let kind = match request.kind.to_ascii_lowercase().as_str() {
            "style" | "stylesheet" => RequestKind::Stylesheet,
            "script" => RequestKind::Script,
            "image" => RequestKind::Image,
            "font" => RequestKind::Other,
            "" | "none" | "empty" | "fetch" | "xhr" => RequestKind::Fetch,
            _ => {
                return Err(
                    "Cette catégorie de ressources est désactivée (cadres, workers et médias).",
                )
            }
        };
        let method =
            match request.method.as_str() {
                "GET" => HttpReadMethod::Get,
                "HEAD" if kind == RequestKind::Fetch => HttpReadMethod::Head,
                "OPTIONS" if kind == RequestKind::Fetch => HttpReadMethod::Options,
                _ => return Err(
                    "Seules les lectures GET/HEAD et leurs précontrôles OPTIONS sont autorisés.",
                ),
            };
        let options = ResourceRequestOptions {
            deadline: Some(deadline),
            method,
            headers: forwarded_headers(&request.headers)?,
        };
        crate::http::validate_resource_options(&options)
            .map_err(|_| "En-têtes de requête ou précontrôle refusés.")?;
        if self.local {
            return Err("La page locale ne peut déclencher aucun accès réseau.");
        }
        let target = Url::parse(&request.url).map_err(|_| "Adresse de ressource invalide.")?;
        if self.cancelled.load(Ordering::Acquire) || self.stop.load(Ordering::Acquire) {
            return Err("Page arrêtée.");
        }
        if !self.policy.evaluate(&self.top, &target, kind).allowed {
            return Err("Ressource refusée par la politique de sécurité.");
        }
        {
            // Reserve a hop atomically. Never hold the budget across blocking I/O.
            let mut budget = self
                .budget
                .lock()
                .map_err(|_| "Budget réseau indisponible.")?;
            let now = Instant::now();
            if now >= deadline {
                return Err("Délai de la ressource dépassé.");
            }
            while budget
                .recent
                .front()
                .is_some_and(|at| now.duration_since(*at) >= Duration::from_secs(30))
            {
                budget.recent.pop_front();
            }
            if budget.requests >= MAX_REQUESTS
                || budget.recent.len() >= WINDOW_REQUESTS
                || budget.bytes >= MAX_TOTAL_BYTES
            {
                return Err(
                    "Budget réseau de la page épuisé (128 sauts, 64 par 30 secondes, 8 Mio).",
                );
            }
            budget.requests += 1;
            budget.recent.push_back(now);
        }
        let response = self
            .network
            .fetch_resource(
                &FetchRequest {
                    url: target.clone(),
                    settings: self.settings.clone(),
                    cookie_header: None,
                    cancelled: self.stop.clone(),
                },
                &options,
            )
            .map_err(|_| {
                if Instant::now() >= deadline {
                    "Délai de la ressource dépassé."
                } else {
                    "Échec du téléchargement de la ressource."
                }
            })?;
        if self.stop.load(Ordering::Acquire) || self.cancelled.load(Ordering::Acquire) {
            return Err("Page arrêtée.");
        }
        if Instant::now() >= deadline {
            return Err("Délai de la ressource dépassé.");
        }
        if !(200..=599).contains(&response.status) {
            return Err("Statut HTTP de réponse invalide.");
        }
        if response.headers.len() > 128
            || response
                .headers
                .iter()
                .map(|(k, v)| k.len().saturating_add(v.len()))
                .sum::<usize>()
                > 64 * 1024
        {
            return Err("En-têtes de réponse trop volumineux.");
        }
        for (name, _) in &response.headers {
            if name.eq_ignore_ascii_case("set-cookie") {
                audits.push(audit(
                    self.key,
                    target.as_str(),
                    EventKind::Cookie,
                    EventOutcome::Blocked,
                    "Cookie de sous-ressource refusé ; valeur exclue.",
                    0,
                ));
            }
        }
        {
            // Each worker holds at most 2 MiB. Charge decoded bytes under the
            // same page lock before any response is encoded or forwarded.
            let mut budget = self
                .budget
                .lock()
                .map_err(|_| "Budget réseau indisponible.")?;
            if response.body.len() > MAX_RESOURCE_BYTES
                || budget.bytes.saturating_add(response.body.len()) > MAX_TOTAL_BYTES
            {
                return Err("Ressource trop volumineuse ou budget de 8 Mio dépassé.");
            }
            budget.bytes += response.body.len();
        }
        audits.push(audit(
            self.key,
            target.as_str(),
            EventKind::Request,
            if response.status >= 400 {
                EventOutcome::Failed
            } else {
                EventOutcome::Allowed
            },
            "Un saut HTTP contrôlé ; redirections et CORS vérifiés par le moteur ; cookies exclus.",
            response.body.len() as u64,
        ));
        let mime = response
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| {
                v.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase()
            })
            .unwrap_or_default();
        // Fetch/XHR receives arbitrary MIME and real error bodies. Typed page
        // assets retain strict MIME validation for successful body responses.
        let valid_mime = kind == RequestKind::Fetch
            || method != HttpReadMethod::Get
            || !(200..300).contains(&response.status)
            || match kind {
                RequestKind::Stylesheet => mime == "text/css",
                RequestKind::Script => matches!(
                    mime.as_str(),
                    "text/javascript"
                        | "application/javascript"
                        | "application/ecmascript"
                        | "text/ecmascript"
                ),
                RequestKind::Image => matches!(
                    mime.as_str(),
                    "image/png"
                        | "image/jpeg"
                        | "image/gif"
                        | "image/webp"
                        | "image/svg+xml"
                        | "image/avif"
                        | "image/x-icon"
                        | "image/vnd.microsoft.icon"
                ),
                RequestKind::Other if font => matches!(
                    mime.as_str(),
                    "font/woff"
                        | "font/woff2"
                        | "font/ttf"
                        | "font/otf"
                        | "application/font-woff"
                        | "application/vnd.ms-fontobject"
                ),
                _ => false,
            };
        if !valid_mime {
            return Err("Type MIME de ressource refusé ; aucune détection implicite.");
        }
        let headers = response
            .headers
            .into_iter()
            .filter(|(name, value)| {
                !matches!(
                    name.to_ascii_lowercase().as_str(),
                    "set-cookie"
                        | "set-cookie2"
                        | "clear-site-data"
                        | "alt-svc"
                        | "report-to"
                        | "reporting-endpoints"
                        | "www-authenticate"
                        | "proxy-authenticate"
                ) && !name.bytes().any(|b| b.is_ascii_control())
                    && !value.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0))
            })
            .collect();
        let body = if method == HttpReadMethod::Head {
            Vec::new()
        } else {
            response.body
        };
        // Return precisely one hop. Native Servo owns redirect modes, Origin
        // tainting, preflight and CORS checks before requesting another hop.
        Ok(FetchedResource {
            url: target,
            status: response.status,
            headers,
            body,
        })
    }
}

fn forwarded_headers(source: &[(String, String)]) -> Result<Vec<(String, String)>, &'static str> {
    if source.len() > 64
        || source
            .iter()
            .map(|(k, v)| k.len().saturating_add(v.len()))
            .sum::<usize>()
            > 16 * 1024
    {
        return Err("En-têtes de requête trop volumineux.");
    }
    let mut headers = Vec::new();
    for (name, value) in source {
        let name = name.to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "authorization" | "proxy-authorization" | "cookie" | "cookie2"
        ) {
            return Err("Les identifiants et cookies ne peuvent pas traverser le courtier réseau.");
        }
        if crate::http::permitted_header(&name) {
            headers.push((name, value.clone()));
        } else if matches!(
            name.as_str(),
            "user-agent"
                | "referer"
                | "host"
                | "connection"
                | "accept-encoding"
                | "accept-language"
                | "accept-charset"
                | "cache-control"
                | "pragma"
                | "content-length"
                | "range"
                | "dnt"
                | "sec-gpc"
        ) || name.starts_with("sec-")
        {
            // Engine-generated transport/fingerprint fields are rebuilt from
            // the trusted profile; they never carry page credentials.
            continue;
        } else {
            return Err("En-tête de requête non autorisé ; aucun changement silencieux de la requête applicative.");
        }
    }
    if let Some((_, names)) = headers
        .iter()
        .find(|(k, _)| k == "access-control-request-headers")
    {
        for name in names.split(',').map(str::trim) {
            if !crate::http::permitted_header(&name.to_ascii_lowercase())
                || matches!(
                    name.to_ascii_lowercase().as_str(),
                    "origin" | "access-control-request-method" | "access-control-request-headers"
                )
            {
                return Err("Le précontrôle demande un en-tête non autorisé.");
            }
        }
    }
    Ok(headers)
}

pub(crate) fn refused(request: &ResourceRequest, reason: &str) -> Value {
    json!({"id":0,"command":"resource_response","tab":request.tab,"request":request.request,
        "status":403,"url":request.url,"headers":[],"body_base64":"","error":reason})
}

pub(crate) fn audit(
    key: SessionKey,
    resource: &str,
    kind: EventKind,
    outcome: EventOutcome,
    detail: &str,
    bytes: u64,
) -> AnalysisEvent {
    // Apply field budgets before the presentation queue, not only when the
    // GUI later drains events into AnalysisStore. Refused page-created URLs
    // can otherwise retain megabytes each while the GUI is paused.
    let (domain, resource) = if resource.len() > 8_192 {
        (String::new(), "[URL trop longue masquée]".into())
    } else {
        (
            Url::parse(resource)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_default(),
            redacted_resource(resource),
        )
    };
    AnalysisEvent {
        sequence: 0,
        tab_id: key.tab,
        domain: bounded(&domain, AnalysisStore::MAX_DOMAIN_BYTES),
        kind,
        outcome,
        resource: bounded(&resource, AnalysisStore::MAX_RESOURCE_BYTES),
        detail: bounded(detail, AnalysisStore::MAX_DETAIL_BYTES),
        bytes,
    }
}

fn bounded(value: &str, maximum: usize) -> String {
    let mut end = value.len().min(maximum);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use genez_application::{BytesResponse, FetchResponse};
    use std::sync::Mutex;

    struct Network {
        replies: Mutex<VecDeque<BytesResponse>>,
        urls: Mutex<Vec<String>>,
        options: Mutex<Vec<ResourceRequestOptions>>,
    }
    impl NetworkPort for Network {
        fn fetch(&self, _: &FetchRequest) -> Result<FetchResponse, String> {
            panic!("Binary broker must not use the UTF-8 adapter")
        }
        fn fetch_bytes(&self, request: &FetchRequest) -> Result<BytesResponse, String> {
            assert!(request.cookie_header.is_none());
            self.urls.lock().unwrap().push(request.url.to_string());
            self.replies
                .lock()
                .unwrap()
                .pop_front()
                .ok_or("No fixture response".into())
        }
        fn fetch_resource(
            &self,
            request: &FetchRequest,
            options: &ResourceRequestOptions,
        ) -> Result<BytesResponse, String> {
            self.options.lock().unwrap().push(options.clone());
            self.fetch_bytes(request)
        }
    }
    fn response(status: u16, headers: &[(&str, &str)], body: &[u8]) -> BytesResponse {
        BytesResponse {
            status,
            headers: headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            body: body.to_vec(),
            bytes: body.len() as u64,
        }
    }
    fn fixture(replies: Vec<BytesResponse>, local: bool) -> (Broker, Arc<Network>) {
        let network = Arc::new(Network {
            replies: Mutex::new(replies.into()),
            urls: Mutex::new(Vec::new()),
            options: Mutex::new(Vec::new()),
        });
        let open = PageOpen {
            native_navigation: false,
            original_html: None,
            key: SessionKey {
                tab: 3,
                generation: 1,
            },
            url: Url::parse("https://site.test/").unwrap(),
            html: "<p>test</p>".into(),
            headers: Vec::new(),
            settings: genez_domain::security::SecuritySettings::for_profile(
                genez_domain::security::SecurityProfile::Strict,
            ),
            width: 800,
            height: 600,
            local,
            cancelled: Arc::new(AtomicBool::new(false)),
        };
        (
            Broker::new(&open, network.clone(), Arc::new(AtomicBool::new(false))).unwrap(),
            network,
        )
    }
    fn request(url: &str, kind: &str) -> ResourceRequest {
        ResourceRequest {
            tab: 3,
            request: 7,
            timeout_ms: default_timeout_ms(),
            url: url.into(),
            kind: kind.into(),
            method: "GET".into(),
            headers: Vec::new(),
        }
    }

    #[test]
    fn expired_work_never_reaches_transport_and_concurrent_replies_share_one_budget() {
        let (broker, network) = fixture((0..4).map(|_| response(200, &[], b"ok")).collect(), false);
        let req = || request("https://site.test/data", "None");
        let expired = broker.fetch_until(req(), Instant::now());
        assert!(expired.response["error"]
            .as_str()
            .unwrap()
            .contains("Délai"));
        assert!(network.urls.lock().unwrap().is_empty());
        broker.budget.lock().unwrap().bytes = MAX_TOTAL_BYTES - 4;
        let succeeded = std::thread::scope(|scope| {
            let jobs: Vec<_> = (0..4)
                .map(|_| scope.spawn(|| broker.fetch(req())))
                .collect();
            jobs.into_iter()
                .map(|job| job.join().unwrap())
                .filter(|reply| reply.response["error"].is_null())
                .count()
        });
        assert_eq!(succeeded, 2);
        assert_eq!(broker.budget.lock().unwrap().bytes, MAX_TOTAL_BYTES);
        broker.stop.store(true, Ordering::Release);
        let count = network.urls.lock().unwrap().len();
        assert!(broker.fetch(req()).response["error"].is_string());
        assert_eq!(network.urls.lock().unwrap().len(), count);
    }

    #[test]
    fn returns_redirect_hop_before_a_second_native_request_and_redacts_cookies() {
        let (broker, network) = fixture(
            vec![
                response(302, &[("location", "/cdn/theme.css")], &[]),
                response(
                    200,
                    &[
                        ("content-type", "text/css"),
                        ("set-cookie", "session=secret"),
                    ],
                    b"body{color:green}",
                ),
            ],
            false,
        );
        let reply = broker.fetch(request(
            "https://site.test/theme.css?token=private",
            "Style",
        ));
        assert!(reply.response["error"].is_null());
        assert_eq!(reply.response["status"], 302);
        assert_eq!(
            reply.response["url"],
            "https://site.test/theme.css?token=private"
        );
        assert_eq!(network.urls.lock().unwrap().len(), 1);
        let reply = broker.fetch(request("https://site.test/cdn/theme.css", "Style"));
        assert!(reply.response["error"].is_null());
        assert_eq!(reply.response["url"], "https://site.test/cdn/theme.css");
        assert_eq!(network.urls.lock().unwrap().len(), 2);
        assert!(reply.response["headers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h[0] != "set-cookie"));
        assert!(reply
            .audits
            .iter()
            .any(|e| e.kind == EventKind::Cookie && e.outcome == EventOutcome::Blocked));
        assert!(reply
            .audits
            .iter()
            .all(|e| !e.resource.contains("private") && !e.detail.contains("secret")));
    }

    #[test]
    fn rechecks_redirect_domain_and_never_fetches_the_blocked_host() {
        let (broker, network) = fixture(
            vec![response(
                302,
                &[("location", "https://tracker.test/evil.js")],
                &[],
            )],
            false,
        );
        let reply = broker.fetch(request("https://site.test/a.js", "Script"));
        assert!(reply.response["error"].is_null());
        assert_eq!(reply.response["status"], 302);
        let reply = broker.fetch(request("https://tracker.test/evil.js", "Script"));
        assert!(reply.response["error"].is_string());
        assert_eq!(&*network.urls.lock().unwrap(), &["https://site.test/a.js"]);
    }

    #[test]
    fn refuses_local_network_api_destinations_and_mime_confusion() {
        let (local, network) = fixture(Vec::new(), true);
        assert!(local
            .fetch(request("https://site.test/a.css", "Style"))
            .response["error"]
            .is_string());
        assert!(network.urls.lock().unwrap().is_empty());
        let (broker, network) = fixture(
            vec![response(200, &[("content-type", "text/html")], b"alert(1)")],
            false,
        );
        for kind in [
            "Worker",
            "SharedWorker",
            "ServiceWorker",
            "Audio",
            "Document",
        ] {
            assert!(broker
                .fetch(request("https://site.test/private", kind))
                .response["error"]
                .is_string());
        }
        assert!(network.urls.lock().unwrap().is_empty());
        assert!(broker
            .fetch(request("https://site.test/a.js", "Script"))
            .response["error"]
            .is_string());
        assert_eq!(network.urls.lock().unwrap().len(), 1);
    }

    #[test]
    fn transports_non_utf8_images_and_fonts_without_reencoding() {
        let binary = [0, 255, 128, 137, 80, 78, 71];
        let (broker, _) = fixture(
            vec![
                response(200, &[("content-type", "image/png")], &binary),
                response(200, &[("content-type", "font/woff2")], &binary),
            ],
            false,
        );
        for kind in ["Image", "Font"] {
            let reply = broker.fetch(request("https://site.test/binary", kind));
            assert!(reply.response["error"].is_null());
            assert_eq!(
                STANDARD
                    .decode(reply.response["body_base64"].as_str().unwrap())
                    .unwrap(),
                binary
            );
        }
    }

    #[test]
    fn bounds_request_bursts_before_the_sixty_fifth_network_call() {
        let replies = (0..65)
            .map(|_| response(200, &[("content-type", "text/css")], b"p{}"))
            .collect();
        let (broker, network) = fixture(replies, false);
        for _ in 0..64 {
            assert!(broker
                .fetch(request("https://site.test/a.css", "Style"))
                .response["error"]
                .is_null());
        }
        assert!(broker
            .fetch(request("https://site.test/a.css", "Style"))
            .response["error"]
            .is_string());
        assert_eq!(network.urls.lock().unwrap().len(), 64);
    }

    #[test]
    fn fetch_preserves_error_json_cors_headers_and_head_semantics() {
        let (broker, network) = fixture(
            vec![
                response(
                    404,
                    &[
                        ("content-type", "application/json"),
                        ("access-control-allow-origin", "https://site.test"),
                    ],
                    b"{\"error\":true}",
                ),
                response(
                    200,
                    &[("content-type", "application/json")],
                    b"must not become a HEAD body",
                ),
            ],
            false,
        );
        let mut read = request("https://site.test/api", "None");
        read.headers = vec![
            ("Origin".into(), "https://site.test".into()),
            ("Accept".into(), "application/json".into()),
            ("User-Agent".into(), "engine-generated".into()),
        ];
        let reply = broker.fetch(read);
        assert!(reply.response["error"].is_null());
        assert_eq!(reply.response["status"], 404);
        assert_eq!(
            STANDARD
                .decode(reply.response["body_base64"].as_str().unwrap())
                .unwrap(),
            b"{\"error\":true}"
        );
        assert!(reply.response["headers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h[0] == "access-control-allow-origin" && h[1] == "https://site.test"));
        let options = network.options.lock().unwrap()[0].clone();
        assert_eq!(options.method, HttpReadMethod::Get);
        assert_eq!(
            options.headers,
            vec![
                ("origin".into(), "https://site.test".into()),
                ("accept".into(), "application/json".into())
            ]
        );
        let mut head = request("https://site.test/api", "None");
        head.method = "HEAD".into();
        let reply = broker.fetch(head);
        assert!(reply.response["error"].is_null());
        assert_eq!(reply.response["body_base64"], "");
    }

    #[test]
    fn preflight_forwards_origin_and_allowed_application_headers_without_credentials() {
        let (broker, network) = fixture(
            vec![response(
                204,
                &[
                    ("access-control-allow-origin", "https://site.test"),
                    ("access-control-allow-methods", "GET"),
                    ("access-control-allow-headers", "content-type,x-genez-test"),
                ],
                &[],
            )],
            false,
        );
        let mut preflight = request("https://site.test/api", "Empty");
        preflight.method = "OPTIONS".into();
        preflight.headers = vec![
            ("Origin".into(), "https://site.test".into()),
            ("Access-Control-Request-Method".into(), "GET".into()),
            (
                "Access-Control-Request-Headers".into(),
                "content-type,x-genez-test".into(),
            ),
        ];
        assert!(broker.fetch(preflight).response["error"].is_null());
        assert_eq!(
            network.options.lock().unwrap()[0].method,
            HttpReadMethod::Options
        );
        for (method, headers) in [
            ("POST", Vec::new()),
            (
                "OPTIONS",
                vec![
                    ("Origin".into(), "https://site.test".into()),
                    ("Access-Control-Request-Method".into(), "POST".into()),
                ],
            ),
            ("GET", vec![("Authorization".into(), "secret".into())]),
            ("GET", vec![("Cookie".into(), "secret".into())]),
            ("GET", vec![("Unapproved-Header".into(), "value".into())]),
        ] {
            let mut read = request("https://site.test/api", "None");
            read.method = method.into();
            read.headers = headers;
            assert!(broker.fetch(read).response["error"].is_string());
        }
        assert_eq!(network.urls.lock().unwrap().len(), 1);
    }

    #[test]
    fn fetch_origin_policy_is_checked_before_transport_and_does_not_synthesize_cors() {
        let (broker, network) = fixture(
            vec![response(
                200,
                &[("content-type", "application/json")],
                b"{}",
            )],
            false,
        );
        assert!(broker
            .fetch(request("https://other.test/api", "None"))
            .response["error"]
            .is_string());
        assert!(network.urls.lock().unwrap().is_empty());
        let reply = broker.fetch(request("https://site.test/api", "None"));
        assert!(reply.response["error"].is_null());
        assert!(!reply.response["headers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h[0] == "access-control-allow-origin"));
    }

    #[test]
    fn bounds_metadata_before_the_gui_can_drain_the_process_queue() {
        let key = SessionKey {
            tab: 1,
            generation: 1,
        };
        let event = audit(
            key,
            &format!("https://site.test/{}", "x".repeat(100_000)),
            EventKind::Security,
            EventOutcome::Blocked,
            &"🦀".repeat(1_000),
            0,
        );
        assert_eq!(event.resource, "[URL trop longue masquée]");
        assert!(event.domain.is_empty());
        assert!(event.detail.len() <= AnalysisStore::MAX_DETAIL_BYTES);
        assert!(event.detail.capacity() <= AnalysisStore::MAX_DETAIL_BYTES);
        let event = audit(
            key,
            &format!("https://site.test/{}", "x".repeat(4_000)),
            EventKind::Request,
            EventOutcome::Observed,
            "bounded",
            0,
        );
        assert!(event.resource.len() <= AnalysisStore::MAX_RESOURCE_BYTES);
        assert!(event.resource.capacity() <= AnalysisStore::MAX_RESOURCE_BYTES);
    }
}
