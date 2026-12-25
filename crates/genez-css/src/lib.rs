//! Bounded CSS parsing, selector matching, cascading and computed values.
//!
//! Parsing uses the CSS Syntax tokenizer, and selectors are compiled by `genez-dom`.
//! Layout consumes the immutable, typed `StyledDocument`; it never reparses CSS.

use cssparser::{Parser, ParserInput, Token};
use genez_dom::{CompiledSelector, DomDocument, NodeId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use url::Url;

const MAX_CSS_BYTES: usize = 512 * 1024;
const MAX_RULES: usize = 4096;
const MAX_DECLARATIONS: usize = 20_000;
const MAX_DEPTH: usize = 32;
const MAX_VARIABLE_DEPTH: usize = 16;
const MAX_RESOLVED_COMPONENTS: usize = 4096;
const MAX_RESOLVED_BYTES: usize = 64 * 1024;
const MAX_SELECTOR_MATCHES: usize = 2_000_000;
const MAX_CUSTOM_PROPERTIES: usize = 256;
const MAX_CUSTOM_BYTES_PER_DOCUMENT: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Origin {
    UserAgent,
    User,
    Author,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Length {
    Auto,
    Px(f32),
    Percent(f32),
    Fr(f32),
}

impl Length {
    /// Resolve percentages against the containing block's relevant dimension.
    pub fn resolve(self, reference: f32) -> Option<f32> {
        match self {
            Self::Px(v) => Some(v),
            Self::Percent(v) => Some(reference * v / 100.0),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const BLACK: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 255,
    };
    pub const WHITE: Self = Self {
        r: 255,
        g: 255,
        b: 255,
        a: 255,
    };
    pub const TRANSPARENT: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Edges<T> {
    pub top: T,
    pub right: T,
    pub bottom: T,
    pub left: T,
}
impl<T: Copy> Edges<T> {
    pub fn all(value: T) -> Self {
        Self {
            top: value,
            right: value,
            bottom: value,
            left: value,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Display {
    None,
    Block,
    Inline,
    InlineBlock,
    Flex,
    Grid,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FlexDirection {
    Row,
    Column,
    RowReverse,
    ColumnReverse,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlignItems {
    Start,
    End,
    Center,
    Stretch,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JustifyContent {
    Start,
    End,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WhiteSpace {
    Normal,
    Pre,
    PreWrap,
    NoWrap,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BoxSizing {
    ContentBox,
    BorderBox,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ComputedStyle {
    pub display: Display,
    pub position: Position,
    pub width: Length,
    pub height: Length,
    pub min_width: Length,
    pub min_height: Length,
    pub max_width: Length,
    pub max_height: Length,
    pub inset: Edges<Length>,
    pub margin: Edges<Length>,
    pub padding: Edges<Length>,
    pub border_width: Edges<f32>,
    pub border_color: Color,
    pub border_radius: f32,
    pub color: Color,
    pub background: Color,
    pub background_image: Option<String>,
    pub font_size: f32,
    pub line_height: f32,
    pub line_height_factor: Option<f32>,
    pub font_weight: u16,
    pub font_family: String,
    pub italic: bool,
    pub underline: bool,
    pub flex_direction: FlexDirection,
    pub flex_wrap: bool,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Length,
    pub align_items: AlignItems,
    pub justify_content: JustifyContent,
    pub row_gap: f32,
    pub column_gap: f32,
    pub grid_columns: Vec<Length>,
    pub grid_rows: Vec<Length>,
    pub text_align: TextAlign,
    pub white_space: WhiteSpace,
    /// True for clipping/scrolling overflow; layout preserves clipped bounds.
    pub overflow: bool,
    pub opacity: f32,
    pub box_sizing: BoxSizing,
    pub visibility: bool,
    pub custom_properties: BTreeMap<String, String>,
}

impl Default for ComputedStyle {
    fn default() -> Self {
        Self {
            display: Display::Inline,
            position: Position::Static,
            width: Length::Auto,
            height: Length::Auto,
            min_width: Length::Px(0.0),
            min_height: Length::Px(0.0),
            max_width: Length::Auto,
            max_height: Length::Auto,
            inset: Edges::all(Length::Auto),
            margin: Edges::all(Length::Px(0.0)),
            padding: Edges::all(Length::Px(0.0)),
            border_width: Edges::all(0.0),
            border_color: Color::BLACK,
            border_radius: 0.0,
            color: Color::BLACK,
            background: Color::TRANSPARENT,
            background_image: None,
            font_size: 16.0,
            line_height: 19.2,
            line_height_factor: Some(1.2),
            font_weight: 400,
            font_family: "sans-serif".into(),
            italic: false,
            underline: false,
            flex_direction: FlexDirection::Row,
            flex_wrap: false,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: Length::Auto,
            align_items: AlignItems::Stretch,
            justify_content: JustifyContent::Start,
            row_gap: 0.0,
            column_gap: 0.0,
            grid_columns: Vec::new(),
            grid_rows: Vec::new(),
            text_align: TextAlign::Left,
            white_space: WhiteSpace::Normal,
            overflow: false,
            opacity: 1.0,
            box_sizing: BoxSizing::ContentBox,
            visibility: true,
            custom_properties: BTreeMap::new(),
        }
    }
}

impl ComputedStyle {
    fn inherit_from(parent: &Self) -> Self {
        Self {
            color: parent.color,
            font_size: parent.font_size,
            line_height: parent.line_height,
            line_height_factor: parent.line_height_factor,
            font_weight: parent.font_weight,
            font_family: parent.font_family.clone(),
            italic: parent.italic,
            text_align: parent.text_align,
            white_space: parent.white_space,
            visibility: parent.visibility,
            custom_properties: BTreeMap::new(),
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compute(html: &str, sheets: &[(&str, Origin)], width: f32) -> (DomDocument, StyledDocument) {
        let dom = DomDocument::parse(html).unwrap();
        let url = Url::parse("https://genez.test/page").unwrap();
        let mut parsed = stylesheets_from_document(&dom, &url);
        parsed.extend(
            sheets
                .iter()
                .map(|(css, origin)| Stylesheet::parse(css, *origin, &url).unwrap()),
        );
        let styled = StyleEngine::new().compute(
            &dom,
            &parsed,
            Viewport {
                width,
                height: 600.0,
            },
        );
        (dom, styled)
    }

    fn select<'a>(
        dom: &DomDocument,
        styled: &'a StyledDocument,
        selector: &str,
    ) -> &'a ComputedStyle {
        styled
            .get(dom.query_selector(selector).unwrap().unwrap())
            .unwrap()
    }

    #[test]
    fn origins_important_and_inline_follow_cascade_precedence() {
        let (dom, styled) = compute(
            "<p id='target' style='color: red; background: blue !important'>text</p>",
            &[
                (
                    "#target {color: green !important; background: yellow !important}",
                    Origin::Author,
                ),
                (
                    "p {color: purple !important; background: orange}",
                    Origin::User,
                ),
            ],
            800.0,
        );
        let style = select(&dom, &styled, "p");
        assert_eq!(
            style.color,
            Color {
                r: 128,
                g: 0,
                b: 128,
                a: 255
            }
        );
        assert_eq!(
            style.background,
            Color {
                r: 0,
                g: 0,
                b: 255,
                a: 255
            }
        );
    }

    #[test]
    fn background_variables_preserve_colors_images_and_shorthand_resets() {
        let (dom, styled) = compute(
            "<main><div class='card'></div><button></button><p></p><aside></aside></main>",
            &[(
                r#"
                :root { --surface: #142039; --mint: #51e0bd; --hero: url(images/hero.svg) #123456; }
                .card { background: var(--surface); }
                button { background-image: url(old.svg); background: var(--mint); }
                p { background: var(--hero); }
                aside { color: purple; background: var(--absent, currentColor); }
                "#,
                Origin::Author,
            )],
            800.0,
        );
        assert_eq!(
            select(&dom, &styled, ".card").background,
            Color {
                r: 20,
                g: 32,
                b: 57,
                a: 255
            }
        );
        let button = select(&dom, &styled, "button");
        assert_eq!(
            button.background,
            Color {
                r: 81,
                g: 224,
                b: 189,
                a: 255
            }
        );
        assert_eq!(button.background_image, None);
        let paragraph = select(&dom, &styled, "p");
        assert_eq!(
            paragraph.background,
            Color {
                r: 18,
                g: 52,
                b: 86,
                a: 255
            }
        );
        assert_eq!(
            paragraph.background_image.as_deref(),
            Some("https://genez.test/images/hero.svg")
        );
        let aside = select(&dom, &styled, "aside");
        assert_eq!(aside.background, aside.color);
    }

    #[test]
    fn variable_background_shorthand_keeps_longhand_cascade_precedence() {
        let (dom, styled) = compute(
            "<div id='later-longhand'></div><div id='later-shorthand'></div><div id='important-longhand'></div><div id='important-shorthand'></div>",
            &[(
                r#"
                :root { --surface: blue; }
                #later-longhand { background: var(--surface); background-color: red; }
                #later-shorthand { background-color: red; background: var(--surface); }
                #important-longhand { background-color: red !important; background: var(--surface); }
                #important-shorthand { background: var(--surface) !important; background-color: red; }
                "#,
                Origin::Author,
            )],
            800.0,
        );
        let red = Color {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        };
        let blue = Color {
            r: 0,
            g: 0,
            b: 255,
            a: 255,
        };
        assert_eq!(select(&dom, &styled, "#later-longhand").background, red);
        assert_eq!(select(&dom, &styled, "#later-shorthand").background, blue);
        assert_eq!(select(&dom, &styled, "#important-longhand").background, red);
        assert_eq!(
            select(&dom, &styled, "#important-shorthand").background,
            blue
        );
    }

    #[test]
    fn deferred_font_and_flex_flow_use_effective_values_after_resets() {
        let (dom, styled) = compute(
            "<div>text</div>",
            &[(
                "div { --font: italic 700 20px / 1.5 sans-serif; --flow: column wrap; font: var(--font); flex-flow: var(--flow); }",
                Origin::Author,
            )],
            800.0,
        );
        let style = select(&dom, &styled, "div");
        assert!(style.italic);
        assert_eq!(style.font_weight, 700);
        assert_eq!(style.font_size, 20.0);
        assert_eq!(style.line_height, 30.0);
        assert_eq!(style.flex_direction, FlexDirection::Column);
        assert!(style.flex_wrap);
    }

    #[test]
    fn specificity_uses_where_zero_is_max_and_only_matching_list_members() {
        let (dom, styled) = compute("<p id='target' class='active'>text</p>", &[(
            ":where(#target) {color:red} p {color:blue} #absent, .active {color:green} :is(#target, p) {color:purple}", Origin::Author)], 800.0);
        assert_eq!(
            select(&dom, &styled, "p").color,
            Color {
                r: 128,
                g: 0,
                b: 128,
                a: 255
            }
        );
    }

    #[test]
    fn variables_inherit_computed_values_and_fallback_on_cycles() {
        let (dom, styled) = compute(
            "<div><p>text</p><span>text</span></div>",
            &[(
                r#"
            div { --size: 20px; --alias: var(--size); font-size: 20px; color: rebeccapurple; --box: 2px 4px; }
            p { --size: 40px; width: var(--alias); margin: var(--box); --a: var(--b); --b: var(--a); color: var(--a, green); }
            span { --self: var(--self, red); color: var(--self, blue); font-size: inherit; background: currentColor; }
        "#,
                Origin::Author,
            )],
            800.0,
        );
        let paragraph = select(&dom, &styled, "p");
        assert_eq!(paragraph.width, Length::Px(20.0));
        assert_eq!(
            paragraph.margin,
            Edges {
                top: Length::Px(2.0),
                right: Length::Px(4.0),
                bottom: Length::Px(2.0),
                left: Length::Px(4.0)
            }
        );
        assert_eq!(
            paragraph.color,
            Color {
                r: 0,
                g: 128,
                b: 0,
                a: 255
            }
        );
        let span = select(&dom, &styled, "span");
        assert_eq!(
            span.background,
            Color {
                r: 0,
                g: 0,
                b: 255,
                a: 255
            }
        );
        assert_eq!(span.font_size, 20.0);
    }

    #[test]
    fn media_queries_recompute_when_viewport_changes() {
        let dom = DomDocument::parse("<div>responsive</div>").unwrap();
        let css = Stylesheet::parse("div {display:block} @media screen and (min-width: 700px) and (orientation: landscape) { div {display:grid;grid-template-columns:repeat(3,1fr)} }", Origin::Author, &Url::parse("https://genez.test").unwrap()).unwrap();
        let engine = StyleEngine::new();
        let narrow = engine.compute(
            &dom,
            std::slice::from_ref(&css),
            Viewport {
                width: 500.0,
                height: 600.0,
            },
        );
        let wide = engine.compute(
            &dom,
            &[css],
            Viewport {
                width: 900.0,
                height: 600.0,
            },
        );
        assert_eq!(select(&dom, &narrow, "div").display, Display::Block);
        assert_eq!(select(&dom, &wide, "div").display, Display::Grid);
        assert_eq!(
            select(&dom, &wide, "div").grid_columns,
            vec![Length::Fr(1.0); 3]
        );
    }

    #[test]
    fn relative_units_box_shorthands_and_invalid_values_recover() {
        let (dom, styled) = compute(
            "<div><p>text</p></div>",
            &[(
                r#"
            html { font-size:20px; } div { font-size:10px; }
            p { font-size: 2em; line-height: 1.5; padding: 1em 2rem 3px 4vw; border: 2px solid #1238;
                color: red; color: invalid; width: 50%; margin: 0; padding: 2px invalid; broken;
                height: calc(20px + 2em); opacity: 25%; }
        "#,
                Origin::Author,
            )],
            800.0,
        );
        let style = select(&dom, &styled, "p");
        assert_eq!(style.font_size, 20.0);
        assert_eq!(style.line_height, 30.0);
        assert_eq!(
            style.padding,
            Edges {
                top: Length::Px(20.0),
                right: Length::Px(40.0),
                bottom: Length::Px(3.0),
                left: Length::Px(32.0)
            }
        );
        assert_eq!(style.border_width, Edges::all(2.0));
        assert_eq!(
            style.border_color,
            Color {
                r: 17,
                g: 34,
                b: 51,
                a: 136
            }
        );
        assert_eq!(
            style.color,
            Color {
                r: 255,
                g: 0,
                b: 0,
                a: 255
            }
        );
        assert_eq!(style.width, Length::Percent(50.0));
        assert_eq!(style.height, Length::Px(60.0));
        assert_eq!(style.opacity, 0.25);
        assert!(!styled.diagnostics.is_empty());
    }

    #[test]
    fn malformed_rules_do_not_discard_following_valid_rules() {
        let (dom, styled) = compute("<p>text</p>", &[("??? {color:red} p {broken; color:rgb(10 20 30 / 50%); padding:4px} @supports(display: grid) {p {color:green}} p {margin: 1px}", Origin::Author)], 800.0);
        let style = select(&dom, &styled, "p");
        assert_eq!(
            style.color,
            Color {
                r: 10,
                g: 20,
                b: 30,
                a: 128
            }
        );
        assert_eq!(style.padding, Edges::all(Length::Px(4.0)));
        assert_eq!(style.margin, Edges::all(Length::Px(1.0)));
        assert!(styled.diagnostics.iter().any(|d| d.contains("@supports")));
    }

    #[test]
    fn unitless_line_height_inherits_as_a_multiplier() {
        let (dom, styled) = compute(
            "<div><p>text</p></div>",
            &[(
                "div {font-size:10px;line-height:2} p {font-size:30px;line-height:inherit}",
                Origin::Author,
            )],
            800.0,
        );
        assert_eq!(select(&dom, &styled, "p").line_height, 60.0);
    }

    #[test]
    fn cssom_serializes_computed_values_and_security_rejects_executable_urls() {
        let (dom, styled) = compute("<p>text</p>", &[("p {color: hsl(120 100% 25%); background-image:url(javascript:alert); --accent:blue; width:20vw; visibility:hidden}", Origin::Author)], 800.0);
        let style = select(&dom, &styled, "p");
        let properties = style.css_properties();
        assert_eq!(properties.get("width").unwrap(), "160px");
        assert_eq!(properties.get("visibility").unwrap(), "hidden");
        assert_eq!(properties.get("color").unwrap(), "rgb(0, 128, 0)");
        assert_eq!(properties.get("--accent").unwrap(), "blue");
        assert_eq!(style.background_image, None);
    }

    #[test]
    fn external_styles_bind_to_link_identity_media_order_and_separate_url_bases() {
        let mut dom = DomDocument::parse("<style>p{color:red}</style><link rel=stylesheet href='../styles/theme.css' media='(min-width:900px)'><p style='background-image:url(image.png)'>x</p>").unwrap();
        let url = Url::parse("https://genez.test/doc/page").unwrap();
        let link = dom.query_selector("link").unwrap().unwrap();
        let external = [ExternalStylesheet {
            owner: link,
            url: "https://genez.test/styles/theme.css".into(),
            css: "p {color:blue; padding:2px}".into(),
            source_url: None,
        }];
        let sheets = stylesheets_with_external(&dom, &url, &external).unwrap();
        let engine = StyleEngine::new();
        let narrow = engine.compute(
            &dom,
            &sheets,
            Viewport {
                width: 800.0,
                height: 600.0,
            },
        );
        let wide = engine.compute(
            &dom,
            &sheets,
            Viewport {
                width: 1000.0,
                height: 600.0,
            },
        );
        assert_eq!(
            select(&dom, &narrow, "p").color,
            Color {
                r: 255,
                g: 0,
                b: 0,
                a: 255
            }
        );
        assert_eq!(
            select(&dom, &wide, "p").color,
            Color {
                r: 0,
                g: 0,
                b: 255,
                a: 255
            }
        );
        assert_eq!(
            select(&dom, &wide, "p").background_image.as_deref(),
            Some("https://genez.test/doc/image.png")
        );
        dom.set_attribute(link, "href", "/replacement.css").unwrap();
        let sheets = stylesheets_with_external(&dom, &url, &external).unwrap();
        let changed = engine.compute(
            &dom,
            &sheets,
            Viewport {
                width: 1000.0,
                height: 600.0,
            },
        );
        assert_eq!(
            select(&dom, &changed, "p").color,
            Color {
                r: 255,
                g: 0,
                b: 0,
                a: 255
            }
        );
    }

    #[test]
    fn resource_limits_reject_oversize_css_and_exponential_variables() {
        let url = Url::parse("https://genez.test").unwrap();
        assert!(matches!(
            Stylesheet::parse(&" ".repeat(MAX_CSS_BYTES + 1), Origin::Author, &url),
            Err(CssError::TooLarge)
        ));
        let mut css = String::from("p{--v0:1px;");
        for i in 1..16 {
            css.push_str(&format!("--v{i}:var(--v{}) var(--v{});", i - 1, i - 1));
        }
        css.push_str("margin:var(--v15);color:blue}");
        let (dom, styled) = compute("<p>text</p>", &[(&css, Origin::Author)], 800.0);
        assert_eq!(
            select(&dom, &styled, "p").color,
            Color {
                r: 0,
                g: 0,
                b: 255,
                a: 255
            }
        );
        assert!(select(&dom, &styled, "p")
            .custom_properties
            .values()
            .all(|v| v.len() <= MAX_RESOLVED_BYTES));
    }
}

#[derive(Clone, Debug)]
pub struct StyledDocument {
    pub styles: Vec<ComputedStyle>,
    pub diagnostics: Vec<String>,
}
impl StyledDocument {
    pub fn get(&self, id: NodeId) -> Option<&ComputedStyle> {
        self.styles.get(id.0)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CssError {
    #[error("CSS exceeds the {MAX_CSS_BYTES}-byte resource limit")]
    TooLarge,
    #[error("CSS document resource limit reached (1 MiB / 64 stylesheets)")]
    DocumentLimit,
}

/// A fetched stylesheet remains bound to its original link node and URL. A later
/// DOM mutation cannot reuse the response for a different href or link element.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExternalStylesheet {
    pub owner: NodeId,
    pub url: String,
    pub css: String,
    /// Final response URL after redirects, used to resolve CSS-relative URLs.
    #[serde(default)]
    pub source_url: Option<String>,
}

pub fn stylesheets_with_external(
    dom: &DomDocument,
    url: &Url,
    external: &[ExternalStylesheet],
) -> Result<Vec<Stylesheet>, CssError> {
    let mut sheets = Vec::new();
    let mut total = 0usize;
    for id in dom.document_order() {
        let Some(element) = dom.element(id) else {
            continue;
        };
        let source = if element.is_html("style") {
            if element
                .attr("type")
                .is_some_and(|kind| !kind.is_empty() && !kind.eq_ignore_ascii_case("text/css"))
            {
                continue;
            }
            Some((dom.text_content(id), url.clone()))
        } else if element.is_html("link")
            && element.attr("rel").is_some_and(|rel| {
                rel.split_ascii_whitespace()
                    .any(|word| word.eq_ignore_ascii_case("stylesheet"))
            })
        {
            let href = element.attr("href").and_then(|href| url.join(href).ok());
            external
                .iter()
                .find(|sheet| {
                    sheet.owner == id
                        && href.as_ref().is_some_and(|href| href.as_str() == sheet.url)
                })
                .and_then(|sheet| {
                    Url::parse(sheet.source_url.as_deref().unwrap_or(&sheet.url))
                        .ok()
                        .map(|base| (sheet.css.clone(), base))
                })
        } else {
            None
        };
        if let Some((css, base)) = source {
            total = total.saturating_add(css.len());
            if total > 1024 * 1024 || sheets.len() >= 64 {
                return Err(CssError::DocumentLimit);
            }
            let mut sheet = Stylesheet::parse(&css, Origin::Author, &base)?;
            sheet.document_base = Some(url.clone());
            if let Some(media) = element.attr("media").filter(|m| !m.trim().is_empty()) {
                let media = Arc::new(tokenize(media));
                for rule in &mut sheet.rules {
                    rule.media.push(media.clone());
                }
            }
            sheets.push(sheet);
        }
    }
    // Carry the document base even when CSS only appears in style attributes.
    if sheets.is_empty() {
        let mut sheet = Stylesheet::parse("", Origin::Author, url)?;
        sheet.document_base = Some(url.clone());
        sheets.push(sheet);
    }
    Ok(sheets)
}

#[derive(Clone, Debug)]
enum Kind {
    Ident(String),
    At(String),
    Hash(String),
    Number(f32),
    Percent(f32),
    Dimension(f32, String),
    Function(String),
    Block(char),
    Delim(char),
    Space,
    Colon,
    Semi,
    Comma,
    Other,
}
#[derive(Clone, Debug)]
struct Component {
    kind: Kind,
    raw: String,
    children: Vec<Component>,
}

fn components(parser: &mut Parser<'_, '_>, depth: usize) -> Vec<Component> {
    let mut output = Vec::new();
    while !parser.is_exhausted() {
        let start = parser.position();
        let Ok(token) = parser.next_including_whitespace_and_comments().cloned() else {
            break;
        };
        let kind = match token {
            Token::Ident(v) => Kind::Ident(v.to_string()),
            Token::AtKeyword(v) => Kind::At(v.to_string()),
            Token::Hash(v) | Token::IDHash(v) => Kind::Hash(v.to_string()),
            Token::Number { value, .. } => Kind::Number(value),
            Token::Percentage { unit_value, .. } => Kind::Percent(unit_value * 100.0),
            Token::Dimension { value, unit, .. } => {
                Kind::Dimension(value, unit.to_ascii_lowercase())
            }
            Token::Function(v) => Kind::Function(v.to_ascii_lowercase()),
            Token::ParenthesisBlock => Kind::Block('('),
            Token::SquareBracketBlock => Kind::Block('['),
            Token::CurlyBracketBlock => Kind::Block('{'),
            Token::Delim(v) => Kind::Delim(v),
            Token::WhiteSpace(_) | Token::Comment(_) => Kind::Space,
            Token::Colon => Kind::Colon,
            Token::Semicolon => Kind::Semi,
            Token::Comma => Kind::Comma,
            _ => Kind::Other,
        };
        let children = if matches!(kind, Kind::Function(_) | Kind::Block(_)) {
            parser
                .parse_nested_block(|nested| {
                    if depth < MAX_DEPTH {
                        Ok::<_, cssparser::ParseError<'_, ()>>(components(nested, depth + 1))
                    } else {
                        while nested.next_including_whitespace_and_comments().is_ok() {}
                        Ok(Vec::new())
                    }
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let raw = if matches!(kind, Kind::Space) {
            " ".into()
        } else {
            parser.slice_from(start).to_string()
        };
        output.push(Component {
            kind,
            raw,
            children,
        });
    }
    output
}

fn tokenize(input: &str) -> Vec<Component> {
    let mut input = ParserInput::new(input);
    components(&mut Parser::new(&mut input), 0)
}
fn raw(input: &[Component]) -> String {
    input
        .iter()
        .map(|c| c.raw.as_str())
        .collect::<String>()
        .trim()
        .to_string()
}
fn significant(input: &[Component]) -> Vec<Component> {
    input
        .iter()
        .filter(|c| !matches!(c.kind, Kind::Space))
        .cloned()
        .collect()
}
fn is_ident(component: &Component, expected: &str) -> bool {
    matches!(&component.kind, Kind::Ident(value) if value.eq_ignore_ascii_case(expected))
}

#[derive(Clone, Debug)]
struct Declaration {
    name: String,
    value: Vec<Component>,
    important: bool,
}

fn declarations(input: &[Component], diagnostics: &mut Vec<String>) -> Vec<Declaration> {
    let mut output = Vec::new();
    for part in input.split(|c| matches!(c.kind, Kind::Semi)) {
        let Some(index) = part.iter().position(|c| matches!(c.kind, Kind::Colon)) else {
            if !raw(part).is_empty() {
                diagnostics.push(format!("Ignored malformed declaration: {}", raw(part)));
            }
            continue;
        };
        let name_tokens = significant(&part[..index]);
        let [Component {
            kind: Kind::Ident(name),
            ..
        }] = name_tokens.as_slice()
        else {
            diagnostics.push("Ignored declaration with invalid property name".into());
            continue;
        };
        let name = if name.starts_with("--") {
            name.clone()
        } else {
            name.to_ascii_lowercase()
        };
        let mut value = part[index + 1..].to_vec();
        while value.last().is_some_and(|c| matches!(c.kind, Kind::Space)) {
            value.pop();
        }
        let mut important = false;
        if value.last().is_some_and(|c| is_ident(c, "important")) {
            let before = value.len() - 1;
            if let Some(bang) = value[..before]
                .iter()
                .rposition(|c| !matches!(c.kind, Kind::Space))
            {
                if matches!(value[bang].kind, Kind::Delim('!')) {
                    important = true;
                    value.truncate(bang);
                }
            }
        }
        if raw(&value).is_empty() && !name.starts_with("--") {
            diagnostics.push(format!("Ignored empty value for {name}"));
            continue;
        }
        output.push(Declaration {
            name,
            value,
            important,
        });
    }
    output
}

#[derive(Clone, Debug)]
struct Rule {
    selector: CompiledSelector,
    declarations: Vec<Declaration>,
    media: Vec<Arc<Vec<Component>>>,
}

#[derive(Clone, Debug)]
pub struct Stylesheet {
    origin: Origin,
    base_url: Url,
    document_base: Option<Url>,
    rules: Vec<Rule>,
    pub diagnostics: Vec<String>,
}

impl Stylesheet {
    pub fn parse(css: &str, origin: Origin, base_url: &Url) -> Result<Self, CssError> {
        if css.len() > MAX_CSS_BYTES {
            return Err(CssError::TooLarge);
        }
        let mut sheet = Self {
            origin,
            base_url: base_url.clone(),
            document_base: None,
            rules: Vec::new(),
            diagnostics: Vec::new(),
        };
        sheet.parse_rules(&tokenize(css), &[], 0);
        Ok(sheet)
    }

    fn parse_rules(&mut self, input: &[Component], media: &[Arc<Vec<Component>>], depth: usize) {
        if depth > MAX_DEPTH {
            self.diagnostics
                .push("CSS nesting resource limit reached".into());
            return;
        }
        let mut cursor = 0;
        while cursor < input.len() {
            if self.rules.len() >= MAX_RULES {
                self.diagnostics
                    .push("CSS rule resource limit reached".into());
                return;
            }
            while cursor < input.len() && matches!(input[cursor].kind, Kind::Space | Kind::Semi) {
                cursor += 1;
            }
            if cursor == input.len() {
                break;
            }
            let start = cursor;
            while cursor < input.len()
                && !matches!(input[cursor].kind, Kind::Block('{') | Kind::Semi)
            {
                cursor += 1;
            }
            if cursor == input.len() {
                self.diagnostics.push(format!(
                    "Ignored unterminated rule: {}",
                    raw(&input[start..])
                ));
                break;
            }
            let prelude = &input[start..cursor];
            let block = &input[cursor];
            cursor += 1;
            if let Kind::At(name) = &prelude[0].kind {
                if name.eq_ignore_ascii_case("media") && matches!(block.kind, Kind::Block('{')) {
                    let mut conditions = media.to_vec();
                    conditions.push(Arc::new(prelude[1..].to_vec()));
                    self.parse_rules(&block.children, &conditions, depth + 1);
                } else {
                    self.diagnostics
                        .push(format!("Unsupported @{name} rule omitted"));
                }
                continue;
            }
            if !matches!(block.kind, Kind::Block('{')) {
                self.diagnostics
                    .push("Ignored rule without declaration block".into());
                continue;
            }
            match CompiledSelector::parse(&raw(prelude)) {
                Ok(selector) => {
                    let mut values = declarations(&block.children, &mut self.diagnostics);
                    values.retain(|declaration| {
                        let valid = valid_declaration(declaration, &self.base_url);
                        if !valid {
                            self.diagnostics.push(format!(
                                "Unsupported or invalid CSS declaration: {}: {}",
                                declaration.name,
                                raw(&declaration.value)
                            ));
                        }
                        valid
                    });
                    let used: usize = self.rules.iter().map(|r| r.declarations.len()).sum();
                    if used + values.len() > MAX_DECLARATIONS {
                        values.truncate(MAX_DECLARATIONS.saturating_sub(used));
                        self.diagnostics
                            .push("CSS declaration resource limit reached".into());
                    }
                    self.rules.push(Rule {
                        selector,
                        declarations: values,
                        media: media.to_vec(),
                    });
                }
                Err(error) => self.diagnostics.push(format!(
                    "Ignored invalid selector {}: {error}",
                    raw(prelude)
                )),
            }
        }
    }
}

/// Collect inline `<style>` elements in document order. Linked stylesheets are fetched
/// through the application's security-aware network gateway and passed to `compute`.
pub fn stylesheets_from_document(dom: &DomDocument, url: &Url) -> Vec<Stylesheet> {
    dom.document_order()
        .filter_map(|id| {
            let element = dom.element(id)?;
            if !element.tag.eq_ignore_ascii_case("style") {
                return None;
            }
            let kind = element
                .attributes
                .get("type")
                .map(String::as_str)
                .unwrap_or("text/css");
            if !kind.eq_ignore_ascii_case("text/css") && !kind.is_empty() {
                return None;
            }
            let mut sheet = Stylesheet::parse(&dom.text_content(id), Origin::Author, url).ok()?;
            sheet.document_base = Some(url.clone());
            if let Some(media) = element
                .attributes
                .get("media")
                .filter(|m| !m.trim().is_empty())
            {
                let media = Arc::new(tokenize(media));
                for rule in &mut sheet.rules {
                    rule.media.push(media.clone());
                }
            }
            Some(sheet)
        })
        .collect()
}

const USER_AGENT_CSS: &str = r#"
html, body, div, p, section, article, header, footer, main, nav, aside,
h1, h2, h3, h4, h5, h6, ul, ol, li, pre, blockquote, form, figure, figcaption,
address, details, summary, hr { display: block; }
head, title, meta, link, script, style, template { display: none; }
body { margin: 8px; }
p, blockquote, figure, pre, ul, ol { margin-top: 1em; margin-bottom: 1em; }
h1 { font-size: 2em; font-weight: bold; margin-top: .67em; margin-bottom: .67em; }
h2 { font-size: 1.5em; font-weight: bold; margin-top: .83em; margin-bottom: .83em; }
h3 { font-size: 1.17em; font-weight: bold; margin-top: 1em; margin-bottom: 1em; }
h4, h5, h6 { font-weight: bold; margin-top: 1.33em; margin-bottom: 1.33em; }
strong, b { font-weight: bold; } em, i { font-style: italic; }
a[href] { color: #0000ee; text-decoration: underline; }
pre { white-space: pre; } pre, code, kbd, samp { font-family: monospace; }
button, input, textarea, select { display: inline-block; font-size: 13.333px; padding: 2px 6px; border: 1px solid #888; }
button { background-color: #efefef; } textarea { white-space: pre-wrap; }
img, video, canvas, iframe { display: inline-block; }
table { display: block; } tr { display: flex; } td, th { display: block; padding: 1px; }
th { font-weight: bold; } hr { border-top: 1px solid #888; margin: .5em 0; }
[hidden] { display: none; }
"#;

pub struct StyleEngine {
    user_agent: Stylesheet,
}
impl Default for StyleEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone)]
struct Winner {
    priority: (u8, u32, usize),
    value: Vec<Component>,
    base_url: Url,
    deferred: Option<String>,
}

impl StyleEngine {
    pub fn new() -> Self {
        Self {
            user_agent: Stylesheet::parse(
                USER_AGENT_CSS,
                Origin::UserAgent,
                &Url::parse("about:blank").expect("static URL"),
            )
            .expect("bounded UA CSS"),
        }
    }

    pub fn compute(
        &self,
        dom: &DomDocument,
        sheets: &[Stylesheet],
        viewport: Viewport,
    ) -> StyledDocument {
        let mut result = StyledDocument {
            styles: vec![ComputedStyle::default(); dom.nodes.len()],
            diagnostics: Vec::new(),
        };
        for sheet in sheets {
            result.diagnostics.extend(sheet.diagnostics.iter().cloned());
        }
        // Viewport conditions and declaration source positions are node-independent.
        // Build this list once; sharing media ASTs also avoids quadratic allocations.
        let mut active_rules = Vec::new();
        let mut source_order = 0;
        let mut rule_count = 0;
        'sheets: for sheet in std::iter::once(&self.user_agent).chain(sheets.iter()) {
            for rule in &sheet.rules {
                if rule_count >= MAX_RULES {
                    result
                        .diagnostics
                        .push("CSS aggregate rule resource limit reached".into());
                    break 'sheets;
                }
                rule_count += 1;
                if rule.media.iter().all(|m| media_matches(m, viewport)) {
                    active_rules.push((rule, sheet, source_order));
                }
                source_order += rule.declarations.len();
            }
        }
        let empty_custom_tokens = Arc::new(BTreeMap::new());
        let mut custom_tokens: Vec<Arc<BTreeMap<String, Vec<Component>>>> =
            vec![empty_custom_tokens; dom.nodes.len()];
        let mut custom_bytes = 0;
        let mut root_font_size = 16.0;
        let mut selector_matches = 0;
        let mut budget_exhausted = false;
        for id in dom.document_order() {
            let parent_id = dom.get(id).and_then(|n| n.parent);
            let parent = parent_id
                .and_then(|p| result.styles.get(p.0))
                .cloned()
                .unwrap_or_default();
            let Some(element) = dom.element(id) else {
                result.styles[id.0] = ComputedStyle::inherit_from(&parent);
                continue;
            };
            let mut winners = BTreeMap::new();
            let mut order = source_order;
            for (rule, sheet, rule_order) in &active_rules {
                if selector_matches >= MAX_SELECTOR_MATCHES {
                    break;
                }
                selector_matches += 1;
                if let Some(specificity) = rule.selector.matching_specificity(dom, id) {
                    for (index, declaration) in rule.declarations.iter().enumerate() {
                        if selector_matches >= MAX_SELECTOR_MATCHES {
                            break;
                        }
                        selector_matches += 1;
                        cascade(
                            &mut winners,
                            declaration,
                            sheet.origin,
                            specificity,
                            rule_order + index,
                            &sheet.base_url,
                        );
                    }
                }
            }
            if let Some(inline) = element.attributes.get("style") {
                let inline_base = sheets
                    .iter()
                    .find_map(|sheet| sheet.document_base.as_ref())
                    .or_else(|| {
                        sheets
                            .iter()
                            .find(|s| s.origin == Origin::Author)
                            .map(|s| &s.base_url)
                    })
                    .unwrap_or(&self.user_agent.base_url);
                if inline.len() <= MAX_CSS_BYTES {
                    for declaration in declarations(&tokenize(inline), &mut result.diagnostics) {
                        if !valid_declaration(&declaration, inline_base) {
                            result.diagnostics.push(format!(
                                "Unsupported or invalid inline declaration: {}",
                                declaration.name
                            ));
                            continue;
                        }
                        cascade(
                            &mut winners,
                            &declaration,
                            Origin::Author,
                            u32::MAX,
                            order,
                            inline_base,
                        );
                        order += 1;
                    }
                } else {
                    result
                        .diagnostics
                        .push("Inline style exceeds resource limit".into());
                }
            }
            if selector_matches >= MAX_SELECTOR_MATCHES && !budget_exhausted {
                budget_exhausted = true;
                result.diagnostics.push(
                    "CSS selector matching resource limit reached; remaining rules omitted".into(),
                );
            }
            let inherited_custom = parent_id
                .map(|p| custom_tokens[p.0].clone())
                .unwrap_or_default();
            let resolved = if winners.keys().any(|name| name.starts_with("--")) {
                let mut properties = (*inherited_custom).clone();
                for (name, winner) in &winners {
                    if name.starts_with("--") {
                        match raw(&winner.value).to_ascii_lowercase().as_str() {
                            "inherit" | "unset" => {
                                if let Some(v) = inherited_custom.get(name) {
                                    properties.insert(name.clone(), v.clone());
                                } else {
                                    properties.remove(name);
                                }
                            }
                            "initial" => {
                                properties.remove(name);
                            }
                            _ => {
                                if properties.len() < MAX_CUSTOM_PROPERTIES
                                    || properties.contains_key(name)
                                {
                                    properties.insert(name.clone(), winner.value.clone());
                                }
                            }
                        }
                    }
                }
                // Resolve at this element before inheritance, so redefining --x in a
                // child cannot alter an inherited --alias: var(--x).
                for name in cyclic_properties(&properties) {
                    properties.remove(&name);
                }
                let names: Vec<_> = properties.keys().cloned().collect();
                let mut resolved = BTreeMap::new();
                for name in names {
                    if let Some(value) =
                        resolve_variable(&name, &properties, &mut HashSet::new(), 0)
                    {
                        resolved.insert(name, value);
                    }
                }
                Arc::new(resolved)
            } else {
                inherited_custom
            };
            custom_tokens[id.0] = resolved.clone();
            let mut style = ComputedStyle::inherit_from(&parent);
            for (key, value) in resolved.iter() {
                let bytes = key.len() + value.iter().map(|c| c.raw.len()).sum::<usize>();
                if custom_bytes + bytes > MAX_CUSTOM_BYTES_PER_DOCUMENT {
                    push_diagnostic(
                        &mut result.diagnostics,
                        "Computed custom property serialization resource limit reached".into(),
                    );
                    break;
                }
                custom_bytes += bytes;
                style.custom_properties.insert(key.clone(), raw(value));
            }
            let initial = ComputedStyle::default();
            // Font size, color and line height are dependencies of other computed values.
            for name in ["font-size", "color", "line-height"] {
                if let Some(winner) = winners.get(name) {
                    apply_winner(
                        name,
                        winner,
                        &resolved,
                        &mut style,
                        &parent,
                        &initial,
                        viewport,
                        root_font_size,
                        &mut result.diagnostics,
                    );
                }
            }
            if element.tag.eq_ignore_ascii_case("html") {
                root_font_size = style.font_size;
            }
            for (name, winner) in &winners {
                if name.starts_with("--")
                    || matches!(name.as_str(), "font-size" | "color" | "line-height")
                {
                    continue;
                }
                apply_winner(
                    name,
                    winner,
                    &resolved,
                    &mut style,
                    &parent,
                    &initial,
                    viewport,
                    root_font_size,
                    &mut result.diagnostics,
                );
            }
            // The initial border color is currentColor, not a fixed black.
            if !winners.contains_key("border-color") {
                style.border_color = style.color;
            }
            result.styles[id.0] = style;
        }
        result.diagnostics.sort();
        result.diagnostics.dedup();
        result
    }
}

fn cyclic_properties(properties: &BTreeMap<String, Vec<Component>>) -> HashSet<String> {
    fn references(input: &[Component], output: &mut Vec<String>) {
        for c in input {
            if matches!(&c.kind, Kind::Function(name) if name == "var") {
                let end = c
                    .children
                    .iter()
                    .position(|c| matches!(c.kind, Kind::Comma))
                    .unwrap_or(c.children.len());
                output.push(raw(&c.children[..end]));
            }
            references(&c.children, output);
        }
    }
    fn visit(
        name: &str,
        graph: &BTreeMap<String, Vec<String>>,
        finished: &mut HashSet<String>,
        stack: &mut Vec<String>,
        cyclic: &mut HashSet<String>,
    ) {
        if let Some(index) = stack.iter().position(|n| n == name) {
            cyclic.extend(stack[index..].iter().cloned());
            return;
        }
        if finished.contains(name) {
            return;
        }
        if stack.len() >= MAX_VARIABLE_DEPTH {
            cyclic.extend(stack.iter().cloned());
            return;
        }
        stack.push(name.into());
        if let Some(dependencies) = graph.get(name) {
            for dependency in dependencies {
                visit(dependency, graph, finished, stack, cyclic);
            }
        }
        stack.pop();
        finished.insert(name.into());
    }
    let graph: BTreeMap<_, _> = properties
        .iter()
        .map(|(name, value)| {
            let mut deps = Vec::new();
            references(value, &mut deps);
            (name.clone(), deps)
        })
        .collect();
    let mut cyclic = HashSet::new();
    let mut finished = HashSet::new();
    for name in graph.keys() {
        visit(name, &graph, &mut finished, &mut Vec::new(), &mut cyclic);
    }
    cyclic
}

fn cascade(
    winners: &mut BTreeMap<String, Winner>,
    declaration: &Declaration,
    origin: Origin,
    specificity: u32,
    order: usize,
    base_url: &Url,
) {
    let rank = match (declaration.important, origin) {
        (false, Origin::UserAgent) => 0,
        (false, Origin::User) => 1,
        (false, Origin::Author) => 2,
        (true, Origin::Author) => 3,
        (true, Origin::User) => 4,
        (true, Origin::UserAgent) => 5,
    };
    let priority = (rank, specificity, order);
    for (name, value) in expand_shorthand(&declaration.name, &declaration.value) {
        if winners
            .get(&name)
            .is_none_or(|old| priority >= old.priority)
        {
            let deferred = contains_variable(&declaration.value).then(|| declaration.name.clone());
            let value = if deferred.is_some() {
                declaration.value.clone()
            } else {
                value
            };
            winners.insert(
                name,
                Winner {
                    priority,
                    value,
                    base_url: base_url.clone(),
                    deferred,
                },
            );
        }
    }
}

fn valid_declaration(declaration: &Declaration, base_url: &Url) -> bool {
    if declaration.name.starts_with("--") {
        return true;
    }
    let expanded = expand_shorthand(&declaration.name, &declaration.value);
    if expanded.is_empty() {
        return false;
    }
    expanded.into_iter().all(|(name, value)| {
        if !matches!(
            name.as_str(),
            "display"
                | "position"
                | "width"
                | "height"
                | "min-width"
                | "min-height"
                | "max-width"
                | "max-height"
                | "top"
                | "right"
                | "bottom"
                | "left"
                | "margin-top"
                | "margin-right"
                | "margin-bottom"
                | "margin-left"
                | "padding-top"
                | "padding-right"
                | "padding-bottom"
                | "padding-left"
                | "border-top-width"
                | "border-right-width"
                | "border-bottom-width"
                | "border-left-width"
                | "border-color"
                | "border-radius"
                | "background-color"
                | "background-image"
                | "color"
                | "font-size"
                | "font-family"
                | "font-weight"
                | "font-style"
                | "line-height"
                | "text-align"
                | "text-decoration"
                | "text-decoration-line"
                | "white-space"
                | "flex-grow"
                | "flex-shrink"
                | "flex-basis"
                | "flex-direction"
                | "flex-wrap"
                | "align-items"
                | "align-self"
                | "justify-content"
                | "row-gap"
                | "column-gap"
                | "grid-template-columns"
                | "grid-template-rows"
                | "box-sizing"
                | "opacity"
                | "visibility"
                | "overflow"
                | "overflow-x"
                | "overflow-y"
        ) {
            return false;
        }
        if contains_variable(&value) || is_css_wide(&raw(&value).to_ascii_lowercase()) {
            return true;
        }
        apply_property(
            &name,
            &value,
            &mut ComputedStyle::default(),
            &ComputedStyle::default(),
            Viewport {
                width: 1024.0,
                height: 768.0,
            },
            16.0,
            base_url,
        )
    })
}

fn contains_variable(input: &[Component]) -> bool {
    input.iter().any(|c| {
        matches!(&c.kind, Kind::Function(name) if name == "var") || contains_variable(&c.children)
    })
}

fn quad(input: &[Component]) -> Option<[Vec<Component>; 4]> {
    let values = significant(input);
    match values.as_slice() {
        [a] => Some([
            vec![a.clone()],
            vec![a.clone()],
            vec![a.clone()],
            vec![a.clone()],
        ]),
        [a, b] => Some([
            vec![a.clone()],
            vec![b.clone()],
            vec![a.clone()],
            vec![b.clone()],
        ]),
        [a, b, c] => Some([
            vec![a.clone()],
            vec![b.clone()],
            vec![c.clone()],
            vec![b.clone()],
        ]),
        [a, b, c, d] => Some([
            vec![a.clone()],
            vec![b.clone()],
            vec![c.clone()],
            vec![d.clone()],
        ]),
        _ => None,
    }
}

fn expand_shorthand(name: &str, input: &[Component]) -> Vec<(String, Vec<Component>)> {
    if matches!(name, "margin" | "padding" | "inset" | "border-width") {
        let values = if contains_variable(input) {
            Some(std::array::from_fn(|_| input.to_vec()))
        } else {
            quad(input)
        };
        return values
            .map(|values| {
                ["top", "right", "bottom", "left"]
                    .into_iter()
                    .zip(values)
                    .map(|(side, value)| {
                        let name = match name {
                            "inset" => side.to_string(),
                            "border-width" => format!("border-{side}-width"),
                            _ => format!("{name}-{side}"),
                        };
                        (name, value)
                    })
                    .collect()
            })
            .unwrap_or_default();
    }
    if matches!(
        name,
        "margin-inline" | "padding-inline" | "margin-block" | "padding-block"
    ) {
        let values = significant(input);
        if values.is_empty() || values.len() > 2 {
            return Vec::new();
        }
        let (prefix, axis) = name.split_once('-').expect("known shorthand");
        let sides = if axis == "inline" {
            ["left", "right"]
        } else {
            ["top", "bottom"]
        };
        return sides
            .into_iter()
            .enumerate()
            .map(|(i, side)| {
                (
                    format!("{prefix}-{side}"),
                    vec![values[i.min(values.len() - 1)].clone()],
                )
            })
            .collect();
    }
    if name == "gap" {
        let values = significant(input);
        if values.is_empty() || values.len() > 2 {
            return Vec::new();
        }
        return vec![
            ("row-gap".into(), vec![values[0].clone()]),
            (
                "column-gap".into(),
                vec![values.last().expect("not empty").clone()],
            ),
        ];
    }
    if name == "flex-flow" {
        let mut output = vec![
            ("flex-direction".into(), tokenize("row")),
            ("flex-wrap".into(), tokenize("nowrap")),
        ];
        for value in significant(input) {
            let target = if ["row", "column", "row-reverse", "column-reverse"]
                .iter()
                .any(|name| is_ident(&value, name))
            {
                "flex-direction"
            } else {
                "flex-wrap"
            };
            output.push((target.into(), vec![value]));
        }
        return output;
    }
    if name == "flex" {
        let value = raw(input).to_ascii_lowercase();
        let values = significant(input);
        if value == "none" {
            return vec![
                ("flex-grow".into(), tokenize("0")),
                ("flex-shrink".into(), tokenize("0")),
                ("flex-basis".into(), tokenize("auto")),
            ];
        }
        if value == "auto" {
            return vec![
                ("flex-grow".into(), tokenize("1")),
                ("flex-shrink".into(), tokenize("1")),
                ("flex-basis".into(), tokenize("auto")),
            ];
        }
        if values.is_empty() || values.len() > 3 {
            return Vec::new();
        }
        if is_css_wide(&value) || contains_variable(input) {
            return ["flex-grow", "flex-shrink", "flex-basis"]
                .into_iter()
                .map(|name| (name.into(), input.to_vec()))
                .collect();
        }
        let mut grow = tokenize("1");
        let mut shrink = tokenize("1");
        let mut basis = tokenize("0%");
        let mut number_count = 0;
        for value in values {
            if matches!(value.kind, Kind::Number(_)) && number_count < 2 {
                if number_count == 0 {
                    grow = vec![value];
                } else {
                    shrink = vec![value];
                }
                number_count += 1;
            } else {
                basis = vec![value];
            }
        }
        return vec![
            ("flex-grow".into(), grow),
            ("flex-shrink".into(), shrink),
            ("flex-basis".into(), basis),
        ];
    }
    if name == "border"
        || ["border-top", "border-right", "border-bottom", "border-left"].contains(&name)
    {
        let mut width = tokenize("medium");
        let mut color = tokenize("currentColor");
        let mut style = "none";
        let universal = raw(input);
        if is_css_wide(&universal) || contains_variable(input) {
            width = input.to_vec();
            color = input.to_vec();
        } else {
            for value in significant(input) {
                if [
                    "solid", "dashed", "dotted", "double", "groove", "ridge", "inset", "outset",
                    "none", "hidden",
                ]
                .iter()
                .any(|s| is_ident(&value, s))
                {
                    style = if is_ident(&value, "none") || is_ident(&value, "hidden") {
                        "none"
                    } else {
                        "solid"
                    };
                } else if matches!(value.kind, Kind::Dimension(_, _) | Kind::Number(_))
                    || ["thin", "medium", "thick"]
                        .iter()
                        .any(|s| is_ident(&value, s))
                {
                    width = vec![value];
                } else {
                    color = vec![value];
                }
            }
            if style == "none" {
                width = tokenize("0");
            }
        }
        let mut output = if name == "border" {
            expand_shorthand("border-width", &width)
        } else {
            vec![(format!("{name}-width"), width)]
        };
        output.push(("border-color".into(), color));
        return output;
    }
    if name == "background" {
        if is_css_wide(&raw(input)) || contains_variable(input) {
            return vec![
                ("background-color".into(), input.to_vec()),
                ("background-image".into(), input.to_vec()),
            ];
        }
        let mut output = vec![
            ("background-color".into(), tokenize("transparent")),
            ("background-image".into(), tokenize("none")),
        ];
        for value in significant(input) {
            if parse_color(std::slice::from_ref(&value), Color::BLACK).is_some() {
                output.push(("background-color".into(), vec![value]));
            } else if matches!(&value.kind, Kind::Function(name) if name == "url")
                || value.raw.starts_with("url(")
            {
                output.push(("background-image".into(), vec![value]));
            }
        }
        return output;
    }
    if name == "font" {
        if is_css_wide(&raw(input)) || contains_variable(input) {
            return [
                "font-style",
                "font-weight",
                "font-size",
                "line-height",
                "font-family",
            ]
            .into_iter()
            .map(|name| (name.into(), input.to_vec()))
            .collect();
        }
        let values = significant(input);
        let Some(index) = values.iter().position(|v| {
            matches!(v.kind, Kind::Dimension(_, _) | Kind::Percent(_))
                || [
                    "xx-small", "x-small", "small", "medium", "large", "x-large", "xx-large",
                ]
                .iter()
                .any(|n| is_ident(v, n))
        }) else {
            return Vec::new();
        };
        let mut output = vec![
            ("font-style".into(), tokenize("normal")),
            ("font-weight".into(), tokenize("normal")),
            ("line-height".into(), tokenize("normal")),
        ];
        for value in &values[..index] {
            if is_ident(value, "italic") || is_ident(value, "oblique") {
                output.push(("font-style".into(), vec![value.clone()]));
            } else if is_ident(value, "bold") || matches!(value.kind, Kind::Number(_)) {
                output.push(("font-weight".into(), vec![value.clone()]));
            }
        }
        output.push(("font-size".into(), vec![values[index].clone()]));
        let mut family = index + 1;
        if values
            .get(family)
            .is_some_and(|v| matches!(v.kind, Kind::Delim('/')))
        {
            if let Some(height) = values.get(family + 1) {
                output.push(("line-height".into(), vec![height.clone()]));
            }
            family += 2;
        }
        if family < values.len() {
            output.push((
                "font-family".into(),
                tokenize(
                    &values[family..]
                        .iter()
                        .map(|c| c.raw.as_str())
                        .collect::<Vec<_>>()
                        .join(" "),
                ),
            ));
        }
        return output;
    }
    vec![(name.to_string(), input.to_vec())]
}

fn media_matches(input: &[Component], viewport: Viewport) -> bool {
    input.split(|c| matches!(c.kind, Kind::Comma)).any(|query| {
        let tokens = significant(query);
        if tokens.is_empty() {
            return false;
        }
        let negated = is_ident(&tokens[0], "not");
        let mut result = true;
        for token in &tokens {
            match &token.kind {
                Kind::Ident(v)
                    if ["all", "screen", "and", "only", "not"]
                        .contains(&v.to_ascii_lowercase().as_str()) => {}
                Kind::Block('(') => {
                    let condition = significant(&token.children);
                    if let [feature, Component {
                        kind: Kind::Colon, ..
                    }, value] = condition.as_slice()
                    {
                        let name = raw(std::slice::from_ref(feature)).to_ascii_lowercase();
                        let size = parse_length(std::slice::from_ref(value), 16.0, 16.0, viewport)
                            .and_then(|v| v.resolve(0.0));
                        result &= match name.as_str() {
                            "min-width" => size.is_some_and(|v| viewport.width >= v),
                            "max-width" => size.is_some_and(|v| viewport.width <= v),
                            "width" => size.is_some_and(|v| viewport.width == v),
                            "min-height" => size.is_some_and(|v| viewport.height >= v),
                            "max-height" => size.is_some_and(|v| viewport.height <= v),
                            "height" => size.is_some_and(|v| viewport.height == v),
                            "orientation" => {
                                (is_ident(value, "landscape") && viewport.width > viewport.height)
                                    || (is_ident(value, "portrait")
                                        && viewport.height >= viewport.width)
                            }
                            _ => false,
                        };
                    } else {
                        result = false;
                    }
                }
                _ => result = false,
            }
        }
        if negated {
            !result
        } else {
            result
        }
    })
}

fn resolve_variable(
    name: &str,
    properties: &BTreeMap<String, Vec<Component>>,
    stack: &mut HashSet<String>,
    depth: usize,
) -> Option<Vec<Component>> {
    if depth >= MAX_VARIABLE_DEPTH || !stack.insert(name.to_string()) {
        return None;
    }
    let value = properties
        .get(name)
        .and_then(|v| resolve_value(v, properties, stack, depth + 1));
    stack.remove(name);
    value
}

fn resolve_value(
    input: &[Component],
    properties: &BTreeMap<String, Vec<Component>>,
    stack: &mut HashSet<String>,
    depth: usize,
) -> Option<Vec<Component>> {
    if depth >= MAX_VARIABLE_DEPTH {
        return None;
    }
    let mut output = Vec::new();
    let mut bytes = 0;
    for component in input {
        if matches!(&component.kind, Kind::Function(name) if name == "var") {
            let comma = component
                .children
                .iter()
                .position(|c| matches!(c.kind, Kind::Comma));
            let name = raw(&component.children[..comma.unwrap_or(component.children.len())]);
            if !name.starts_with("--") {
                return None;
            }
            let resolved = resolve_variable(&name, properties, stack, depth + 1).or_else(|| {
                comma.and_then(|index| {
                    resolve_value(
                        &component.children[index + 1..],
                        properties,
                        stack,
                        depth + 1,
                    )
                })
            })?;
            bytes += resolved.iter().map(|c| c.raw.len()).sum::<usize>();
            if output.len() + resolved.len() > MAX_RESOLVED_COMPONENTS || bytes > MAX_RESOLVED_BYTES
            {
                return None;
            }
            output.extend(resolved);
        } else if matches!(component.kind, Kind::Function(_) | Kind::Block(_)) {
            let children = resolve_value(&component.children, properties, stack, depth + 1)?;
            let mut clone = component.clone();
            clone.raw = match &clone.kind {
                Kind::Function(name) => format!("{name}({})", raw(&children)),
                Kind::Block(open) => format!(
                    "{open}{}{}",
                    raw(&children),
                    match open {
                        '(' => ')',
                        '[' => ']',
                        _ => '}',
                    }
                ),
                _ => unreachable!(),
            };
            bytes += clone.raw.len();
            clone.children = children;
            output.push(clone);
        } else {
            bytes += component.raw.len();
            output.push(component.clone());
        }
        if output.len() > MAX_RESOLVED_COMPONENTS || bytes > MAX_RESOLVED_BYTES {
            return None;
        }
    }
    Some(output)
}

fn is_css_wide(value: &str) -> bool {
    matches!(value, "inherit" | "initial" | "unset")
}

fn push_diagnostic(diagnostics: &mut Vec<String>, value: String) {
    if diagnostics.len() < 256 && !diagnostics.contains(&value) {
        diagnostics.push(value);
    }
}
fn inherited(name: &str) -> bool {
    matches!(
        name,
        "color"
            | "font-size"
            | "line-height"
            | "font-weight"
            | "font-family"
            | "font-style"
            | "text-align"
            | "white-space"
            | "visibility"
    )
}

#[allow(clippy::too_many_arguments)]
fn apply_winner(
    name: &str,
    winner: &Winner,
    custom: &BTreeMap<String, Vec<Component>>,
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    initial: &ComputedStyle,
    viewport: Viewport,
    root_font: f32,
    diagnostics: &mut Vec<String>,
) {
    let value = resolve_value(&winner.value, custom, &mut HashSet::new(), 0);
    let Some(mut value) = value else {
        copy_property(name, style, if inherited(name) { parent } else { initial });
        push_diagnostic(
            diagnostics,
            format!("Invalid variable substitution for {name}"),
        );
        return;
    };
    if let Some(shorthand) = &winner.deferred {
        if shorthand != name {
            let expanded = expand_shorthand(shorthand, &value);
            // Shorthands first reset their longhands, then override the values
            // explicitly present in the declaration. Keep the same last-value
            // behavior as cascade(), including after var() substitution.
            let Some((_, expanded_value)) = expanded
                .into_iter()
                .rev()
                .find(|(property, _)| property == name)
            else {
                copy_property(name, style, if inherited(name) { parent } else { initial });
                return;
            };
            value = expanded_value;
        }
    }
    let keyword = raw(&value).to_ascii_lowercase();
    if is_css_wide(&keyword) {
        let source = if keyword == "inherit" || (keyword == "unset" && inherited(name)) {
            parent
        } else {
            initial
        };
        copy_property(name, style, source);
        if name == "font-size" || name == "line-height" {
            refresh_line_height(style);
        }
        return;
    }
    if !apply_property(
        name,
        &value,
        style,
        parent,
        viewport,
        root_font,
        &winner.base_url,
    ) {
        push_diagnostic(
            diagnostics,
            format!(
                "Unsupported or invalid CSS declaration: {name}: {}",
                raw(&value).chars().take(256).collect::<String>()
            ),
        );
    }
}

fn refresh_line_height(style: &mut ComputedStyle) {
    if let Some(factor) = style.line_height_factor {
        style.line_height = factor * style.font_size;
    }
}

fn copy_property(name: &str, target: &mut ComputedStyle, source: &ComputedStyle) {
    macro_rules! copy { ($($property:literal => $field:ident),* $(,)?) => { match name {
        $($property => target.$field = source.$field.clone(),)*
        "line-height" => { target.line_height = source.line_height; target.line_height_factor = source.line_height_factor; },
        "margin-top" => target.margin.top = source.margin.top, "margin-right" => target.margin.right = source.margin.right,
        "margin-bottom" => target.margin.bottom = source.margin.bottom, "margin-left" => target.margin.left = source.margin.left,
        "padding-top" => target.padding.top = source.padding.top, "padding-right" => target.padding.right = source.padding.right,
        "padding-bottom" => target.padding.bottom = source.padding.bottom, "padding-left" => target.padding.left = source.padding.left,
        "border-top-width" => target.border_width.top = source.border_width.top, "border-right-width" => target.border_width.right = source.border_width.right,
        "border-bottom-width" => target.border_width.bottom = source.border_width.bottom, "border-left-width" => target.border_width.left = source.border_width.left,
        "top" => target.inset.top = source.inset.top, "right" => target.inset.right = source.inset.right,
        "bottom" => target.inset.bottom = source.inset.bottom, "left" => target.inset.left = source.inset.left,
        _ => {},
    } } }
    copy!("display" => display, "position" => position, "width" => width, "height" => height,
        "min-width" => min_width, "min-height" => min_height, "max-width" => max_width, "max-height" => max_height,
        "color" => color, "background-color" => background, "background-image" => background_image,
        "border-color" => border_color, "border-radius" => border_radius, "font-size" => font_size,
        "font-weight" => font_weight, "font-family" => font_family, "font-style" => italic, "text-decoration" => underline,
        "text-decoration-line" => underline, "text-align" => text_align, "white-space" => white_space,
        "flex-direction" => flex_direction, "flex-wrap" => flex_wrap, "flex-grow" => flex_grow,
        "flex-shrink" => flex_shrink, "flex-basis" => flex_basis, "align-items" => align_items,
        "justify-content" => justify_content, "row-gap" => row_gap, "column-gap" => column_gap,
        "grid-template-columns" => grid_columns, "grid-template-rows" => grid_rows,
        "overflow" => overflow, "overflow-x" => overflow, "overflow-y" => overflow,
        "box-sizing" => box_sizing, "opacity" => opacity, "visibility" => visibility);
}

fn number(input: &[Component]) -> Option<f32> {
    match significant(input).as_slice() {
        [Component {
            kind: Kind::Number(value),
            ..
        }] if value.is_finite() => Some(*value),
        _ => None,
    }
}

fn parse_length(input: &[Component], em: f32, rem: f32, viewport: Viewport) -> Option<Length> {
    let values = significant(input);
    let [value] = values.as_slice() else {
        return None;
    };
    match &value.kind {
        Kind::Ident(v) if v.eq_ignore_ascii_case("auto") || v.eq_ignore_ascii_case("none") => {
            Some(Length::Auto)
        }
        Kind::Number(v) if *v == 0.0 => Some(Length::Px(0.0)),
        Kind::Percent(v) if v.is_finite() => Some(Length::Percent(*v)),
        Kind::Dimension(v, unit) if v.is_finite() => {
            let factor = match unit.as_str() {
                "px" => 1.0,
                "em" => em,
                "rem" => rem,
                "ex" | "ch" => em * 0.5,
                "vw" => viewport.width / 100.0,
                "vh" => viewport.height / 100.0,
                "vmin" => viewport.width.min(viewport.height) / 100.0,
                "vmax" => viewport.width.max(viewport.height) / 100.0,
                "pt" => 96.0 / 72.0,
                "pc" => 16.0,
                "in" => 96.0,
                "cm" => 96.0 / 2.54,
                "mm" => 96.0 / 25.4,
                "q" => 96.0 / 101.6,
                _ => return None,
            };
            let pixels = v * factor;
            pixels.is_finite().then_some(Length::Px(pixels))
        }
        Kind::Function(name) if name == "calc" => parse_calc(&value.children, em, rem, viewport),
        Kind::Function(name) if ["min", "max", "clamp"].contains(&name.as_str()) => {
            let values: Option<Vec<f32>> = value
                .children
                .split(|c| matches!(c.kind, Kind::Comma))
                .map(|part| {
                    parse_length(part, em, rem, viewport).and_then(|v| match v {
                        Length::Px(v) => Some(v),
                        _ => None,
                    })
                })
                .collect();
            let values = values?;
            let result = match (name.as_str(), values.as_slice()) {
                ("clamp", [min, preferred, max]) => preferred.min(*max).max(*min),
                ("min", [first, rest @ ..]) => rest.iter().copied().fold(*first, f32::min),
                ("max", [first, rest @ ..]) => rest.iter().copied().fold(*first, f32::max),
                _ => return None,
            };
            Some(Length::Px(result))
        }
        _ => None,
    }
}

fn parse_calc(input: &[Component], em: f32, rem: f32, viewport: Viewport) -> Option<Length> {
    let values = significant(input);
    if values.is_empty() {
        return None;
    }
    let mut result = parse_length(&values[..1], em, rem, viewport)?;
    let mut cursor = 1;
    while cursor < values.len() {
        let operator = match values[cursor].kind {
            Kind::Delim(v) => v,
            _ => return None,
        };
        let term = values.get(cursor + 1)?;
        result = if operator == '*' || operator == '/' {
            let factor = number(std::slice::from_ref(term))?;
            if operator == '/' && factor == 0.0 {
                return None;
            }
            let factor = if operator == '/' {
                1.0 / factor
            } else {
                factor
            };
            match result {
                Length::Px(v) => Length::Px(v * factor),
                Length::Percent(v) => Length::Percent(v * factor),
                _ => return None,
            }
        } else {
            let term = parse_length(std::slice::from_ref(term), em, rem, viewport)?;
            let sign = match operator {
                '+' => 1.0,
                '-' => -1.0,
                _ => return None,
            };
            match (result, term) {
                (Length::Px(a), Length::Px(b)) => Length::Px(a + sign * b),
                (Length::Percent(a), Length::Percent(b)) => Length::Percent(a + sign * b),
                _ => return None,
            }
        };
        cursor += 2;
    }
    match result {
        Length::Px(v) | Length::Percent(v) if !v.is_finite() => None,
        _ => Some(result),
    }
}

fn byte(value: f32) -> u8 {
    value.round().clamp(0.0, 255.0) as u8
}
fn parse_color(input: &[Component], current: Color) -> Option<Color> {
    let values = significant(input);
    let [value] = values.as_slice() else {
        return None;
    };
    match &value.kind {
        Kind::Ident(v) if v.eq_ignore_ascii_case("currentcolor") => Some(current),
        Kind::Ident(v) if v.eq_ignore_ascii_case("transparent") => Some(Color::TRANSPARENT),
        Kind::Ident(v) => cssparser::color::parse_named_color(v)
            .ok()
            .map(|(r, g, b)| Color { r, g, b, a: 255 }),
        Kind::Hash(v) => {
            let digits: Option<Vec<_>> =
                v.chars().map(|c| c.to_digit(16).map(|v| v as u8)).collect();
            let digits = digits?;
            match digits.as_slice() {
                [r, g, b] => Some(Color {
                    r: r * 17,
                    g: g * 17,
                    b: b * 17,
                    a: 255,
                }),
                [r, g, b, a] => Some(Color {
                    r: r * 17,
                    g: g * 17,
                    b: b * 17,
                    a: a * 17,
                }),
                [r1, r2, g1, g2, b1, b2] => Some(Color {
                    r: r1 * 16 + r2,
                    g: g1 * 16 + g2,
                    b: b1 * 16 + b2,
                    a: 255,
                }),
                [r1, r2, g1, g2, b1, b2, a1, a2] => Some(Color {
                    r: r1 * 16 + r2,
                    g: g1 * 16 + g2,
                    b: b1 * 16 + b2,
                    a: a1 * 16 + a2,
                }),
                _ => None,
            }
        }
        Kind::Function(name) if ["rgb", "rgba", "hsl", "hsla"].contains(&name.as_str()) => {
            let args: Vec<_> = significant(&value.children)
                .into_iter()
                .filter(|c| !matches!(c.kind, Kind::Comma | Kind::Delim('/')))
                .collect();
            if !(3..=4).contains(&args.len()) {
                return None;
            }
            let alpha = if let Some(value) = args.get(3) {
                match value.kind {
                    Kind::Number(v) => byte(v * 255.0),
                    Kind::Percent(v) => byte(v * 2.55),
                    _ => return None,
                }
            } else {
                255
            };
            if name.starts_with("rgb") {
                let channels: Option<Vec<u8>> = args[..3]
                    .iter()
                    .map(|c| match c.kind {
                        Kind::Number(v) if v.is_finite() => Some(byte(v)),
                        Kind::Percent(v) if v.is_finite() => Some(byte(v * 2.55)),
                        _ => None,
                    })
                    .collect();
                let channels = channels?;
                Some(Color {
                    r: channels[0],
                    g: channels[1],
                    b: channels[2],
                    a: alpha,
                })
            } else {
                let hue = match &args[0].kind {
                    Kind::Number(v) => *v,
                    Kind::Dimension(v, unit) => match unit.as_str() {
                        "deg" => *v,
                        "rad" => v.to_degrees(),
                        "turn" => v * 360.0,
                        "grad" => v * 0.9,
                        _ => return None,
                    },
                    _ => return None,
                };
                let (Kind::Percent(s), Kind::Percent(l)) = (&args[1].kind, &args[2].kind) else {
                    return None;
                };
                if !hue.is_finite() || !s.is_finite() || !l.is_finite() {
                    return None;
                }
                let hue = hue.rem_euclid(360.0) / 60.0;
                let s = (s / 100.0).clamp(0.0, 1.0);
                let l = (l / 100.0).clamp(0.0, 1.0);
                let chroma = (1.0 - (2.0 * l - 1.0).abs()) * s;
                let x = chroma * (1.0 - (hue.rem_euclid(2.0) - 1.0).abs());
                let (r, g, b) = match hue as u8 {
                    0 => (chroma, x, 0.0),
                    1 => (x, chroma, 0.0),
                    2 => (0.0, chroma, x),
                    3 => (0.0, x, chroma),
                    4 => (x, 0.0, chroma),
                    _ => (chroma, 0.0, x),
                };
                let m = l - chroma / 2.0;
                Some(Color {
                    r: byte((r + m) * 255.0),
                    g: byte((g + m) * 255.0),
                    b: byte((b + m) * 255.0),
                    a: alpha,
                })
            }
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_property(
    name: &str,
    value: &[Component],
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    viewport: Viewport,
    root_font: f32,
    base_url: &Url,
) -> bool {
    let keyword = raw(value).to_ascii_lowercase();
    let length = || parse_length(value, style.font_size, root_font, viewport);
    let pixels = || length().and_then(|l| l.resolve(style.font_size));
    macro_rules! enum_value { ($field:ident, $($keyword:literal => $variant:expr),+ $(,)?) => {{
        style.$field = match keyword.as_str() { $($keyword => $variant,)+ _ => return false }; true
    }} }
    match name {
        "display" => {
            enum_value!(display, "none" => Display::None, "block" => Display::Block, "flow-root" => Display::Block,
            "inline" => Display::Inline, "inline-block" => Display::InlineBlock, "flex" => Display::Flex, "inline-flex" => Display::Flex,
            "grid" => Display::Grid, "inline-grid" => Display::Grid)
        }
        "position" => {
            enum_value!(position, "static" => Position::Static, "relative" => Position::Relative, "absolute" => Position::Absolute, "fixed" => Position::Fixed)
        }
        "width" | "height" | "min-width" | "min-height" | "max-width" | "max-height"
        | "flex-basis" => {
            let Some(size) = length() else {
                return false;
            };
            if matches!(size, Length::Px(v) | Length::Percent(v) if v < 0.0) {
                return false;
            }
            match name {
                "width" => style.width = size,
                "height" => style.height = size,
                "min-width" => style.min_width = size,
                "min-height" => style.min_height = size,
                "max-width" => style.max_width = size,
                "max-height" => style.max_height = size,
                _ => style.flex_basis = size,
            }
            true
        }
        "top" | "right" | "bottom" | "left" => {
            let Some(size) = length() else {
                return false;
            };
            match name {
                "top" => style.inset.top = size,
                "right" => style.inset.right = size,
                "bottom" => style.inset.bottom = size,
                _ => style.inset.left = size,
            };
            true
        }
        "margin-top" | "margin-right" | "margin-bottom" | "margin-left" | "padding-top"
        | "padding-right" | "padding-bottom" | "padding-left" => {
            let Some(size) = length() else {
                return false;
            };
            if name.starts_with("padding")
                && (matches!(size, Length::Auto)
                    || matches!(size, Length::Px(v) | Length::Percent(v) if v < 0.0))
            {
                return false;
            }
            let edge = if name.starts_with("margin") {
                &mut style.margin
            } else {
                &mut style.padding
            };
            match name.rsplit('-').next() {
                Some("top") => edge.top = size,
                Some("right") => edge.right = size,
                Some("bottom") => edge.bottom = size,
                _ => edge.left = size,
            };
            true
        }
        "border-top-width" | "border-right-width" | "border-bottom-width" | "border-left-width" => {
            let size = match keyword.as_str() {
                "thin" => Some(1.0),
                "medium" => Some(3.0),
                "thick" => Some(5.0),
                _ => pixels(),
            };
            let Some(size) = size.filter(|s| *s >= 0.0) else {
                return false;
            };
            match name {
                "border-top-width" => style.border_width.top = size,
                "border-right-width" => style.border_width.right = size,
                "border-bottom-width" => style.border_width.bottom = size,
                _ => style.border_width.left = size,
            };
            true
        }
        "border-radius" => {
            // Uniform radii are represented by the first corner; distinct corner radii
            // cannot be encoded by the current display-list contract.
            let values = significant(value);
            let Some(first) = values.first() else {
                return false;
            };
            let Some(size) = parse_length(
                std::slice::from_ref(first),
                style.font_size,
                root_font,
                viewport,
            )
            .and_then(|l| l.resolve(style.font_size)) else {
                return false;
            };
            if size < 0.0 {
                return false;
            }
            style.border_radius = size;
            true
        }
        "color" | "background-color" | "border-color" => {
            let current = if name == "color" {
                parent.color
            } else {
                style.color
            };
            let Some(color) = parse_color(value, current) else {
                return false;
            };
            match name {
                "color" => style.color = color,
                "background-color" => style.background = color,
                _ => style.border_color = color,
            };
            true
        }
        "background-image" => {
            if keyword == "none" {
                style.background_image = None;
                return true;
            }
            let values = significant(value);
            let [item] = values.as_slice() else {
                return false;
            };
            // URL syntax itself is tokenized by cssparser (including escaped URLs).
            let mut input = ParserInput::new(&item.raw);
            let mut parser = Parser::new(&mut input);
            let Ok(url) = parser.expect_url() else {
                return false;
            };
            let Ok(url) = base_url.join(&url) else {
                return false;
            };
            if !matches!(url.scheme(), "https" | "http" | "data") {
                return false;
            }
            style.background_image = Some(url.to_string());
            true
        }
        "font-size" => {
            let size = match keyword.as_str() {
                "xx-small" => Some(9.0),
                "x-small" => Some(10.0),
                "small" => Some(13.0),
                "medium" => Some(16.0),
                "large" => Some(18.0),
                "x-large" => Some(24.0),
                "xx-large" => Some(32.0),
                "smaller" => Some(parent.font_size / 1.2),
                "larger" => Some(parent.font_size * 1.2),
                _ => parse_length(value, parent.font_size, root_font, viewport)
                    .and_then(|l| l.resolve(parent.font_size)),
            };
            let Some(size) = size.filter(|v| *v >= 0.0 && v.is_finite()) else {
                return false;
            };
            style.font_size = size.min(4096.0);
            refresh_line_height(style);
            true
        }
        "line-height" => {
            if keyword == "normal" {
                style.line_height_factor = Some(1.2);
                refresh_line_height(style);
                return true;
            }
            if let Some(factor) = number(value).filter(|v| *v >= 0.0) {
                style.line_height_factor = Some(factor);
                refresh_line_height(style);
                return true;
            }
            let Some(size) = pixels().filter(|v| *v >= 0.0) else {
                return false;
            };
            style.line_height = size;
            style.line_height_factor = None;
            true
        }
        "font-weight" => {
            let weight = match keyword.as_str() {
                "normal" => Some(400.0),
                "bold" => Some(700.0),
                "bolder" => Some(if parent.font_weight < 350 {
                    400.0
                } else if parent.font_weight < 550 {
                    700.0
                } else {
                    900.0
                }),
                "lighter" => Some(if parent.font_weight < 550 {
                    100.0
                } else if parent.font_weight < 750 {
                    400.0
                } else {
                    700.0
                }),
                _ => number(value),
            };
            let Some(weight) = weight.filter(|v| (1.0..=1000.0).contains(v)) else {
                return false;
            };
            style.font_weight = weight.round() as u16;
            true
        }
        "font-family" => {
            if raw(value).is_empty() {
                return false;
            }
            style.font_family = raw(value);
            true
        }
        "font-style" => {
            match keyword.as_str() {
                "italic" | "oblique" => style.italic = true,
                "normal" => style.italic = false,
                _ => return false,
            };
            true
        }
        "text-decoration" | "text-decoration-line" => {
            let values = significant(value);
            if !values.iter().all(|v| {
                [
                    "none",
                    "underline",
                    "overline",
                    "line-through",
                    "solid",
                    "dashed",
                    "dotted",
                    "wavy",
                    "double",
                ]
                .iter()
                .any(|n| is_ident(v, n))
                    || parse_color(std::slice::from_ref(v), style.color).is_some()
            }) {
                return false;
            }
            style.underline = values.iter().any(|v| is_ident(v, "underline"));
            true
        }
        "text-align" => {
            enum_value!(text_align, "left" => TextAlign::Left, "start" => TextAlign::Left, "center" => TextAlign::Center, "right" => TextAlign::Right, "end" => TextAlign::Right)
        }
        "white-space" => {
            enum_value!(white_space, "normal" => WhiteSpace::Normal, "pre" => WhiteSpace::Pre, "pre-wrap" => WhiteSpace::PreWrap, "break-spaces" => WhiteSpace::PreWrap, "nowrap" => WhiteSpace::NoWrap)
        }
        "flex-direction" => {
            enum_value!(flex_direction, "row" => FlexDirection::Row, "column" => FlexDirection::Column, "row-reverse" => FlexDirection::RowReverse, "column-reverse" => FlexDirection::ColumnReverse)
        }
        "flex-wrap" => {
            match keyword.as_str() {
                "nowrap" => style.flex_wrap = false,
                "wrap" | "wrap-reverse" => style.flex_wrap = true,
                _ => return false,
            };
            true
        }
        "flex-grow" | "flex-shrink" => {
            let Some(number) = number(value).filter(|v| *v >= 0.0) else {
                return false;
            };
            if name == "flex-grow" {
                style.flex_grow = number;
            } else {
                style.flex_shrink = number;
            }
            true
        }
        "align-items" | "align-self" => {
            enum_value!(align_items, "start" => AlignItems::Start, "flex-start" => AlignItems::Start, "end" => AlignItems::End, "flex-end" => AlignItems::End, "center" => AlignItems::Center, "stretch" => AlignItems::Stretch, "normal" => AlignItems::Stretch)
        }
        "justify-content" => {
            enum_value!(justify_content, "start" => JustifyContent::Start, "flex-start" => JustifyContent::Start, "end" => JustifyContent::End, "flex-end" => JustifyContent::End, "center" => JustifyContent::Center, "space-between" => JustifyContent::SpaceBetween, "space-around" => JustifyContent::SpaceAround, "space-evenly" => JustifyContent::SpaceEvenly, "normal" => JustifyContent::Start)
        }
        "row-gap" | "column-gap" => {
            let size = if keyword == "normal" {
                Some(0.0)
            } else {
                pixels()
            };
            let Some(size) = size.filter(|s| *s >= 0.0) else {
                return false;
            };
            if name == "row-gap" {
                style.row_gap = size;
            } else {
                style.column_gap = size;
            }
            true
        }
        "grid-template-columns" | "grid-template-rows" => {
            let Some(tracks) = grid_tracks(value, style.font_size, root_font, viewport, 0) else {
                return false;
            };
            if name == "grid-template-columns" {
                style.grid_columns = tracks;
            } else {
                style.grid_rows = tracks;
            }
            true
        }
        "overflow" | "overflow-x" | "overflow-y" => {
            match keyword.as_str() {
                "visible" => style.overflow = false,
                "hidden" | "clip" | "scroll" | "auto" => style.overflow = true,
                _ => return false,
            };
            true
        }
        "opacity" => {
            let values = significant(value);
            let opacity = match values.as_slice() {
                [Component {
                    kind: Kind::Percent(v),
                    ..
                }] => Some(v / 100.0),
                _ => number(value),
            };
            let Some(opacity) = opacity else {
                return false;
            };
            style.opacity = opacity.clamp(0.0, 1.0);
            true
        }
        "visibility" => {
            match keyword.as_str() {
                "visible" => style.visibility = true,
                "hidden" | "collapse" => style.visibility = false,
                _ => return false,
            };
            true
        }
        "box-sizing" => {
            enum_value!(box_sizing, "content-box" => BoxSizing::ContentBox, "border-box" => BoxSizing::BorderBox)
        }
        _ => false,
    }
}

fn grid_tracks(
    input: &[Component],
    em: f32,
    rem: f32,
    viewport: Viewport,
    depth: usize,
) -> Option<Vec<Length>> {
    if depth > 8 {
        return None;
    }
    if raw(input) == "none" {
        return Some(Vec::new());
    }
    let mut output = Vec::new();
    for value in significant(input) {
        match &value.kind {
            Kind::Dimension(v, unit) if unit == "fr" && *v >= 0.0 && v.is_finite() => {
                output.push(Length::Fr(*v))
            }
            Kind::Function(name) if name == "repeat" => {
                let comma = value
                    .children
                    .iter()
                    .position(|v| matches!(v.kind, Kind::Comma))?;
                let count = number(&value.children[..comma])?;
                if count.fract() != 0.0 || !(1.0..=128.0).contains(&count) {
                    return None;
                }
                let repeated =
                    grid_tracks(&value.children[comma + 1..], em, rem, viewport, depth + 1)?;
                if repeated.len() * count as usize + output.len() > 128 {
                    return None;
                }
                for _ in 0..count as usize {
                    output.extend_from_slice(&repeated);
                }
            }
            Kind::Block('[') => {} // Named grid lines do not change track sizing.
            _ => {
                let length = parse_length(std::slice::from_ref(&value), em, rem, viewport)?;
                if matches!(length, Length::Px(v) | Length::Percent(v) if v < 0.0) {
                    return None;
                }
                output.push(length);
            }
        }
        if output.len() > 128 {
            return None;
        }
    }
    Some(output)
}

impl ComputedStyle {
    /// Read-only computed CSSOM values, including inherited custom properties.
    pub fn css_properties(&self) -> BTreeMap<String, String> {
        fn length(value: Length) -> String {
            match value {
                Length::Auto => "auto".into(),
                Length::Px(v) => format!("{v}px"),
                Length::Percent(v) => format!("{v}%"),
                Length::Fr(v) => format!("{v}fr"),
            }
        }
        fn color(c: Color) -> String {
            if c.a == 255 {
                format!("rgb({}, {}, {})", c.r, c.g, c.b)
            } else {
                format!(
                    "rgba({}, {}, {}, {})",
                    c.r,
                    c.g,
                    c.b,
                    f32::from(c.a) / 255.0
                )
            }
        }
        let mut map = self.custom_properties.clone();
        macro_rules! put {
            ($name:literal, $value:expr) => {
                map.insert($name.into(), $value.to_string());
            };
        }
        put!(
            "display",
            match self.display {
                Display::None => "none",
                Display::Block => "block",
                Display::Inline => "inline",
                Display::InlineBlock => "inline-block",
                Display::Flex => "flex",
                Display::Grid => "grid",
            }
        );
        put!(
            "position",
            match self.position {
                Position::Static => "static",
                Position::Relative => "relative",
                Position::Absolute => "absolute",
                Position::Fixed => "fixed",
            }
        );
        for (name, value) in [
            ("width", self.width),
            ("height", self.height),
            ("min-width", self.min_width),
            ("min-height", self.min_height),
            ("max-width", self.max_width),
            ("max-height", self.max_height),
            ("margin-top", self.margin.top),
            ("margin-right", self.margin.right),
            ("margin-bottom", self.margin.bottom),
            ("margin-left", self.margin.left),
            ("padding-top", self.padding.top),
            ("padding-right", self.padding.right),
            ("padding-bottom", self.padding.bottom),
            ("padding-left", self.padding.left),
            ("top", self.inset.top),
            ("right", self.inset.right),
            ("bottom", self.inset.bottom),
            ("left", self.inset.left),
            ("flex-basis", self.flex_basis),
        ] {
            map.insert(name.into(), length(value));
        }
        put!("color", color(self.color));
        put!("background-color", color(self.background));
        put!("border-color", color(self.border_color));
        put!(
            "background-image",
            self.background_image
                .as_ref()
                .map(|v| format!("url(\"{v}\")"))
                .unwrap_or_else(|| "none".into())
        );
        put!("font-size", format!("{}px", self.font_size));
        put!("font-family", &self.font_family);
        put!("font-weight", self.font_weight);
        put!("font-style", if self.italic { "italic" } else { "normal" });
        put!("line-height", format!("{}px", self.line_height));
        put!("opacity", self.opacity);
        put!(
            "visibility",
            if self.visibility { "visible" } else { "hidden" }
        );
        put!(
            "box-sizing",
            if self.box_sizing == BoxSizing::BorderBox {
                "border-box"
            } else {
                "content-box"
            }
        );
        put!(
            "white-space",
            match self.white_space {
                WhiteSpace::Normal => "normal",
                WhiteSpace::Pre => "pre",
                WhiteSpace::PreWrap => "pre-wrap",
                WhiteSpace::NoWrap => "nowrap",
            }
        );
        put!(
            "text-align",
            match self.text_align {
                TextAlign::Left => "left",
                TextAlign::Center => "center",
                TextAlign::Right => "right",
            }
        );
        put!(
            "text-decoration-line",
            if self.underline { "underline" } else { "none" }
        );
        put!("border-top-width", format!("{}px", self.border_width.top));
        put!(
            "border-right-width",
            format!("{}px", self.border_width.right)
        );
        put!(
            "border-bottom-width",
            format!("{}px", self.border_width.bottom)
        );
        put!("border-left-width", format!("{}px", self.border_width.left));
        put!("border-radius", format!("{}px", self.border_radius));
        put!("row-gap", format!("{}px", self.row_gap));
        put!("column-gap", format!("{}px", self.column_gap));
        put!("flex-grow", self.flex_grow);
        put!("flex-shrink", self.flex_shrink);
        put!(
            "flex-direction",
            match self.flex_direction {
                FlexDirection::Row => "row",
                FlexDirection::Column => "column",
                FlexDirection::RowReverse => "row-reverse",
                FlexDirection::ColumnReverse => "column-reverse",
            }
        );
        put!("flex-wrap", if self.flex_wrap { "wrap" } else { "nowrap" });
        put!("overflow", if self.overflow { "hidden" } else { "visible" });
        put!(
            "grid-template-columns",
            if self.grid_columns.is_empty() {
                "none".into()
            } else {
                self.grid_columns
                    .iter()
                    .copied()
                    .map(length)
                    .collect::<Vec<_>>()
                    .join(" ")
            }
        );
        put!(
            "grid-template-rows",
            if self.grid_rows.is_empty() {
                "none".into()
            } else {
                self.grid_rows
                    .iter()
                    .copied()
                    .map(length)
                    .collect::<Vec<_>>()
                    .join(" ")
            }
        );
        put!(
            "align-items",
            match self.align_items {
                AlignItems::Start => "start",
                AlignItems::End => "end",
                AlignItems::Center => "center",
                AlignItems::Stretch => "stretch",
            }
        );
        put!(
            "justify-content",
            match self.justify_content {
                JustifyContent::Start => "start",
                JustifyContent::End => "end",
                JustifyContent::Center => "center",
                JustifyContent::SpaceBetween => "space-between",
                JustifyContent::SpaceAround => "space-around",
                JustifyContent::SpaceEvenly => "space-evenly",
            }
        );
        map
    }
}
