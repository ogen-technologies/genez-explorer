use genez_domain::security::SecuritySettings;
use genez_script::{ScriptInput, ScriptOutput};
use std::sync::{atomic::AtomicBool, Arc};
use url::Url;

/// Fetch exactly one HTTP hop. Redirects and cookies belong to the use case.
/// Implementations must cap response size, validate TLS, and use finite timeouts.
pub trait NetworkPort: Send + Sync + 'static {
    /// Checked before dispatch, including native navigations that bypass HTTP fetch.
    fn admit_navigation(&self) -> Result<(), String> {
        Ok(())
    }
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, String>;
    /// A navigation needs Unicode for inventory and, when available, the
    /// original representation for the native document parser. Keeping its
    /// charset also preserves legacy HTML form submission semantics.
    /// Existing Unicode-only adapters remain compatible without claiming to
    /// possess the original response bytes.
    fn fetch_document(&self, request: &FetchRequest) -> Result<DocumentResponse, String> {
        self.fetch(request).map(|response| DocumentResponse {
            response,
            original: None,
        })
    }
    /// Binary responses keep image/font bytes intact. Older test/adapters may
    /// supply UTF-8 only through the original method.
    fn fetch_bytes(&self, request: &FetchRequest) -> Result<BytesResponse, String> {
        self.fetch(request).map(|response| BytesResponse {
            status: response.status,
            headers: response.headers,
            body: response.body.into_bytes(),
            bytes: response.bytes,
        })
    }
    /// Fetch one resource hop. Production adapters must honor the method and
    /// validated headers. Legacy adapters retain only headerless GET support.
    fn fetch_resource(
        &self,
        request: &FetchRequest,
        options: &ResourceRequestOptions,
    ) -> Result<BytesResponse, String> {
        match options.method {
            HttpReadMethod::Get if options.headers.is_empty() => self.fetch_bytes(request),
            HttpReadMethod::Get => {
                Err("This network adapter does not support resource request headers".into())
            }
            HttpReadMethod::Head | HttpReadMethod::Options => {
                Err("This network adapter does not support HEAD or OPTIONS".into())
            }
        }
    }
}

/// Bodyless HTTP methods supported by the resource broker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HttpReadMethod {
    #[default]
    Get,
    Head,
    Options,
}

#[derive(Clone, Debug, Default)]
pub struct ResourceRequestOptions {
    /// Absolute deadline including time spent waiting for a network slot.
    pub deadline: Option<std::time::Instant>,
    pub method: HttpReadMethod,
    pub headers: Vec<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionKey {
    pub tab: u64,
    pub generation: u64,
}

/// Implementations execute untrusted ECMAScript outside the browser process.
pub trait ScriptPort: Send + Sync + 'static {
    fn execute(&self, input: &ScriptInput, cancelled: &AtomicBool) -> Result<ScriptOutput, String>;
    fn supports_sessions(&self) -> bool {
        false
    }
    fn open_session(
        &self,
        _key: SessionKey,
        input: &ScriptInput,
        cancelled: &AtomicBool,
    ) -> Result<ScriptOutput, String> {
        self.execute(input, cancelled)
    }
    fn dispatch_session(
        &self,
        _key: SessionKey,
        _selector: &str,
        _event_type: &str,
        _cancelled: &AtomicBool,
    ) -> Result<ScriptOutput, String> {
        Err("Persistent JavaScript events are not supported by this adapter".into())
    }
    fn resize_session(
        &self,
        _key: SessionKey,
        _width: f32,
        _height: f32,
        _cancelled: &AtomicBool,
    ) -> Result<ScriptOutput, String> {
        Err("Persistent JavaScript resizing is not supported by this adapter".into())
    }
    fn close_session(&self, _key: SessionKey) {}
    fn close_tab(&self, _tab: u64) {}
}

pub struct FetchRequest {
    pub url: Url,
    pub settings: SecuritySettings,
    pub cookie_header: Option<String>,
    pub cancelled: Arc<AtomicBool>,
}

#[derive(Debug)]
pub struct FetchResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// Decoded Unicode text. Adapters honor the transport/document charset;
    /// raw subresources remain available through `fetch_resource`.
    pub body: String,
    pub bytes: u64,
}

#[derive(Debug)]
pub struct DocumentResponse {
    /// Unicode inventory representation with UTF-8 metadata.
    pub response: FetchResponse,
    /// Original text encoding and headers, after HTTP content decompression.
    /// This is the same network hop, never a second request. Native parsers
    /// must receive these bytes and their matching original charset together.
    pub original: Option<BytesResponse>,
}

#[derive(Debug)]
pub struct BytesResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub bytes: u64,
}
impl BytesResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

impl FetchResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct UnicodeOnlyNetwork(AtomicUsize);

    impl NetworkPort for UnicodeOnlyNetwork {
        fn fetch(&self, _: &FetchRequest) -> Result<FetchResponse, String> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(FetchResponse {
                status: 200,
                headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
                body: "<p>café</p>".into(),
                bytes: 12,
            })
        }
    }

    #[test]
    fn legacy_document_adapter_fetches_once_without_inventing_original_bytes() {
        let network = UnicodeOnlyNetwork(AtomicUsize::new(0));
        let result = network
            .fetch_document(&FetchRequest {
                url: Url::parse("https://example.test").unwrap(),
                settings: SecuritySettings::default(),
                cookie_header: None,
                cancelled: Arc::new(AtomicBool::new(false)),
            })
            .unwrap();
        assert_eq!(network.0.load(Ordering::Relaxed), 1);
        assert_eq!(result.response.body, "<p>café</p>");
        assert!(result.original.is_none());
    }
}
