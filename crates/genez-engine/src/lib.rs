//! A deliberately inert HTML interpreter for the Genez reading surface.
//!
//! This is not a standards-complete rendering engine. It extracts typed text
//! blocks and declarations of remote resources; it never requests a resource,
//! executes JavaScript, applies CSS, submits forms or renders active HTML.

mod page;
pub use page::{BrowserEngine, DocumentSource, ExternalStylesheet, PageRequest, PageSnapshot};

use std::collections::HashSet;
use std::mem::size_of;

use scraper::{ElementRef, Html, Node};
use url::Url;

/// Reject larger input before invoking the HTML parser.
pub const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;
/// Reject documents whose parsed HTML tree exceeds this number of nodes.
pub const MAX_NODES: usize = 30_000;
/// Truncate presentation output at this number of typed blocks.
pub const MAX_BLOCKS: usize = 3_000;
/// Truncate unique HTTP(S) resource declarations at this number.
pub const MAX_RESOURCES: usize = 1_000;
pub const MAX_METADATA: usize = 64;

/// The interpreter contract contains no networking or ambient browser state.
pub trait WebEngine: Send + Sync {
    fn interpret(&self, url: &Url, html: &str) -> Result<Document, String>;

    fn interpret_with_styles(
        &self,
        url: &Url,
        html: &str,
        _styles: &[ExternalStylesheet],
    ) -> Result<Document, String> {
        self.interpret(url, html)
    }

    fn interpret_dom(
        &self,
        url: &Url,
        dom: &genez_dom::DomDocument,
        styles: &[ExternalStylesheet],
    ) -> Result<Document, String> {
        dom.validate().map_err(|error| error.to_string())?;
        self.interpret_with_styles(
            url,
            &dom.serialize_html().map_err(|error| error.to_string())?,
            styles,
        )
    }

    fn render(&self, request: PageRequest<'_>) -> Result<Document, String> {
        match request.source {
            DocumentSource::Html(html) => {
                self.interpret_with_styles(request.url, html, request.external_styles)
            }
            DocumentSource::Dom(dom) => {
                self.interpret_dom(request.url, dom, request.external_styles)
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Document {
    pub title: String,
    pub blocks: Vec<Block>,
    pub resources: Vec<Resource>,
    pub metadata: Vec<(String, String)>,
    pub warnings: Vec<String>,
    pub node_count: usize,
    /// Approximate retained size of this owned `Document`, not process RSS,
    /// JavaScript heap usage, or peak memory used temporarily while parsing.
    pub estimated_bytes: usize,
    /// Canonical DOM and CSS cascade used by the visual renderer. The legacy
    /// inert reading interpreter deliberately leaves this unset.
    pub page: Option<std::sync::Arc<PageSnapshot>>,
}

impl Document {
    /// Recompute the retained-memory estimate after application-side edits to
    /// resources, metadata or warnings.
    pub fn refresh_estimate(&mut self) {
        self.estimated_bytes = retained_bytes(self);
    }
}

/// Content is always data. No variant accepts raw HTML for rendering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Heading { level: u8, text: String },
    Paragraph(String),
    Link { text: String, url: String },
    ListItem(String),
    Preformatted(String),
    Separator,
    Image { alt: String, url: String },
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    pub url: String,
    pub kind: ResourceKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ResourceKind {
    Script,
    Stylesheet,
    Image,
    Frame,
    Media,
    Font,
    Other,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct StaticHtmlEngine;

impl StaticHtmlEngine {
    pub const fn capabilities(&self) -> &'static [&'static str] {
        &[
            "Lecture de texte HTML, titres, listes, liens et descriptions d’images",
            "Inventaire déclaratif des scripts, styles, images, médias et cadres",
            "Aucun JavaScript, CSS, worker, formulaire ou contenu embarqué actif",
            "Aucun chargement réseau implicite ; URL HTTP(S) uniquement",
        ]
    }
}

impl WebEngine for StaticHtmlEngine {
    fn interpret(&self, url: &Url, html: &str) -> Result<Document, String> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err("Le document doit avoir une URL HTTP ou HTTPS.".into());
        }
        if html.len() > MAX_HTML_BYTES {
            return Err(format!(
                "Document refusé : limite HTML de {MAX_HTML_BYTES} octets dépassée."
            ));
        }

        let parsed = Html::parse_document(html);
        let root = parsed.root_element();
        // The input limit also bounds the parser's work before this tree check.
        // Traversal below is iterative, so adversarial nesting cannot recurse
        // through our own call stack.
        // Count allocated nodes as well, including detached template fragments.
        let node_count = parsed.tree.nodes().take(MAX_NODES + 1).count();
        if node_count > MAX_NODES {
            return Err(format!(
                "Document refusé : limite de {MAX_NODES} nœuds HTML dépassée."
            ));
        }

        let mut output = Interpreter::new(url, node_count);
        for element in root.descendants().filter_map(ElementRef::wrap) {
            output.inspect_declaration(element);
        }

        // Open and close events preserve the document order without collecting
        // both parent text and child text, a common source of duplicated output.
        let mut events = vec![(false, *root)];
        while let Some((closing, node)) = events.pop() {
            match node.value() {
                Node::Text(text) if !closing => output.text.push_str(text),
                Node::Element(_) => {
                    let Some(element) = ElementRef::wrap(node) else {
                        continue;
                    };
                    let name = element.value().name();
                    if closing {
                        if changes_style(name) {
                            output.flush_text();
                            output.style = output.styles.pop().unwrap_or(TextStyle::Paragraph);
                        } else if is_boundary(name) {
                            output.flush_text();
                        }
                        continue;
                    }
                    if is_inert_subtree(name)
                        || element.attr("hidden").is_some()
                        || element.attr("aria-hidden") == Some("true")
                    {
                        continue;
                    }

                    if changes_style(name) {
                        output.flush_text();
                        let style = output.style_for(element);
                        let previous = std::mem::replace(&mut output.style, style);
                        output.styles.push(previous);
                    } else if is_boundary(name) {
                        output.flush_text();
                    }

                    match name {
                        "br" => output.text.push('\n'),
                        "hr" => output.push_block(Block::Separator),
                        "img" => output.image(element),
                        _ => {}
                    }

                    events.push((true, node));
                    let children: Vec<_> = node.children().collect();
                    events.extend(children.into_iter().rev().map(|child| (false, child)));
                }
                _ => {}
            }
        }
        output.flush_text();
        Ok(output.finish())
    }
}

#[derive(Clone, Debug)]
enum TextStyle {
    Paragraph,
    Heading(u8),
    ListItem,
    Preformatted,
    Link(String),
}

struct Interpreter<'a> {
    base: &'a Url,
    document: Document,
    text: String,
    style: TextStyle,
    styles: Vec<TextStyle>,
    resources: HashSet<(ResourceKind, String)>,
    ignored_base: bool,
    ignored_scripts: usize,
    ignored_handlers: usize,
    rejected_urls: usize,
    blocks_truncated: bool,
    resources_truncated: bool,
    metadata_truncated: bool,
}

impl<'a> Interpreter<'a> {
    fn new(base: &'a Url, node_count: usize) -> Self {
        Self {
            base,
            document: Document {
                title: base.host_str().unwrap_or("Document").to_owned(),
                node_count,
                ..Document::default()
            },
            text: String::new(),
            style: TextStyle::Paragraph,
            styles: Vec::new(),
            resources: HashSet::new(),
            ignored_base: false,
            ignored_scripts: 0,
            ignored_handlers: 0,
            rejected_urls: 0,
            blocks_truncated: false,
            resources_truncated: false,
            metadata_truncated: false,
        }
    }

    fn resolve(&mut self, value: &str) -> Option<String> {
        let value = value.trim();
        if value.is_empty() {
            return None;
        }
        match self.base.join(value) {
            Ok(url)
                if matches!(url.scheme(), "http" | "https")
                    && url.username().is_empty()
                    && url.password().is_none() =>
            {
                Some(url.into())
            }
            _ => {
                self.rejected_urls += 1;
                None
            }
        }
    }

    fn inspect_declaration(&mut self, element: ElementRef<'_>) {
        let name = element.value().name();
        self.ignored_handlers += element
            .value()
            .attrs()
            .filter(|(name, _)| name.starts_with("on"))
            .count();
        match name {
            "title" => {
                let text = normalize(&element.text().collect::<String>());
                if !text.is_empty() {
                    self.document.title = truncate_chars(&text, 512);
                }
            }
            "meta" => {
                if let Some(charset) = element.attr("charset") {
                    self.metadata("charset", charset);
                } else if let (Some(key), Some(value)) = (
                    element
                        .attr("name")
                        .or_else(|| element.attr("property"))
                        .or_else(|| element.attr("http-equiv")),
                    element.attr("content"),
                ) {
                    self.metadata(key, value);
                }
            }
            "base" => self.ignored_base |= element.attr("href").is_some(),
            "script" => {
                self.ignored_scripts += 1;
                if let Some(src) = element.attr("src") {
                    self.resource(src, ResourceKind::Script);
                }
            }
            "link" => {
                let relations: Vec<_> = element
                    .attr("rel")
                    .unwrap_or("")
                    .split_ascii_whitespace()
                    .map(str::to_ascii_lowercase)
                    .collect();
                let kind = if relations.iter().any(|rel| rel == "stylesheet") {
                    Some(ResourceKind::Stylesheet)
                } else if relations.iter().any(|rel| rel == "icon") {
                    Some(ResourceKind::Image)
                } else if relations
                    .iter()
                    .any(|rel| matches!(rel.as_str(), "preload" | "modulepreload" | "prefetch"))
                {
                    Some(match element.attr("as").unwrap_or("") {
                        "font" => ResourceKind::Font,
                        "script" => ResourceKind::Script,
                        "style" => ResourceKind::Stylesheet,
                        "image" => ResourceKind::Image,
                        "audio" | "video" | "track" => ResourceKind::Media,
                        _ => ResourceKind::Other,
                    })
                } else {
                    None
                };
                if let (Some(href), Some(kind)) = (element.attr("href"), kind) {
                    self.resource(href, kind);
                }
            }
            "img" => {
                if let Some(src) = element.attr("src") {
                    self.resource(src, ResourceKind::Image);
                }
                self.srcset(element.attr("srcset"));
            }
            "iframe" | "frame" => {
                if let Some(src) = element.attr("src") {
                    self.resource(src, ResourceKind::Frame);
                }
            }
            "video" | "audio" | "source" | "track" => {
                if let Some(src) = element.attr("src") {
                    self.resource(src, ResourceKind::Media);
                }
                if let Some(poster) = element.attr("poster") {
                    self.resource(poster, ResourceKind::Image);
                }
                self.srcset(element.attr("srcset"));
            }
            "embed" => {
                if let Some(src) = element.attr("src") {
                    self.resource(src, ResourceKind::Other);
                }
            }
            "object" => {
                if let Some(data) = element.attr("data") {
                    self.resource(data, ResourceKind::Other);
                }
            }
            _ => {}
        }
    }

    fn metadata(&mut self, key: &str, value: &str) {
        if self.document.metadata.len() >= MAX_METADATA {
            self.metadata_truncated = true;
            return;
        }
        self.document.metadata.push((
            truncate_chars(&normalize(key), 120),
            truncate_chars(&normalize(value), 2_048),
        ));
    }

    fn srcset(&mut self, srcset: Option<&str>) {
        // data: candidates can contain commas. They are ignored as a whole;
        // accepting only this conservative subset prevents false HTTP targets.
        if let Some(srcset) = srcset {
            if srcset.to_ascii_lowercase().contains("data:") {
                self.rejected_urls += 1;
                return;
            }
            for candidate in srcset.split(',') {
                if let Some(url) = candidate.split_ascii_whitespace().next() {
                    self.resource(url, ResourceKind::Image);
                }
            }
        }
    }

    fn resource(&mut self, value: &str, kind: ResourceKind) {
        let Some(url) = self.resolve(value) else {
            return;
        };
        let key = (kind, url.clone());
        if self.resources.contains(&key) {
            return;
        }
        if self.document.resources.len() >= MAX_RESOURCES {
            self.resources_truncated = true;
            return;
        }
        self.resources.insert(key);
        self.document.resources.push(Resource { url, kind });
    }

    fn style_for(&mut self, element: ElementRef<'_>) -> TextStyle {
        // HTML permits anchors around block elements. Their text must keep its
        // safe navigation target even when it contains a heading or paragraph.
        if element.value().name() != "a" && matches!(self.style, TextStyle::Link(_)) {
            return self.style.clone();
        }
        match element.value().name() {
            "h1" => TextStyle::Heading(1),
            "h2" => TextStyle::Heading(2),
            "h3" => TextStyle::Heading(3),
            "h4" => TextStyle::Heading(4),
            "h5" => TextStyle::Heading(5),
            "h6" => TextStyle::Heading(6),
            "li" => TextStyle::ListItem,
            "pre" => TextStyle::Preformatted,
            "p" if matches!(self.style, TextStyle::ListItem) => TextStyle::ListItem,
            "a" => element
                .attr("href")
                .and_then(|href| self.resolve(href))
                .map(TextStyle::Link)
                .unwrap_or_else(|| self.style.clone()),
            _ => TextStyle::Paragraph,
        }
    }

    fn flush_text(&mut self) {
        let raw = std::mem::take(&mut self.text);
        let text = if matches!(self.style, TextStyle::Preformatted) {
            raw.chars()
                .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\r' | '\t'))
                .collect::<String>()
                .trim_matches(['\n', '\r'])
                .to_owned()
        } else {
            normalize(&raw)
        };
        if text.is_empty() {
            return;
        }
        let block = match &self.style {
            TextStyle::Paragraph => Block::Paragraph(text),
            TextStyle::Heading(level) => Block::Heading {
                level: *level,
                text,
            },
            TextStyle::ListItem => Block::ListItem(text),
            TextStyle::Preformatted => Block::Preformatted(text),
            TextStyle::Link(url) => Block::Link {
                text,
                url: url.clone(),
            },
        };
        self.push_block(block);
    }

    fn image(&mut self, element: ElementRef<'_>) {
        self.flush_text();
        let alt = normalize(element.attr("alt").unwrap_or("Image"));
        if let Some(url) = element.attr("src").and_then(|src| self.resolve(src)) {
            self.push_block(Block::Image { alt, url });
        } else if !alt.is_empty() {
            self.push_block(Block::Paragraph(alt));
        }
    }

    fn push_block(&mut self, block: Block) {
        if self.document.blocks.last() == Some(&block)
            || (self.document.blocks.is_empty() && block == Block::Separator)
        {
            return;
        }
        if self.document.blocks.len() >= MAX_BLOCKS {
            self.blocks_truncated = true;
            return;
        }
        self.document.blocks.push(block);
    }

    fn finish(mut self) -> Document {
        self.document.warnings.push(
            "Lecture HTML statique : JavaScript et CSS ne sont pas exécutés ; aucune ressource externe, aucun cadre ni worker n’est chargé. Les styles CSS de visibilité ne sont pas appliqués."
                .into(),
        );
        if self.ignored_base {
            self.document.warnings.push(
                "La balise <base> est ignorée : les URL relatives utilisent l’adresse du document."
                    .into(),
            );
        }
        if self.ignored_scripts > 0 || self.ignored_handlers > 0 {
            self.document.warnings.push(format!(
                "{} script(s) et {} gestionnaire(s) d’événement déclarés, aucune exécution.",
                self.ignored_scripts, self.ignored_handlers
            ));
        }
        if self.rejected_urls > 0 {
            self.document.warnings.push(format!(
                "{} URL hors HTTP(S), malformée(s) ou contenant des identifiants ont été neutralisées.",
                self.rejected_urls
            ));
        }
        if self.blocks_truncated {
            self.document.warnings.push(format!(
                "Lecture tronquée à {MAX_BLOCKS} blocs pour limiter la mémoire."
            ));
        }
        if self.resources_truncated {
            self.document.warnings.push(format!(
                "Inventaire tronqué à {MAX_RESOURCES} ressources déclarées."
            ));
        }
        if self.metadata_truncated {
            self.document
                .warnings
                .push(format!("Inventaire tronqué à {MAX_METADATA} métadonnées."));
        }
        self.document.refresh_estimate();
        self.document
    }
}

fn normalize(value: &str) -> String {
    let mut normalized = String::new();
    let mut pending_space = false;
    for character in value.chars() {
        if character.is_whitespace() {
            pending_space = !normalized.is_empty();
        } else if !character.is_control() {
            if pending_space {
                pending_space = false;
                normalized.push(' ');
            }
            normalized.push(character);
        }
    }
    normalized
}

#[cfg(test)]
fn block_text(block: &Block) -> &str {
    match block {
        Block::Heading { text, .. } | Block::Link { text, .. } => text,
        Block::Paragraph(text) | Block::ListItem(text) | Block::Preformatted(text) => text,
        Block::Image { alt, .. } => alt,
        Block::Separator => "",
    }
}

fn truncate_chars(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

fn changes_style(name: &str) -> bool {
    matches!(
        name,
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" | "li" | "pre" | "a"
    )
}

fn is_inert_subtree(name: &str) -> bool {
    matches!(
        name,
        "head"
            | "script"
            | "style"
            | "noscript"
            | "template"
            | "iframe"
            | "frame"
            | "object"
            | "embed"
    )
}

fn is_boundary(name: &str) -> bool {
    matches!(
        name,
        "html"
            | "body"
            | "main"
            | "article"
            | "section"
            | "header"
            | "footer"
            | "nav"
            | "aside"
            | "div"
            | "ul"
            | "ol"
            | "dl"
            | "dt"
            | "dd"
            | "blockquote"
            | "table"
            | "tr"
            | "td"
            | "th"
            | "figure"
            | "figcaption"
            | "form"
            | "fieldset"
            | "details"
            | "summary"
            | "hr"
    )
}

fn retained_bytes(document: &Document) -> usize {
    let block_strings = document.blocks.iter().map(|block| match block {
        Block::Heading { text, .. }
        | Block::Paragraph(text)
        | Block::ListItem(text)
        | Block::Preformatted(text) => text.capacity(),
        Block::Link { text, url } => text.capacity() + url.capacity(),
        Block::Image { alt, url } => alt.capacity() + url.capacity(),
        Block::Separator => 0,
    });
    size_of::<Document>()
        + document.title.capacity()
        + document.blocks.capacity() * size_of::<Block>()
        + block_strings.sum::<usize>()
        + document.resources.capacity() * size_of::<Resource>()
        + document
            .resources
            .iter()
            .map(|resource| resource.url.capacity())
            .sum::<usize>()
        + document.metadata.capacity() * size_of::<(String, String)>()
        + document
            .metadata
            .iter()
            .map(|(key, value)| key.capacity() + value.capacity())
            .sum::<usize>()
        + document.warnings.capacity() * size_of::<String>()
        + document
            .warnings
            .iter()
            .map(String::capacity)
            .sum::<usize>()
        + document
            .page
            .as_ref()
            .map_or(0, |page| page.estimate_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interpret(html: &str) -> Document {
        StaticHtmlEngine
            .interpret(&Url::parse("https://example.com/news/page").unwrap(), html)
            .unwrap()
    }

    #[test]
    fn malformed_html_is_read_in_document_order_without_parent_duplicates() {
        let document = interpret(
            "<title>Exemple &amp; test</title><h1>Titre</h1><div>Début <b>en gras</b><p>Suite <em>simple</em><p>Fin",
        );
        assert_eq!(document.title, "Exemple & test");
        assert_eq!(
            document.blocks,
            vec![
                Block::Heading {
                    level: 1,
                    text: "Titre".into()
                },
                Block::Paragraph("Début en gras".into()),
                Block::Paragraph("Suite simple".into()),
                Block::Paragraph("Fin".into()),
            ]
        );
    }

    #[test]
    fn active_content_is_inert_and_absent_from_reading_blocks() {
        let document = interpret(include_str!("../tests/fixtures/active.html"));
        assert_eq!(document.title, "Page inerte");
        assert_eq!(
            document.blocks,
            vec![Block::Paragraph("Texte visible".into())]
        );
        assert_eq!(
            document.resources,
            vec![
                Resource {
                    url: "https://tracker.example/tool.js".into(),
                    kind: ResourceKind::Script
                },
                Resource {
                    url: "https://example.com/theme.css".into(),
                    kind: ResourceKind::Stylesheet
                },
                Resource {
                    url: "https://frame.example/".into(),
                    kind: ResourceKind::Frame
                },
            ]
        );
        assert!(document
            .warnings
            .iter()
            .any(|warning| warning.contains("aucune exécution")));
    }

    #[test]
    fn relative_links_are_safe_and_base_cannot_change_their_origin() {
        let document = interpret(
            "<base href='https://attacker.example/'><p>Avant <a href='../about?q=1#part'>lien</a> après</p><a href='javascript:alert(1)'>inerte</a><a href='https://user:secret@example.net'>secret</a>",
        );
        assert_eq!(
            document.blocks,
            vec![
                Block::Paragraph("Avant".into()),
                Block::Link {
                    text: "lien".into(),
                    url: "https://example.com/about?q=1#part".into()
                },
                Block::Paragraph("après".into()),
                Block::Paragraph("inerte".into()),
                Block::Paragraph("secret".into()),
            ]
        );
        assert!(document
            .warnings
            .iter()
            .any(|warning| warning.contains("<base>")));
        assert!(document
            .warnings
            .iter()
            .any(|warning| warning.contains("neutralisées")));
    }

    #[test]
    fn resources_are_resolved_deduplicated_and_never_executed() {
        let document = interpret(
            "<script src='/a.js'></script><script src='/a.js'></script><link rel='preload' as='font' href='/font.woff2'><img src='data:image/png;base64,AAAA'><img src='//cdn.example/p.png' alt='Illustration'><video src='/movie.mp4' poster='/poster.jpg'></video>",
        );
        assert_eq!(document.resources.len(), 5);
        assert_eq!(document.resources[0].kind, ResourceKind::Script);
        assert_eq!(document.resources[1].kind, ResourceKind::Font);
        assert_eq!(document.resources[2].url, "https://cdn.example/p.png");
        assert!(document
            .resources
            .iter()
            .all(|resource| resource.url.starts_with("https://")));
        assert!(document.blocks.contains(&Block::Image {
            alt: "Illustration".into(),
            url: "https://cdn.example/p.png".into(),
        }));
    }

    #[test]
    fn source_and_node_limits_reject_oversized_documents() {
        let url = Url::parse("https://example.com/").unwrap();
        let oversized = "x".repeat(MAX_HTML_BYTES + 1);
        assert!(StaticHtmlEngine
            .interpret(&url, &oversized)
            .unwrap_err()
            .contains("octets"));
        let many_nodes = "<i></i>".repeat(MAX_NODES + 1);
        assert!(StaticHtmlEngine
            .interpret(&url, &many_nodes)
            .unwrap_err()
            .contains("nœuds"));
    }

    #[test]
    fn resource_and_block_limits_truncate_with_an_explicit_warning() {
        let mut html = String::new();
        for index in 0..MAX_BLOCKS + 20 {
            html.push_str(&format!("<p>Paragraphe {index}</p>"));
        }
        for index in 0..MAX_RESOURCES + 20 {
            html.push_str(&format!("<script src='/tool-{index}.js'></script>"));
        }
        let document = interpret(&html);
        assert_eq!(document.blocks.len(), MAX_BLOCKS);
        assert_eq!(document.resources.len(), MAX_RESOURCES);
        assert!(document
            .warnings
            .iter()
            .any(|warning| warning.contains("blocs")));
        assert!(document
            .warnings
            .iter()
            .any(|warning| warning.contains("ressources déclarées")));
    }

    #[test]
    fn deeply_nested_markup_uses_iterative_traversal() {
        let html = format!(
            "{}<p>Fin</p>{}",
            "<div>".repeat(5_000),
            "</div>".repeat(5_000)
        );
        assert_eq!(
            interpret(&html).blocks,
            vec![Block::Paragraph("Fin".into())]
        );
    }

    #[test]
    fn preformatted_text_keeps_layout_and_hidden_content_stays_hidden() {
        let document = interpret("<div hidden>secret</div><p aria-hidden='true'>caché</p><pre>  code\n    suivant\t!</pre>");
        assert_eq!(
            document.blocks,
            vec![Block::Preformatted("  code\n    suivant\t!".into())]
        );
        assert!(document.estimated_bytes >= document.title.len());
    }

    #[test]
    fn non_http_document_origin_is_rejected() {
        let url = Url::parse("file:///etc/passwd").unwrap();
        assert!(StaticHtmlEngine.interpret(&url, "<p>test</p>").is_err());
    }

    #[test]
    fn block_wrapped_links_and_paragraphs_in_lists_remain_actionable_and_ordered() {
        let document = interpret("<a href='/story'><h2>Article</h2><p>Description</p></a><ul><li><p>Élément</p></li></ul>");
        assert_eq!(
            document.blocks,
            vec![
                Block::Link {
                    text: "Article".into(),
                    url: "https://example.com/story".into()
                },
                Block::Link {
                    text: "Description".into(),
                    url: "https://example.com/story".into()
                },
                Block::ListItem("Élément".into()),
            ]
        );
    }

    #[test]
    fn terminal_control_sequences_are_removed_from_text_and_metadata() {
        let document =
            interpret("<meta name='description' content='Test\u{1b}[31m'><p>Hello\u{1b}[31m</p>");
        assert!(document
            .blocks
            .iter()
            .all(|block| !block_text(block).contains('\u{1b}')));
        assert!(document
            .metadata
            .iter()
            .all(|(_, value)| !value.contains('\u{1b}')));
    }
}
