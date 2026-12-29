//! CSS box layout, inline text flow, hit testing and backend-independent paint.
//! No graphics API, JavaScript context or network access is needed by this crate.
mod svg;
mod text;
mod tree;

use genez_css::{Color, ComputedStyle, Viewport};
use genez_dom::{DomDocument, NodeId};
use serde::{Deserialize, Serialize};
pub use svg::to_svg;
pub use tree::LayoutEngine;

pub const MAX_LAYOUT_BOXES: usize = 60_000;
pub const MAX_PAINT_COMMANDS: usize = 100_000;

/// Platform fonts are injected; deterministic monospace metrics are available
/// for headless tests. The native adapter measures with the same fonts it paints.
pub trait TextMeasurer {
    fn width(&self, text: &str, style: &ComputedStyle) -> f32;
}

#[derive(Default, Clone, Copy, Debug)]
pub struct MonospaceMeasurer;
impl TextMeasurer for MonospaceMeasurer {
    fn width(&self, text: &str, style: &ComputedStyle) -> f32 {
        use unicode_segmentation::UnicodeSegmentation;
        text.graphemes(true)
            .map(|ch| if ch == "\t" { 4.0 } else { 1.0 })
            .sum::<f32>()
            * style.font_size
            * 0.6
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}
impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }
    pub fn intersection(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        Self {
            x,
            y,
            width: (self.x + self.width).min(other.x + other.width).max(x) - x,
            height: (self.y + self.height).min(other.y + other.height).max(y) - y,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayoutBox {
    pub node: NodeId,
    pub border_box: Rect,
    pub content_box: Rect,
    pub clip: Option<Rect>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PaintCommand {
    Fill {
        node: NodeId,
        rect: Rect,
        color: Color,
        radius: f32,
    },
    Border {
        node: NodeId,
        rect: Rect,
        color: Color,
        widths: [f32; 4],
        radius: f32,
    },
    Text {
        node: NodeId,
        rect: Rect,
        text: String,
        color: Color,
        font_size: f32,
        font_weight: u16,
        font_family: String,
        italic: bool,
        underline: bool,
    },
    Image {
        node: NodeId,
        rect: Rect,
        url: String,
        alt: String,
    },
    PushClip(Rect),
    PopClip,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayoutOutput {
    pub viewport: Viewport,
    pub width: f32,
    pub height: f32,
    pub boxes: Vec<LayoutBox>,
    pub commands: Vec<PaintCommand>,
    pub diagnostics: Vec<String>,
}

impl LayoutOutput {
    /// Reverse paint order finds the front-most element; clips are already
    /// resolved into boxes. Text fragments also carry their exact DOM target.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<NodeId> {
        let mut clips = vec![Rect {
            x: 0.0,
            y: 0.0,
            width: self.width.max(self.viewport.width),
            height: self.height.max(self.viewport.height),
        }];
        let mut hits = Vec::new();
        for command in &self.commands {
            match command {
                PaintCommand::PushClip(rect) => clips.push(
                    clips
                        .last()
                        .copied()
                        .unwrap_or_default()
                        .intersection(*rect),
                ),
                PaintCommand::PopClip => {
                    if clips.len() > 1 {
                        clips.pop();
                    }
                }
                PaintCommand::Fill { node, rect, .. }
                | PaintCommand::Border { node, rect, .. }
                | PaintCommand::Text { node, rect, .. }
                | PaintCommand::Image { node, rect, .. } => {
                    if rect.contains(x, y) && clips.last().is_some_and(|clip| clip.contains(x, y)) {
                        hits.push(*node);
                    }
                }
            }
        }
        hits.pop()
    }

    pub fn box_for(&self, node: NodeId) -> Option<&LayoutBox> {
        self.boxes.iter().find(|entry| entry.node == node)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LayoutError {
    #[error("Invalid layout input: {0}")]
    Invalid(String),
    #[error("Layout resource budget exceeded")]
    Limit,
    #[error("Layout backend: {0}")]
    Backend(String),
}

/// A structural selector remains meaningful in the worker's canonical DOM.
pub fn selector_for_node(dom: &DomDocument, mut node: NodeId) -> Option<String> {
    let mut parts = Vec::new();
    for _ in 0..genez_dom::MAX_TREE_DEPTH {
        let element = dom.element(node)?;
        let parent = dom.get(node)?.parent;
        let index = parent
            .map(|parent| {
                dom.children(parent)
                    .iter()
                    .filter(|child| dom.element(**child).is_some())
                    .take_while(|child| **child != node)
                    .count()
                    + 1
            })
            .unwrap_or(1);
        parts.push(format!("{}:nth-child({index})", element.tag));
        let Some(parent) = parent.filter(|id| dom.element(*id).is_some()) else {
            break;
        };
        node = parent;
    }
    parts.reverse();
    (!parts.is_empty()).then(|| parts.join(" > "))
}
