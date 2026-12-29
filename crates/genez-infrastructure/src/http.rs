use genez_application::{
    BytesResponse, DocumentResponse, FetchRequest, FetchResponse, HttpReadMethod, NetworkPort,
    ResourceRequestOptions,
};
use reqwest::{
    blocking::Client,
    header::{ACCEPT, ACCEPT_LANGUAGE, COOKIE, USER_AGENT},
    redirect::Policy,
};
use std::{io::Read, sync::atomic::Ordering, time::Duration};

use crate::web_encoding::decode_text_response;

pub const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const MAX_HEADERS: usize = 128;
const MAX_HEADER_BYTES: usize = 64 * 1024;

/// Reused connection pool; all redirects/cookies are explicitly controlled upstream.
pub struct HttpTransport {
    client: Client,
    routes: std::sync::Mutex<Vec<(std::sync::Arc<genez_domain::network::Route>, i32, Client)>>,
}

impl HttpTransport {
    pub fn new() -> Result<Self, String> {
        let client = Self::builder()
            .dns_resolver(std::sync::Arc::new(crate::routes::PublicDns))
            .build()
            .map_err(|_| "Impossible d’initialiser le client HTTPS.")?;
        Ok(Self {
            client,
            routes: Default::default(),
        })
    }
    /// Files must remain byte-identical across partial requests.
    pub(crate) fn file_client(
        settings: &genez_domain::security::SecuritySettings,
    ) -> Result<Client, String> {
        let builder = Self::builder().no_gzip().no_brotli().no_deflate().no_zstd();
        let builder = match &settings.route {
            Some(route) => {
                let index =
                    crate::routes::interface_index(route).map_err(|_| "Interface VPN inactive.")?;
                crate::routes::apply(builder, route, index)?
            }
            None => builder.dns_resolver(std::sync::Arc::new(crate::routes::PublicDns)),
        };
        builder
            .build()
            .map_err(|_| "Téléchargements indisponibles.".into())
    }
    fn builder() -> reqwest::blocking::ClientBuilder {
        Client::builder()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(12))
            .connect_timeout(Duration::from_secs(5))
            .pool_idle_timeout(Duration::from_secs(30))
            .pool_max_idle_per_host(4)
            .gzip(true)
            .brotli(true)
            .deflate(true)
            .https_only(false) // HTTPS policy is checked again below for every target.
            .no_proxy() // No implicit environment proxy or credentials.
    }
    fn client_for(
        &self,
        settings: &genez_domain::security::SecuritySettings,
    ) -> Result<Client, String> {
        let Some(route) = &settings.route else {
            return Ok(self.client.clone());
        };
        let index = crate::routes::interface_index(route).map_err(|_| "Interface VPN inactive.")?;
        let mut routes = self
            .routes
            .lock()
            .map_err(|_| "Routes réseau indisponibles.")?;
        if let Some((_, _, client)) = routes.iter().find(|(r, i, _)| r == route && *i == index) {
            return Ok(client.clone());
        }
        let client = crate::routes::apply(Self::builder(), route, index)?
            .build()
            .map_err(|_| "Initialisation de la route impossible.")?;
        routes.retain(|(r, _, _)| r.id != route.id);
        if routes.len() >= 32 {
            routes.remove(0);
        }
        routes.push((route.clone(), index, client.clone()));
        Ok(client)
    }
}

impl NetworkPort for HttpTransport {
    fn admit_navigation(&self) -> Result<(), String> {
        crate::worker_launcher::require_navigation()
    }
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, String> {
        let response = self.fetch_bytes(request)?;
        decode_text_response(&response, MAX_RESPONSE_BYTES)
    }

    fn fetch_document(&self, request: &FetchRequest) -> Result<DocumentResponse, String> {
        document_response(self.fetch_bytes(request)?)
    }

    fn fetch_bytes(&self, request: &FetchRequest) -> Result<BytesResponse, String> {
        self.fetch_resource(request, &ResourceRequestOptions::default())
    }

    fn fetch_resource(
        &self,
        request: &FetchRequest,
        options: &ResourceRequestOptions,
    ) -> Result<BytesResponse, String> {
        self.admit_navigation()?;
        request.settings.validate()?;
        validate_resource_options(options)?;
        if request.cancelled.load(Ordering::Acquire) {
            return Err("Navigation arrêtée.".into());
        }
        if !matches!(request.url.scheme(), "http" | "https")
            || !request.url.username().is_empty()
            || request.url.password().is_some()
            || (request.settings.https_only && request.url.scheme() != "https")
        {
            return Err("Adresse refusée par la politique réseau.".into());
        }
        let method = match options.method {
            HttpReadMethod::Get => reqwest::Method::GET,
            HttpReadMethod::Head => reqwest::Method::HEAD,
            HttpReadMethod::Options => reqwest::Method::OPTIONS,
        };
        let mut builder = self
            .client_for(&request.settings)?
            .request(method, request.url.clone())
            .header(USER_AGENT, &request.settings.user_agent)
            .header(ACCEPT_LANGUAGE, request.settings.identity.accept_language());
        if !options
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("accept"))
        {
            builder = builder.header(ACCEPT,"text/html,application/xhtml+xml,text/plain,text/css,application/javascript,text/javascript,image/png,image/jpeg,image/webp,image/gif;q=0.9");
        }
        for (name, value) in &options.headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        if request.settings.send_dnt {
            builder = builder.header("DNT", "1");
        }
        if request.settings.send_gpc {
            builder = builder.header("Sec-GPC", "1");
        }
        if let Some(cookie) = &request.cookie_header {
            builder = builder.header(COOKIE, cookie);
        }
        // No Referer, authorization, client hints, speculative or background requests.
        self.admit_navigation()?;
        if let Some(deadline) = options.deadline {
            let time_left = deadline.saturating_duration_since(std::time::Instant::now());
            if time_left.is_zero() {
                return Err("Délai réseau dépassé.".into());
            }
            builder = builder.timeout(time_left.min(Duration::from_secs(12)));
        }
        let mut response = builder.send().map_err(|error| -> String {
            if error.is_timeout() {
                "Délai réseau dépassé.".into()
            } else if error.is_connect() {
                "Connexion impossible (DNS, TLS ou réseau).".into()
            } else {
                "La requête réseau a échoué.".into()
            }
        })?;
        let status = response.status().as_u16();
        let mut headers = Vec::new();
        let mut header_bytes = 0;
        for (key, value) in response.headers() {
            let Ok(value) = value.to_str() else {
                continue;
            };
            header_bytes += key.as_str().len() + value.len();
            if headers.len() == MAX_HEADERS || header_bytes > MAX_HEADER_BYTES {
                return Err("En-têtes de réponse trop volumineux.".into());
            }
            headers.push((key.as_str().to_string(), value.to_string()));
        }
        if options.method == HttpReadMethod::Head {
            return Ok(BytesResponse {
                status,
                headers,
                body: Vec::new(),
                bytes: 0,
            });
        }
        // reqwest removes Content-Encoding/Length for supported decompression.
        // Never mistake an unsupported or stacked compressed stream for HTML.
        if headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("content-encoding")
                && !value.trim().eq_ignore_ascii_case("identity")
        }) {
            return Err("Compression de réponse non prise en charge.".into());
        }
        if response
            .content_length()
            .is_some_and(|bytes| bytes > MAX_RESPONSE_BYTES as u64)
        {
            return Err("Réponse supérieure à 2 Mio refusée.".into());
        }
        let bytes = read_response_body(&mut response, &request.cancelled)?;
        // This counts decompressed payload bytes, before optional text decoding;
        // it is not a compressed transfer or HTTP framing byte count.
        let size = bytes.len() as u64;
        Ok(BytesResponse {
            status,
            headers,
            body: bytes,
            bytes: size,
        })
    }
}

fn document_response(original: BytesResponse) -> Result<DocumentResponse, String> {
    // The navigation use case needs only status/headers for a redirect. Its
    // bounded payload must not fail text transcoding before Location is read.
    if matches!(original.status, 301 | 302 | 303 | 307 | 308) {
        return Ok(DocumentResponse {
            response: FetchResponse {
                status: original.status,
                headers: original.headers,
                body: String::new(),
                bytes: original.bytes,
            },
            original: None,
        });
    }
    let response = decode_text_response(&original, MAX_RESPONSE_BYTES)?;
    Ok(DocumentResponse {
        response,
        original: Some(original),
    })
}

fn read_response_body(
    response: &mut impl Read,
    cancelled: &std::sync::atomic::AtomicBool,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err("Navigation arrêtée.".into());
        }
        let read = response
            .read(&mut chunk)
            .map_err(|_| "Lecture ou décompression de la réponse interrompue.".to_string())?;
        if read == 0 {
            return Ok(bytes);
        }
        if bytes.len() + read > MAX_RESPONSE_BYTES {
            return Err("Réponse décompressée supérieure à 2 Mio refusée.".into());
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
}

pub(crate) fn validate_resource_options(options: &ResourceRequestOptions) -> Result<(), String> {
    if options.headers.len() > 64
        || options
            .headers
            .iter()
            .map(|(k, v)| k.len().saturating_add(v.len()))
            .sum::<usize>()
            > 16 * 1024
    {
        return Err("En-têtes de requête trop volumineux.".into());
    }
    for (name, value) in &options.headers {
        let name = name.to_ascii_lowercase();
        if !permitted_header(&name)
            || name.len() > 128
            || value.len() > 8_192
            || reqwest::header::HeaderName::from_bytes(name.as_bytes()).is_err()
            || reqwest::header::HeaderValue::from_str(value).is_err()
        {
            return Err("En-tête de ressource non autorisé ou invalide.".into());
        }
    }
    let header = |name: &str| {
        options
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
            .collect::<Vec<_>>()
    };
    for name in [
        "origin",
        "access-control-request-method",
        "access-control-request-headers",
        "content-type",
    ] {
        if header(name).len() > 1 {
            return Err("En-tête de contrôle de requête dupliqué.".into());
        }
    }
    if options.method == HttpReadMethod::Options {
        if header("origin").len() != 1
            || !matches!(
                header("access-control-request-method").first().copied(),
                Some("GET" | "HEAD")
            )
        {
            return Err("Seuls les précontrôles CORS pour GET et HEAD sont autorisés.".into());
        }
    } else if !header("access-control-request-method").is_empty()
        || !header("access-control-request-headers").is_empty()
    {
        return Err("Les en-têtes de précontrôle exigent une requête OPTIONS.".into());
    }
    Ok(())
}

pub(crate) fn permitted_header(name: &str) -> bool {
    matches!(
        name,
        "accept"
            | "origin"
            | "content-type"
            | "access-control-request-method"
            | "access-control-request-headers"
    ) || (name.starts_with("x-")
        && !matches!(
            name,
            "x-http-method"
                | "x-http-method-override"
                | "x-method-override"
                | "x-forwarded-for"
                | "x-forwarded-host"
                | "x-forwarded-proto"
                | "x-real-ip"
                | "x-api-key"
                | "x-auth-token"
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, sync::atomic::AtomicBool};

    #[test]
    fn redirect_document_skips_unused_text_expansion_but_keeps_navigation_headers() {
        let source_size = MAX_RESPONSE_BYTES / 2;
        let response = |status| BytesResponse {
            status,
            headers: vec![
                ("location".into(), "/final".into()),
                (
                    "content-type".into(),
                    "text/html; charset=windows-1252".into(),
                ),
                ("content-security-policy".into(), "script-src 'none'".into()),
            ],
            // Each byte becomes a three-byte euro sign; decoding would exceed
            // the text budget even though the received body is within budget.
            body: vec![0x80; source_size],
            bytes: source_size as u64,
        };
        for status in [301, 302, 303, 307, 308] {
            let document = document_response(response(status)).unwrap();
            assert_eq!(document.response.status, status);
            assert_eq!(document.response.bytes, source_size as u64);
            assert!(document.response.body.is_empty());
            assert_eq!(document.response.header("location"), Some("/final"));
            assert_eq!(
                document.response.header("content-security-policy"),
                Some("script-src 'none'")
            );
            assert!(document.original.is_none());
        }
        assert!(document_response(response(200)).is_err());
    }

    #[test]
    fn decoded_compressed_responses_obey_the_same_streaming_budget() {
        let content = b"<meta charset=windows-1252><p>caf\xe9</p>";
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip.write_all(content).unwrap();
        let gzip = gzip.finish().unwrap();
        let mut deflate = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        deflate.write_all(content).unwrap();
        let deflate = deflate.finish().unwrap();
        let mut brotli = Vec::new();
        {
            let mut writer = brotli::CompressorWriter::new(&mut brotli, 4096, 4, 20);
            writer.write_all(content).unwrap();
        }
        let cancelled = AtomicBool::new(false);
        for mut reader in [
            Box::new(flate2::read::GzDecoder::new(gzip.as_slice())) as Box<dyn Read>,
            Box::new(flate2::read::ZlibDecoder::new(deflate.as_slice())),
            Box::new(brotli::Decompressor::new(brotli.as_slice(), 4096)),
        ] {
            assert_eq!(
                read_response_body(&mut reader, &cancelled).unwrap(),
                content
            );
        }
        let bomb = vec![b'x'; MAX_RESPONSE_BYTES + 1];
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip.write_all(&bomb).unwrap();
        let gzip = gzip.finish().unwrap();
        assert!(gzip.len() < 16 * 1024);
        assert!(read_response_body(
            &mut flate2::read::GzDecoder::new(gzip.as_slice()),
            &cancelled
        )
        .is_err());
        assert!(read_response_body(&mut content.as_slice(), &AtomicBool::new(true)).is_err());
        assert!(read_response_body(
            &mut flate2::read::GzDecoder::new(b"invalid gzip".as_slice()),
            &cancelled
        )
        .is_err());
    }

    #[test]
    fn validates_bodyless_preflight_and_refuses_credentials_and_injection() {
        let valid = ResourceRequestOptions {
            deadline: None,
            method: HttpReadMethod::Options,
            headers: vec![
                ("Origin".into(), "https://site.test".into()),
                ("Access-Control-Request-Method".into(), "GET".into()),
                (
                    "Access-Control-Request-Headers".into(),
                    "content-type,x-genez-test".into(),
                ),
            ],
        };
        assert!(validate_resource_options(&valid).is_ok());
        for (name, value) in [
            ("Cookie", "secret"),
            ("Authorization", "secret"),
            ("Referer", "https://private.test/"),
            ("X-HTTP-Method-Override", "POST"),
            ("X-Genez-Test", "a\r\nCookie: secret"),
        ] {
            assert!(validate_resource_options(&ResourceRequestOptions {
                deadline: None,
                method: HttpReadMethod::Get,
                headers: vec![(name.into(), value.into())]
            })
            .is_err());
        }
        let mut forbidden = valid.clone();
        forbidden.headers[1].1 = "POST".into();
        assert!(validate_resource_options(&forbidden).is_err());
        let mut duplicated = valid;
        duplicated
            .headers
            .push(("origin".into(), "https://different.test".into()));
        assert!(validate_resource_options(&duplicated).is_err());
    }
}
