use crate::{
    Block, Document, Resource, ResourceKind, WebEngine, MAX_BLOCKS, MAX_METADATA, MAX_RESOURCES,
};
use genez_css::{StyleEngine, StyledDocument, Stylesheet, Viewport};
use genez_dom::{DomDocument, NodeId, NodeKind};
use genez_layout::{LayoutEngine, LayoutOutput, TextMeasurer};

use std::{collections::HashSet, sync::Arc};
use url::Url;

pub use genez_css::ExternalStylesheet;

#[derive(Clone, Copy)]
pub enum DocumentSource<'a> {
    Html(&'a str),
    Dom(&'a DomDocument),
}

/// The core's single rendering entry point. Resource bytes are already
/// authorized by the broker; no ambient I/O is performed by the interpreter.
pub struct PageRequest<'a> {
    pub url: &'a Url,
    pub source: DocumentSource<'a>,
    pub external_styles: &'a [ExternalStylesheet],
    pub viewport: Viewport,
}

#[derive(Clone, Debug)]
pub struct PageSnapshot {
    pub dom: DomDocument,
    pub styled: StyledDocument,
    pub viewport: Viewport,
    pub external_styles: Vec<ExternalStylesheet>,
    pub stylesheets: Vec<Stylesheet>,
    pub url: Url,
}

impl PageSnapshot {
    pub fn layout(
        &self,
        viewport: Viewport,
        measurer: &dyn TextMeasurer,
    ) -> Result<LayoutOutput, String> {
        let resized;
        let styled = if viewport == self.viewport {
            &self.styled
        } else {
            resized = StyleEngine::new().compute(&self.dom, &self.stylesheets, viewport);
            &resized
        };
        LayoutEngine
            .layout(&self.dom, styled, viewport, measurer)
            .map_err(|error| error.to_string())
    }

    pub fn estimate_bytes(&self) -> usize {
        // Retained DOM and computed values only. Layout caches and process/GPU
        // allocations belong to their respective adapters, not this estimate.
        self.dom
            .nodes
            .iter()
            .map(|node| {
                std::mem::size_of_val(node)
                    + node.children.capacity() * std::mem::size_of::<NodeId>()
                    + match &node.kind {
                        NodeKind::Element(element) => {
                            element.tag.capacity()
                                + element.namespace.capacity()
                                + element
                                    .attributes
                                    .iter()
                                    .map(|(key, value)| key.capacity() + value.capacity())
                                    .sum::<usize>()
                        }
                        NodeKind::Text(text)
                        | NodeKind::Comment(text)
                        | NodeKind::Doctype(text) => text.capacity(),
                        _ => 0,
                    }
            })
            .sum::<usize>()
            + self.styled.styles.capacity() * std::mem::size_of::<genez_css::ComputedStyle>()
            + self
                .styled
                .styles
                .iter()
                .map(|style| {
                    style.font_family.capacity()
                        + style
                            .custom_properties
                            .iter()
                            .map(|(key, value)| key.capacity() + value.capacity())
                            .sum::<usize>()
                })
                .sum::<usize>()
            + self
                .external_styles
                .iter()
                .map(|sheet| sheet.url.capacity() + sheet.css.capacity())
                .sum::<usize>()
    }
}

/// HTML5, selector matching and CSS computation share one canonical DOM.
/// JavaScript owns the same DOM type in its isolated process and returns a
/// validated snapshot; `interpret_dom` therefore never reparses that result.
pub struct BrowserEngine {
    style: StyleEngine,
}
impl Default for BrowserEngine {
    fn default() -> Self {
        Self::new()
    }
}
impl BrowserEngine {
    pub fn new() -> Self {
        Self {
            style: StyleEngine::new(),
        }
    }

    fn build(
        &self,
        url: &Url,
        dom: DomDocument,
        external_styles: &[ExternalStylesheet],
        viewport: Viewport,
    ) -> Result<Document, String> {
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err("Origine HTTP(S) sans identifiants requise.".into());
        }
        dom.validate().map_err(|error| error.to_string())?;
        let stylesheets = collect_stylesheets(&dom, url, external_styles)?;
        if !viewport.width.is_finite()
            || !viewport.height.is_finite()
            || viewport.width <= 0.0
            || viewport.height <= 0.0
            || viewport.width > 32768.0
            || viewport.height > 32768.0
        {
            return Err("Viewport invalide.".into());
        }
        let styled = self.style.compute(&dom, &stylesheets, viewport);
        let mut document = inventory(&dom, url, &styled);
        document
            .warnings
            .extend(styled.diagnostics.iter().take(64).cloned());
        document.page = Some(Arc::new(PageSnapshot {
            dom,
            styled,
            viewport,
            external_styles: external_styles.to_vec(),
            stylesheets,
            url: url.clone(),
        }));
        document.refresh_estimate();
        Ok(document)
    }
}
impl WebEngine for BrowserEngine {
    fn interpret(&self, url: &Url, html: &str) -> Result<Document, String> {
        self.interpret_with_styles(url, html, &[])
    }
    fn interpret_with_styles(
        &self,
        url: &Url,
        html: &str,
        styles: &[ExternalStylesheet],
    ) -> Result<Document, String> {
        self.build(
            url,
            DomDocument::parse(html).map_err(|error| error.to_string())?,
            styles,
            Viewport {
                width: 800.0,
                height: 600.0,
            },
        )
    }
    fn interpret_dom(
        &self,
        url: &Url,
        dom: &DomDocument,
        styles: &[ExternalStylesheet],
    ) -> Result<Document, String> {
        self.build(
            url,
            dom.clone(),
            styles,
            Viewport {
                width: 800.0,
                height: 600.0,
            },
        )
    }
    fn render(&self, request: PageRequest<'_>) -> Result<Document, String> {
        let dom = match request.source {
            DocumentSource::Html(html) => {
                DomDocument::parse(html).map_err(|error| error.to_string())?
            }
            DocumentSource::Dom(dom) => {
                dom.validate().map_err(|error| error.to_string())?;
                dom.clone()
            }
        };
        self.build(request.url, dom, request.external_styles, request.viewport)
    }
}

pub fn collect_stylesheets(
    dom: &DomDocument,
    url: &Url,
    external: &[ExternalStylesheet],
) -> Result<Vec<Stylesheet>, String> {
    genez_css::stylesheets_with_external(dom, url, external).map_err(|error| error.to_string())
}

fn inventory(dom: &DomDocument, url: &Url, styled: &StyledDocument) -> Document {
    let mut document = Document {
        title: url.host_str().unwrap_or("Page").into(),
        node_count: dom.nodes.len(),
        ..Document::default()
    };
    let mut seen = HashSet::new();
    for id in dom.document_order() {
        let Some(element) = dom.element(id) else {
            continue;
        };
        if element.is_html("title") {
            let title = dom.text_content(id);
            if !title.trim().is_empty() {
                document.title = title.trim().chars().take(512).collect();
            }
        }
        if element.is_html("meta") && document.metadata.len() < MAX_METADATA {
            if let Some(charset) = element.attr("charset") {
                document
                    .metadata
                    .push(("charset".into(), charset.chars().take(512).collect()));
            } else if let (Some(key), Some(content)) = (
                element
                    .attr("name")
                    .or_else(|| element.attr("property"))
                    .or_else(|| element.attr("http-equiv")),
                element.attr("content"),
            ) {
                document.metadata.push((
                    key.chars().take(128).collect(),
                    content.chars().take(1024).collect(),
                ));
            }
        }
        let mut add = |source: &str, kind: ResourceKind| {
            if document.resources.len() >= MAX_RESOURCES {
                return;
            }
            if let Ok(target) = url.join(source.trim()) {
                if matches!(target.scheme(), "http" | "https")
                    && target.username().is_empty()
                    && target.password().is_none()
                    && seen.insert((kind, target.to_string()))
                {
                    document.resources.push(Resource {
                        url: target.to_string(),
                        kind,
                    });
                }
            }
        };
        let kind = match element.tag.as_str() {
            "script" => Some(ResourceKind::Script),
            "img" => Some(ResourceKind::Image),
            "iframe" | "frame" => Some(ResourceKind::Frame),
            "audio" | "video" | "source" | "track" => Some(ResourceKind::Media),
            "embed" => Some(ResourceKind::Other),
            _ => None,
        };
        if let (Some(kind), Some(src)) = (kind, element.attr("src")) {
            add(src, kind);
        }
        if let Some(poster) = element.attr("poster") {
            add(poster, ResourceKind::Image);
        }
        if let Some(data) = element.attr("data").filter(|_| element.tag == "object") {
            add(data, ResourceKind::Other);
        }
        if element.tag == "link" {
            let rel = element.attr("rel").unwrap_or("").to_ascii_lowercase();
            let kind = if rel
                .split_ascii_whitespace()
                .any(|word| word == "stylesheet")
            {
                Some(ResourceKind::Stylesheet)
            } else if rel.split_ascii_whitespace().any(|word| word == "icon") {
                Some(ResourceKind::Image)
            } else if rel
                .split_ascii_whitespace()
                .any(|word| matches!(word, "preload" | "prefetch" | "modulepreload"))
            {
                Some(match element.attr("as").unwrap_or("") {
                    "font" => ResourceKind::Font,
                    "script" => ResourceKind::Script,
                    "style" => ResourceKind::Stylesheet,
                    "image" => ResourceKind::Image,
                    _ => ResourceKind::Other,
                })
            } else {
                None
            };
            if let (Some(kind), Some(href)) = (kind, element.attr("href")) {
                add(href, kind);
            }
        }
        if let Some(source) = &styled.styles[id.0].background_image {
            add(source, ResourceKind::Image);
        }
        if let Some(srcset) = element.attr("srcset") {
            for candidate in srcset.split(',') {
                if let Some(source) = candidate.split_ascii_whitespace().next() {
                    add(source, ResourceKind::Image);
                }
            }
        }
    }
    document.blocks = reading_blocks(dom, styled, url);
    document
}

#[derive(Clone)]
enum TextKind {
    Paragraph,
    Heading(u8),
    Link(String),
    Pre,
    List,
}
fn reading_blocks(dom: &DomDocument, styled: &StyledDocument, url: &Url) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut text = String::new();
    let mut kind = TextKind::Paragraph;
    let mut previous = Vec::new();
    let mut stack = vec![(dom.root, false)];
    let flush = |text: &mut String, kind: &TextKind, blocks: &mut Vec<Block>| {
        if blocks.len() >= MAX_BLOCKS {
            text.clear();
            return;
        }
        let value = if matches!(kind, TextKind::Pre) {
            std::mem::take(text)
        } else {
            std::mem::take(text)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        };
        if value.is_empty() {
            return;
        }
        blocks.push(match kind {
            TextKind::Heading(level) => Block::Heading {
                level: *level,
                text: value,
            },
            TextKind::Link(url) => Block::Link {
                text: value,
                url: url.clone(),
            },
            TextKind::Pre => Block::Preformatted(value),
            TextKind::List => Block::ListItem(value),
            TextKind::Paragraph => Block::Paragraph(value),
        });
    };
    while let Some((id, closing)) = stack.pop() {
        let Some(node) = dom.get(id) else {
            continue;
        };
        match &node.kind {
            NodeKind::Text(value) if !closing && styled.styles[id.0].visibility => {
                text.push_str(value)
            }
            NodeKind::Element(element) => {
                let tag = element.tag.as_str();
                let changes = matches!(
                    tag,
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" | "li" | "a" | "pre"
                );
                if closing {
                    flush(&mut text, &kind, &mut blocks);
                    if changes {
                        kind = previous.pop().unwrap_or(TextKind::Paragraph);
                    }
                    continue;
                }
                if styled.styles[id.0].display == genez_css::Display::None
                    || matches!(tag, "head" | "script" | "style" | "template" | "iframe")
                {
                    continue;
                }
                if changes || styled.styles[id.0].display != genez_css::Display::Inline {
                    flush(&mut text, &kind, &mut blocks);
                }
                if changes {
                    previous.push(kind.clone());
                    kind = match tag {
                        "h1" => TextKind::Heading(1),
                        "h2" => TextKind::Heading(2),
                        "h3" => TextKind::Heading(3),
                        "h4" => TextKind::Heading(4),
                        "h5" => TextKind::Heading(5),
                        "h6" => TextKind::Heading(6),
                        "li" => TextKind::List,
                        "pre" => TextKind::Pre,
                        "a" => element
                            .attr("href")
                            .and_then(|href| safe_url(url, href))
                            .map_or(TextKind::Paragraph, TextKind::Link),
                        _ => TextKind::Paragraph,
                    };
                }
                if tag == "br" {
                    text.push('\n');
                }
                if tag == "hr" && blocks.len() < MAX_BLOCKS {
                    blocks.push(Block::Separator);
                }
                if tag == "img" && blocks.len() < MAX_BLOCKS {
                    if let Some(src) = element.attr("src").and_then(|src| safe_url(url, src)) {
                        blocks.push(Block::Image {
                            alt: element.attr("alt").unwrap_or("").into(),
                            url: src,
                        });
                    }
                }
                stack.push((id, true));
                stack.extend(node.children.iter().rev().map(|child| (*child, false)));
            }
            NodeKind::Document if !closing => {
                stack.extend(node.children.iter().rev().map(|child| (*child, false)))
            }
            _ => {}
        }
    }
    flush(&mut text, &kind, &mut blocks);
    blocks
}
fn safe_url(base: &Url, value: &str) -> Option<String> {
    base.join(value)
        .ok()
        .filter(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none()
        })
        .map(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn css_hidden_content_is_absent_and_visual_layout_uses_the_cascade() {
        let page=BrowserEngine::new().interpret(&Url::parse("https://fixture.test/").unwrap(),"<style>.secret {display:none} main {display:flex;width:400px;gap:20px} section {width:100px;height:40px;background:#123456}</style><p class=secret>hidden</p><main><section>A</section><section>B</section></main>").unwrap();
        assert!(!page
            .blocks
            .iter()
            .any(|block| matches!(block,Block::Paragraph(text) if text.contains("hidden"))));
        let snapshot = page.page.unwrap();
        let layout = snapshot
            .layout(
                Viewport {
                    width: 800.0,
                    height: 600.0,
                },
                &genez_layout::MonospaceMeasurer,
            )
            .unwrap();
        let children = snapshot.dom.query_selector_all("section").unwrap();
        let a = layout.box_for(children[0]).unwrap().border_box;
        let b = layout.box_for(children[1]).unwrap().border_box;
        assert!((b.x - a.x - 120.0).abs() < 0.1);
        assert_eq!(a.height, 40.0);
    }
    #[test]
    fn external_styles_keep_document_order_and_dom_snapshot_ids() {
        let url = Url::parse("https://fixture.test/").unwrap();
        let mut dom=DomDocument::parse("<style>p {color:red}</style><link rel=stylesheet href='/theme.css'><style>p{color:blue}</style><p id=target>x</p>").unwrap();
        let owner = dom.query_selector("link").unwrap().unwrap();
        let target = dom.query_selector("#target").unwrap().unwrap();
        dom.set_attribute(target, "style", "width:123px").unwrap();
        let page = BrowserEngine::new()
            .interpret_dom(
                &url,
                &dom,
                &[ExternalStylesheet {
                    owner,
                    url: "https://fixture.test/theme.css".into(),
                    css: "p{color:green}".into(),
                    source_url: None,
                }],
            )
            .unwrap();
        let snapshot = page.page.unwrap();
        assert_eq!(snapshot.dom.revision, dom.revision);
        assert_eq!(
            snapshot.styled.styles[target.0].width,
            genez_css::Length::Px(123.0)
        );
        assert_eq!(
            snapshot.styled.styles[target.0].color,
            genez_css::Color {
                r: 0,
                g: 0,
                b: 255,
                a: 255
            }
        );
    }
}
