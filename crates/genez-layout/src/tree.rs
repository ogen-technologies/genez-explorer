use crate::{
    text::{self, Span},
    LayoutBox, LayoutError, LayoutOutput, PaintCommand, Rect, TextMeasurer, MAX_LAYOUT_BOXES,
    MAX_PAINT_COMMANDS,
};
use genez_css::{self as css, Color, ComputedStyle, StyledDocument, Viewport};
use genez_dom::{DomDocument, NodeId, NodeKind};
use taffy::{prelude as tf, TaffyTree};

#[derive(Default, Clone, Copy, Debug)]
pub struct LayoutEngine;

#[derive(Clone, Debug)]
enum Context {
    Text(Vec<Span>, css::TextAlign),
    Image {
        url: String,
        alt: String,
        width: f32,
        height: f32,
    },
}

struct Built {
    taffy: tf::NodeId,
    node: NodeId,
    children: Vec<usize>,
    context: Option<Context>,
    anonymous: bool,
}

struct Builder<'a> {
    dom: &'a DomDocument,
    styled: &'a StyledDocument,
    measurer: &'a dyn TextMeasurer,
    tree: TaffyTree<Context>,
    built: Vec<Built>,
    diagnostics: Vec<String>,
}

impl LayoutEngine {
    pub fn layout(
        &self,
        dom: &DomDocument,
        styled: &StyledDocument,
        viewport: Viewport,
        measurer: &dyn TextMeasurer,
    ) -> Result<LayoutOutput, LayoutError> {
        dom.validate()
            .map_err(|error| LayoutError::Invalid(error.to_string()))?;
        if !viewport.width.is_finite()
            || !viewport.height.is_finite()
            || viewport.width <= 0.0
            || viewport.height <= 0.0
            || viewport.width > 32768.0
            || viewport.height > 32768.0
            || styled.styles.len() != dom.nodes.len()
        {
            return Err(LayoutError::Invalid(
                "finite viewport and one computed style per DOM node required".into(),
            ));
        }
        let mut builder = Builder {
            dom,
            styled,
            measurer,
            tree: TaffyTree::new(),
            built: Vec::new(),
            diagnostics: Vec::new(),
        };
        let root = builder
            .build(dom.root, true)?
            .ok_or_else(|| LayoutError::Invalid("missing document root".into()))?;
        let root_node = builder.built[root].taffy;
        let mut root_style = builder.tree.style(root_node).map_err(backend)?.clone();
        root_style.size.width = tf::Dimension::length(viewport.width);
        builder
            .tree
            .set_style(root_node, root_style)
            .map_err(backend)?;
        builder
            .tree
            .compute_layout_with_measure(
                root_node,
                tf::Size {
                    width: tf::AvailableSpace::Definite(viewport.width),
                    height: tf::AvailableSpace::MaxContent,
                },
                |known, available, _node, context, _style| {
                    measure(known, available, context, measurer)
                },
            )
            .map_err(backend)?;
        let mut output = LayoutOutput {
            viewport,
            width: viewport.width,
            height: viewport.height,
            boxes: Vec::new(),
            commands: Vec::new(),
            diagnostics: std::mem::take(&mut builder.diagnostics),
        };
        builder.paint(root, 0.0, 0.0, 1.0, None, &mut output)?;
        if output.commands.len() > MAX_PAINT_COMMANDS || output.boxes.len() > MAX_LAYOUT_BOXES {
            return Err(LayoutError::Limit);
        }
        Ok(output)
    }
}

impl Builder<'_> {
    fn style(&self, id: NodeId) -> &ComputedStyle {
        &self.styled.styles[id.0]
    }

    fn push(
        &mut self,
        node: NodeId,
        style: tf::Style,
        children: Vec<usize>,
        context: Option<Context>,
        anonymous: bool,
    ) -> Result<usize, LayoutError> {
        if self.built.len() >= MAX_LAYOUT_BOXES {
            return Err(LayoutError::Limit);
        }
        let child_ids: Vec<_> = children
            .iter()
            .map(|index| self.built[*index].taffy)
            .collect();
        let id = if let Some(context) = &context {
            self.tree.new_leaf_with_context(style, context.clone())
        } else {
            self.tree.new_with_children(style, &child_ids)
        }
        .map_err(backend)?;
        let index = self.built.len();
        self.built.push(Built {
            taffy: id,
            node,
            children,
            context,
            anonymous,
        });
        Ok(index)
    }

    fn build(&mut self, id: NodeId, root: bool) -> Result<Option<usize>, LayoutError> {
        let node = self
            .dom
            .get(id)
            .ok_or_else(|| LayoutError::Invalid("missing DOM node".into()))?;
        let mut style = self.style(id).clone();
        if root {
            style.display = css::Display::Block;
        }
        if style.display == css::Display::None
            || matches!(
                node.kind,
                NodeKind::Comment(_) | NodeKind::Doctype(_) | NodeKind::DocumentFragment
            )
        {
            return Ok(None);
        }
        if let Some(element) = self.dom.element(id) {
            if matches!(
                element.tag.as_str(),
                "script" | "style" | "head" | "template" | "iframe" | "object" | "embed"
            ) {
                return Ok(None);
            }
            if style.position == css::Position::Fixed {
                self.diagnostics.push("position:fixed currently uses the containing block; viewport-fixed composition is not implemented".into());
            }
            if element.tag == "img" {
                let width = element
                    .attr("width")
                    .and_then(|v| v.parse().ok())
                    .filter(|v: &f32| v.is_finite() && *v > 0.0)
                    .unwrap_or(300.0);
                let height = element
                    .attr("height")
                    .and_then(|v| v.parse().ok())
                    .filter(|v: &f32| v.is_finite() && *v > 0.0)
                    .unwrap_or(150.0);
                let mut taffy_style = convert(&style);
                taffy_style.item_is_replaced = true;
                if style.width == css::Length::Auto {
                    taffy_style.size.width = tf::Dimension::length(width);
                }
                if style.height == css::Length::Auto {
                    taffy_style.size.height = tf::Dimension::length(height);
                }
                let context = Context::Image {
                    url: element.attr("src").unwrap_or_default().into(),
                    alt: element.attr("alt").unwrap_or_default().into(),
                    width,
                    height,
                };
                return self
                    .push(id, taffy_style, vec![], Some(context), false)
                    .map(Some);
            }
        }
        let is_flex = matches!(style.display, css::Display::Flex | css::Display::Grid);
        let mut children = Vec::new();
        let mut inline = Vec::new();
        let ids = self.dom.children(id).to_vec();
        for child in ids {
            // A flex/grid element child establishes its own item box, even
            // when its specified display is inline. Only adjacent text becomes
            // an anonymous item; collapsed whitespace never creates an item.
            if self.is_inline(child) && !(is_flex && self.dom.element(child).is_some()) {
                self.inline_spans(child, 1.0, style.underline, &mut inline);
            } else {
                self.flush_inline(id, &mut inline, &style, &mut children)?;
                if let Some(built) = self.build(child, false)? {
                    children.push(built);
                }
            }
        }
        self.flush_inline(id, &mut inline, &style, &mut children)?;
        if self
            .dom
            .element(id)
            .is_some_and(|element| element.tag == "input")
            && children.is_empty()
        {
            let element = self.dom.element(id).expect("input element");
            let value = element
                .attr("value")
                .or_else(|| element.attr("placeholder"))
                .unwrap_or("");
            let span = Span {
                node: id,
                text: value.into(),
                style: style.clone(),
            };
            children.push(self.inline_leaf(id, vec![span], &style)?);
        }
        let mut taffy_style = convert(&style);
        if style.display == css::Display::InlineBlock && style.width == css::Length::Auto {
            let content = self.dom.text_content(id);
            let width = self.measurer.width(&content, &style).max(style.font_size)
                + style.padding.left.resolve(0.0).unwrap_or(0.0)
                + style.padding.right.resolve(0.0).unwrap_or(0.0);
            taffy_style.size.width = tf::Dimension::length(width.min(32768.0));
            self.diagnostics.push("Inline-block boxes participate as atomic block items outside flex/grid; full inline replaced-element formatting remains unsupported".into());
        }
        self.push(id, taffy_style, children, None, false).map(Some)
    }

    fn is_inline(&self, id: NodeId) -> bool {
        matches!(&self.dom.get(id).map(|n| &n.kind), Some(NodeKind::Text(_)))
            || self
                .dom
                .element(id)
                .is_some_and(|_| self.style(id).display == css::Display::Inline)
    }

    fn inline_spans(&self, root: NodeId, opacity: f32, underline: bool, spans: &mut Vec<Span>) {
        let mut stack = vec![(root, opacity, underline)];
        while let Some((id, opacity, underline)) = stack.pop() {
            let Some(node) = self.dom.get(id) else {
                continue;
            };
            let style = self.style(id);
            if style.display == css::Display::None {
                continue;
            }
            match &node.kind {
                NodeKind::Text(text) => {
                    let target = node
                        .parent
                        .filter(|id| self.dom.element(*id).is_some())
                        .unwrap_or(root);
                    let mut style = style.clone();
                    style.opacity *= opacity;
                    style.underline |= underline;
                    spans.push(Span {
                        node: target,
                        text: text.clone(),
                        style,
                    });
                }
                NodeKind::Element(element)
                    if !matches!(
                        element.tag.as_str(),
                        "script" | "style" | "head" | "template" | "iframe"
                    ) =>
                {
                    if element.tag == "br" {
                        let mut style = style.clone();
                        style.white_space = css::WhiteSpace::Pre;
                        spans.push(Span {
                            node: id,
                            text: "\n".into(),
                            style,
                        });
                    } else {
                        stack.extend(node.children.iter().rev().map(|child| {
                            (
                                *child,
                                opacity * style.opacity,
                                underline || style.underline,
                            )
                        }));
                    }
                }
                _ => {}
            }
        }
    }

    fn flush_inline(
        &mut self,
        parent: NodeId,
        spans: &mut Vec<Span>,
        style: &ComputedStyle,
        children: &mut Vec<usize>,
    ) -> Result<(), LayoutError> {
        if spans.iter().any(|span| {
            !span.text.is_empty()
                && (matches!(
                    span.style.white_space,
                    css::WhiteSpace::Pre | css::WhiteSpace::PreWrap
                ) || span.text.chars().any(|ch| !text::collapsible_space(ch)))
        }) {
            children.push(self.inline_leaf(parent, std::mem::take(spans), style)?);
        } else {
            spans.clear();
        }
        Ok(())
    }

    fn inline_leaf(
        &mut self,
        parent: NodeId,
        spans: Vec<Span>,
        style: &ComputedStyle,
    ) -> Result<usize, LayoutError> {
        let leaf_style = tf::Style {
            min_size: tf::Size {
                width: tf::Dimension::length(0.0),
                height: tf::Dimension::length(0.0),
            },
            ..tf::Style::default()
        };
        self.push(
            parent,
            leaf_style,
            vec![],
            Some(Context::Text(spans, style.text_align)),
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn paint(
        &self,
        index: usize,
        parent_x: f32,
        parent_y: f32,
        parent_opacity: f32,
        parent_clip: Option<Rect>,
        output: &mut LayoutOutput,
    ) -> Result<(), LayoutError> {
        if output.commands.len() > MAX_PAINT_COMMANDS {
            return Err(LayoutError::Limit);
        }
        let built = &self.built[index];
        let layout = self.tree.layout(built.taffy).map_err(backend)?;
        let rect = Rect {
            x: parent_x + layout.location.x,
            y: parent_y + layout.location.y,
            width: layout.size.width,
            height: layout.size.height,
        };
        if [rect.x, rect.y, rect.width, rect.height]
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 10_000_000.0)
        {
            return Err(LayoutError::Invalid(
                "non-finite or excessive layout geometry".into(),
            ));
        }
        let style = self.style(built.node);
        let opacity = if built.anonymous {
            parent_opacity
        } else {
            parent_opacity * style.opacity
        };
        if !built.anonymous {
            output.width = output.width.max(rect.x + rect.width);
            output.height = output.height.max(rect.y + rect.height);
            output.boxes.push(LayoutBox {
                node: built.node,
                border_box: rect,
                content_box: Rect {
                    x: rect.x + layout.border.left + layout.padding.left,
                    y: rect.y + layout.border.top + layout.padding.top,
                    width: (rect.width
                        - layout.border.left
                        - layout.border.right
                        - layout.padding.left
                        - layout.padding.right)
                        .max(0.0),
                    height: (rect.height
                        - layout.border.top
                        - layout.border.bottom
                        - layout.padding.top
                        - layout.padding.bottom)
                        .max(0.0),
                },
                clip: parent_clip,
            });
            if style.visibility {
                // Transparent rectangles preserve hit targets without painting pixels.
                output.commands.push(PaintCommand::Fill {
                    node: built.node,
                    rect,
                    color: alpha(style.background, opacity),
                    radius: style.border_radius,
                });
                if [
                    layout.border.top,
                    layout.border.right,
                    layout.border.bottom,
                    layout.border.left,
                ]
                .iter()
                .any(|width| *width > 0.0)
                {
                    output.commands.push(PaintCommand::Border {
                        node: built.node,
                        rect,
                        color: alpha(style.border_color, opacity),
                        widths: [
                            layout.border.top,
                            layout.border.right,
                            layout.border.bottom,
                            layout.border.left,
                        ],
                        radius: style.border_radius,
                    });
                }
            }
        }
        let clip = if !built.anonymous && style.overflow {
            Some(parent_clip.map_or(rect, |clip| clip.intersection(rect)))
        } else {
            parent_clip
        };
        if !built.anonymous && style.overflow {
            output
                .commands
                .push(PaintCommand::PushClip(clip.unwrap_or(rect)));
        }
        match &built.context {
            Some(Context::Text(spans, align)) => {
                let flow = text::flow(spans, rect.width, self.measurer, *align);
                for fragment in flow.fragments {
                    if !fragment.style.visibility {
                        continue;
                    }
                    let mut fragment_rect = fragment.rect;
                    fragment_rect.x += rect.x;
                    fragment_rect.y += rect.y;
                    if fragment.style.background.a > 0 {
                        output.commands.push(PaintCommand::Fill {
                            node: fragment.node,
                            rect: fragment_rect,
                            color: alpha(
                                fragment.style.background,
                                opacity * fragment.style.opacity,
                            ),
                            radius: fragment.style.border_radius,
                        });
                    }
                    output.commands.push(PaintCommand::Text {
                        node: fragment.node,
                        rect: fragment_rect,
                        text: fragment.text,
                        color: alpha(fragment.style.color, opacity * fragment.style.opacity),
                        font_size: fragment.style.font_size,
                        font_weight: fragment.style.font_weight,
                        font_family: fragment.style.font_family,
                        italic: fragment.style.italic,
                        underline: fragment.style.underline,
                    });
                }
            }
            Some(Context::Image { url, alt, .. }) if style.visibility => {
                output.commands.push(PaintCommand::Image {
                    node: built.node,
                    rect,
                    url: url.clone(),
                    alt: alt.clone(),
                })
            }
            _ => {}
        }
        for child in &built.children {
            self.paint(*child, rect.x, rect.y, opacity, clip, output)?;
        }
        if !built.anonymous && style.overflow {
            output.commands.push(PaintCommand::PopClip);
        }
        Ok(())
    }
}

fn measure(
    known: tf::Size<Option<f32>>,
    available: tf::Size<tf::AvailableSpace>,
    context: Option<&mut Context>,
    measurer: &dyn TextMeasurer,
) -> tf::Size<f32> {
    match context {
        Some(Context::Text(spans, align)) => {
            let width = known
                .width
                .unwrap_or_else(|| match available.width {
                    tf::AvailableSpace::Definite(width) => {
                        width.min(text::intrinsic_width(spans, measurer, false))
                    }
                    tf::AvailableSpace::MinContent => text::intrinsic_width(spans, measurer, true),
                    tf::AvailableSpace::MaxContent => text::intrinsic_width(spans, measurer, false),
                })
                .max(1.0);
            let flow = text::flow(spans, width, measurer, *align);
            tf::Size {
                width: known.width.unwrap_or(flow.width),
                height: known.height.unwrap_or(flow.height),
            }
        }
        Some(Context::Image { width, height, .. }) => tf::Size {
            width: known.width.unwrap_or(*width),
            height: known.height.unwrap_or(*height),
        },
        None => tf::Size {
            width: known.width.unwrap_or(0.0),
            height: known.height.unwrap_or(0.0),
        },
    }
}

fn convert(style: &ComputedStyle) -> tf::Style {
    let mut result = tf::Style {
        display: match style.display {
            css::Display::None => tf::Display::None,
            css::Display::Flex => tf::Display::Flex,
            css::Display::Grid => tf::Display::Grid,
            _ => tf::Display::Block,
        },
        box_sizing: match style.box_sizing {
            css::BoxSizing::ContentBox => tf::BoxSizing::ContentBox,
            css::BoxSizing::BorderBox => tf::BoxSizing::BorderBox,
        },
        position: if matches!(
            style.position,
            css::Position::Absolute | css::Position::Fixed
        ) {
            tf::Position::Absolute
        } else {
            tf::Position::Relative
        },
        size: tf::Size {
            width: dimension(style.width),
            height: dimension(style.height),
        },
        min_size: tf::Size {
            width: dimension(style.min_width),
            height: dimension(style.min_height),
        },
        max_size: tf::Size {
            width: dimension(style.max_width),
            height: dimension(style.max_height),
        },
        margin: tf::Rect {
            top: auto_length(style.margin.top),
            right: auto_length(style.margin.right),
            bottom: auto_length(style.margin.bottom),
            left: auto_length(style.margin.left),
        },
        padding: tf::Rect {
            top: length(style.padding.top),
            right: length(style.padding.right),
            bottom: length(style.padding.bottom),
            left: length(style.padding.left),
        },
        border: tf::Rect {
            top: tf::LengthPercentage::length(style.border_width.top),
            right: tf::LengthPercentage::length(style.border_width.right),
            bottom: tf::LengthPercentage::length(style.border_width.bottom),
            left: tf::LengthPercentage::length(style.border_width.left),
        },
        flex_direction: match style.flex_direction {
            css::FlexDirection::Row => tf::FlexDirection::Row,
            css::FlexDirection::Column => tf::FlexDirection::Column,
            css::FlexDirection::RowReverse => tf::FlexDirection::RowReverse,
            css::FlexDirection::ColumnReverse => tf::FlexDirection::ColumnReverse,
        },
        flex_wrap: if style.flex_wrap {
            tf::FlexWrap::Wrap
        } else {
            tf::FlexWrap::NoWrap
        },
        flex_grow: style.flex_grow,
        flex_shrink: style.flex_shrink,
        flex_basis: dimension(style.flex_basis),
        align_items: Some(match style.align_items {
            css::AlignItems::Start => tf::AlignItems::Start,
            css::AlignItems::End => tf::AlignItems::End,
            css::AlignItems::Center => tf::AlignItems::Center,
            css::AlignItems::Stretch => tf::AlignItems::Stretch,
        }),
        justify_content: Some(match style.justify_content {
            css::JustifyContent::Start => tf::JustifyContent::Start,
            css::JustifyContent::End => tf::JustifyContent::End,
            css::JustifyContent::Center => tf::JustifyContent::Center,
            css::JustifyContent::SpaceBetween => tf::JustifyContent::SpaceBetween,
            css::JustifyContent::SpaceAround => tf::JustifyContent::SpaceAround,
            css::JustifyContent::SpaceEvenly => tf::JustifyContent::SpaceEvenly,
        }),
        gap: tf::Size {
            width: tf::LengthPercentage::length(style.column_gap),
            height: tf::LengthPercentage::length(style.row_gap),
        },
        grid_template_columns: style
            .grid_columns
            .iter()
            .map(|value| match value {
                css::Length::Fr(fr) => tf::fr(*fr),
                css::Length::Px(px) => tf::length(*px),
                css::Length::Percent(p) => tf::percent(*p / 100.0),
                css::Length::Auto => tf::auto(),
            })
            .collect(),
        grid_template_rows: style
            .grid_rows
            .iter()
            .map(|value| match value {
                css::Length::Fr(fr) => tf::fr(*fr),
                css::Length::Px(px) => tf::length(*px),
                css::Length::Percent(p) => tf::percent(*p / 100.0),
                css::Length::Auto => tf::auto(),
            })
            .collect(),
        ..tf::Style::default()
    };
    if style.position != css::Position::Static {
        result.inset = tf::Rect {
            top: auto_length(style.inset.top),
            right: auto_length(style.inset.right),
            bottom: auto_length(style.inset.bottom),
            left: auto_length(style.inset.left),
        };
    }
    if style.overflow {
        result.overflow = taffy::Point {
            x: taffy::Overflow::Hidden,
            y: taffy::Overflow::Hidden,
        };
    }
    result
}

fn dimension(value: css::Length) -> tf::Dimension {
    match value {
        css::Length::Auto | css::Length::Fr(_) => tf::Dimension::auto(),
        css::Length::Px(px) => tf::Dimension::length(px),
        css::Length::Percent(p) => tf::Dimension::percent(p / 100.0),
    }
}
fn auto_length(value: css::Length) -> tf::LengthPercentageAuto {
    match value {
        css::Length::Auto | css::Length::Fr(_) => tf::LengthPercentageAuto::auto(),
        css::Length::Px(px) => tf::LengthPercentageAuto::length(px),
        css::Length::Percent(p) => tf::LengthPercentageAuto::percent(p / 100.0),
    }
}
fn length(value: css::Length) -> tf::LengthPercentage {
    match value {
        css::Length::Auto | css::Length::Fr(_) => tf::LengthPercentage::length(0.0),
        css::Length::Px(px) => tf::LengthPercentage::length(px),
        css::Length::Percent(p) => tf::LengthPercentage::percent(p / 100.0),
    }
}
fn alpha(color: Color, opacity: f32) -> Color {
    Color {
        a: (f32::from(color.a) * opacity.clamp(0.0, 1.0)).round() as u8,
        ..color
    }
}
fn backend(error: taffy::TaffyError) -> LayoutError {
    LayoutError::Backend(error.to_string())
}
