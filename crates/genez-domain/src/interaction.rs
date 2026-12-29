//! Native controls use bounded messages, never executable page snippets.
use crate::network::Secret;
use serde::{Deserialize, Serialize};
use url::Url;

/// Shared disk and IPC contract for a decoded, straight-alpha site icon.
pub const FAVICON_SIDE: usize = 32;
pub const FAVICON_BYTES: usize = FAVICON_SIDE * FAVICON_SIDE * 4;
pub const FAVICON_BASE64_LEN: usize = FAVICON_BYTES.div_ceil(3) * 4;

/// Root-only scrollbar metrics. Both ratios are independent of zoom and DPI.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootScroll {
    /// Offset divided by maximum scroll distance.
    pub position: f32,
    /// Fraction of the document covered by the viewport.
    pub visible: f32,
}

impl RootScroll {
    pub fn valid(self) -> bool {
        (0.0..=1.0).contains(&self.position) && self.visible > 0.0 && self.visible < 1.0
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Composition {
    Start,
    Update,
    End,
    Dismiss,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Find {
        request: u64,
        index: usize,
        query: String,
    },
    Zoom {
        percent: u16,
    },
    Copy {
        request: u64,
        cut: bool,
    },
    Ime {
        phase: Composition,
        text: String,
    },
    Choose {
        request: u64,
        selection: Option<usize>,
    },
    Authenticate {
        request: u64,
        credentials: Option<(Secret, Secret)>,
    },
}

impl Action {
    pub fn valid(&self) -> bool {
        match self {
            Self::Find { index, query, .. } => *index < 10000 && query.len() <= 512,
            Self::Zoom { percent } => (50..=300).contains(percent),
            Self::Ime { text, .. } => text.len() <= 4096,
            Self::Authenticate {
                credentials: Some((user, password)),
                ..
            } => {
                user.0.len() <= 512
                    && password.0.len() <= 4096
                    && !user.0.contains([':', '\n', '\r'])
            }
            _ => true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Notice {
    Found {
        request: u64,
        count: usize,
    },
    Clipboard {
        request: u64,
        text: String,
    },
    Link {
        url: Option<String>,
    },
    Context {
        link: Option<String>,
        image: Option<String>,
    },
    Select {
        request: u64,
        options: Vec<(usize, String)>,
        selected: Option<usize>,
    },
    Authentication {
        request: u64,
        origin: String,
    },
}

pub fn web_origin(value: &str) -> Option<String> {
    if !web_link(value) {
        return None;
    }
    Some(Url::parse(value).ok()?.origin().ascii_serialization())
}

pub fn web_link(value: &str) -> bool {
    value.len() <= 8192
        && !value.chars().any(char::is_control)
        && Url::parse(value).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none()
                && url.has_host()
        })
}

impl Notice {
    pub fn valid(&self) -> bool {
        let web = |url: &Option<String>| url.as_deref().is_none_or(web_link);
        match self {
            Self::Found { count, .. } => *count <= 10000,
            Self::Clipboard { text, .. } => text.len() <= 65536,
            Self::Link { url } => web(url),
            Self::Context { link, image } => web(link) && web(image),
            Self::Select { options, .. } => {
                !options.is_empty()
                    && options.len() <= 512
                    && options.iter().all(|(_, label)| label.len() <= 512)
            }
            Self::Authentication { origin, .. } => {
                web_link(origin)
                    && Url::parse(origin).is_ok_and(|url| {
                        url.scheme() == "https" && url.origin().ascii_serialization() == *origin
                    })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_controls_reject_untrusted_links_and_excessive_messages() {
        assert!(!web_link("javascript:alert()"));
        assert!(!web_link("https://a:b@genez.test"));
        assert!(web_link("https://genez.test/path"));
        assert!(!Notice::Authentication {
            request: 1,
            origin: "https://site.test/path".into()
        }
        .valid());
        assert!(!Action::Find {
            request: 1,
            index: 0,
            query: "x".repeat(513)
        }
        .valid());
        assert!(!Action::Zoom { percent: 301 }.valid());
    }
}
