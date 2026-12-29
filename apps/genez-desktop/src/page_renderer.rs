//! Native paint adapter: measure and draw with the same egui font collection.
//! The cached page layout is immutable and independent from navigation state.

use eframe::egui::{self, Color32, FontFamily, FontId, Pos2, Rect, Stroke, Vec2};
use genez_css::{Color, ComputedStyle, Viewport};
use genez_dom::{DomDocument, NodeId};
use genez_engine::PageSnapshot;
use genez_layout::{LayoutOutput, PaintCommand, TextMeasurer};
use std::sync::{Arc, Weak};

#[derive(Clone, Copy, Debug, PartialEq)]
struct CacheKey {
    page: usize,
    revision: u64,
    viewport: Viewport,
    pixels_per_point: f32,
}

#[derive(Default)]
pub struct PageRenderer {
    cache: Option<(CacheKey, LayoutOutput)>,
    cached_page: Weak<PageSnapshot>,
}

pub struct PageInteraction {
    pub clicked: Option<NodeId>,
    pub viewport: Viewport,
}

struct EguiTextMeasurer(egui::Context);

fn font_id(size: f32, family: &str) -> FontId {
    let family = family.to_ascii_lowercase();
    FontId::new(
        size,
        if family.contains("monospace") || family.contains("courier") || family.contains("consolas")
        {
            FontFamily::Monospace
        } else {
            FontFamily::Proportional
        },
    )
}

impl TextMeasurer for EguiTextMeasurer {
    fn width(&self, text: &str, style: &ComputedStyle) -> f32 {
        if text.is_empty() || style.font_size <= 0.0 {
            return 0.0;
        }
        self.0.fonts(|fonts| {
            fonts
                .layout_no_wrap(
                    text.to_string(),
                    font_id(style.font_size, &style.font_family),
                    Color32::BLACK,
                )
                .size()
                .x
        })
    }
}

fn color(value: Color) -> Color32 {
    Color32::from_rgba_unmultiplied(value.r, value.g, value.b, value.a)
}
fn rect(value: genez_layout::Rect, origin: Pos2) -> Rect {
    Rect::from_min_size(
        origin + egui::vec2(value.x, value.y),
        egui::vec2(value.width, value.height),
    )
}

/// Ascend from a text fragment to its element before generating a DOM selector.
pub fn element_for_node(dom: &DomDocument, mut node: NodeId) -> Option<NodeId> {
    for _ in 0..genez_dom::MAX_TREE_DEPTH {
        if dom.element(node).is_some() {
            return Some(node);
        }
        node = dom.get(node)?.parent?;
    }
    None
}

fn interactive_ancestor(dom: &DomDocument, mut node: NodeId) -> Option<NodeId> {
    for _ in 0..genez_dom::MAX_TREE_DEPTH {
        if let Some(element) = dom.element(node) {
            if element.attributes.contains_key("disabled") {
                return None;
            }
            if matches!(
                element.tag.as_str(),
                "button" | "input" | "select" | "textarea" | "summary"
            ) || (element.tag == "a" && element.attributes.contains_key("href"))
                || element.attributes.contains_key("onclick")
                || element
                    .attributes
                    .get("role")
                    .is_some_and(|role| matches!(role.as_str(), "button" | "link"))
            {
                return Some(node);
            }
        }
        node = dom.get(node)?.parent?;
    }
    None
}

impl PageRenderer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cached_command_count(&self) -> usize {
        self.cache
            .as_ref()
            .map_or(0, |(_, layout)| layout.commands.len())
    }

    pub fn invalidate(&mut self) {
        self.cache = None;
        self.cached_page = Weak::new();
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        page: &Arc<PageSnapshot>,
        tab_id: u64,
    ) -> Result<PageInteraction, String> {
        egui::ScrollArea::both()
            .id_salt(("web-page", tab_id, page.url.as_str()))
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, visible| {
                let viewport = Viewport {
                    width: visible.width().max(1.0),
                    height: visible.height().max(1.0),
                };
                let key = CacheKey {
                    page: Arc::as_ptr(page) as usize,
                    revision: page.dom.revision,
                    viewport,
                    pixels_per_point: ui.ctx().pixels_per_point(),
                };
                if self.cache.as_ref().is_none_or(|(old, _)| *old != key)
                    || self
                        .cached_page
                        .upgrade()
                        .is_none_or(|cached| !Arc::ptr_eq(&cached, page))
                {
                    let layout = page.layout(viewport, &EguiTextMeasurer(ui.ctx().clone()))?;
                    self.cache = Some((key, layout));
                    self.cached_page = Arc::downgrade(page);
                }
                let layout = &self.cache.as_ref().expect("layout cached above").1;
                let extent = Vec2::new(
                    layout.width.max(viewport.width),
                    layout.height.max(viewport.height),
                );
                let (canvas, response) = ui.allocate_exact_size(extent, egui::Sense::click());
                let painter = ui.painter_at(canvas);
                let body = page.dom.query_selector("body").ok().flatten();
                let html = page.dom.query_selector("html").ok().flatten();
                let background = [body, html]
                    .into_iter()
                    .flatten()
                    .find_map(|id| {
                        layout.commands.iter().find_map(|command| match command {
                            PaintCommand::Fill { node, color, .. }
                                if *node == id && color.a != 0 =>
                            {
                                Some(*color)
                            }
                            _ => None,
                        })
                    })
                    .unwrap_or(Color::WHITE);
                painter.rect_filled(canvas, 0.0, color(background));
                paint(&painter, canvas.min, layout);
                let hit = response.hover_pos().and_then(|position| {
                    layout.hit_test(position.x - canvas.min.x, position.y - canvas.min.y)
                });
                if let Some(node) = hit {
                    if let Some(interactive) = interactive_ancestor(&page.dom, node) {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        if let Some(element) = page.dom.element(interactive) {
                            if let Some(href) = element.attributes.get("href") {
                                response.clone().on_hover_text(href);
                            }
                        }
                    }
                }
                let clicked = if response.clicked() {
                    hit.and_then(|id| element_for_node(&page.dom, id))
                } else {
                    None
                };
                Ok(PageInteraction { clicked, viewport })
            })
            .inner
    }
}

fn paint(painter: &egui::Painter, origin: Pos2, layout: &LayoutOutput) {
    let mut clips = vec![painter.clip_rect()];
    for command in &layout.commands {
        match command {
            PaintCommand::PushClip(bounds) => clips.push(
                clips
                    .last()
                    .copied()
                    .unwrap_or(painter.clip_rect())
                    .intersect(rect(*bounds, origin)),
            ),
            PaintCommand::PopClip => {
                if clips.len() > 1 {
                    clips.pop();
                }
            }
            command => {
                let painter = painter.with_clip_rect(*clips.last().expect("base clip"));
                match command {
                    PaintCommand::Fill {
                        rect: bounds,
                        color: fill,
                        radius,
                        ..
                    } => {
                        let bounds = rect(*bounds, origin);
                        if painter.clip_rect().intersects(bounds) {
                            painter.rect_filled(bounds, *radius, color(*fill));
                        }
                    }
                    PaintCommand::Border {
                        rect: bounds,
                        color: border,
                        widths,
                        radius,
                        ..
                    } => {
                        let bounds = rect(*bounds, origin);
                        if !painter.clip_rect().intersects(bounds) {
                            continue;
                        }
                        let border = color(*border);
                        if widths.iter().all(|width| *width == widths[0]) {
                            painter.rect_stroke(
                                bounds,
                                *radius,
                                Stroke::new(widths[0], border),
                                egui::StrokeKind::Inside,
                            );
                        } else {
                            for (edge, width) in [
                                (
                                    Rect::from_min_size(
                                        bounds.min,
                                        egui::vec2(bounds.width(), widths[0]),
                                    ),
                                    widths[0],
                                ),
                                (
                                    Rect::from_min_size(
                                        Pos2::new(bounds.max.x - widths[1], bounds.min.y),
                                        egui::vec2(widths[1], bounds.height()),
                                    ),
                                    widths[1],
                                ),
                                (
                                    Rect::from_min_size(
                                        Pos2::new(bounds.min.x, bounds.max.y - widths[2]),
                                        egui::vec2(bounds.width(), widths[2]),
                                    ),
                                    widths[2],
                                ),
                                (
                                    Rect::from_min_size(
                                        bounds.min,
                                        egui::vec2(widths[3], bounds.height()),
                                    ),
                                    widths[3],
                                ),
                            ] {
                                if width > 0.0 {
                                    painter.rect_filled(edge, 0.0, border);
                                }
                            }
                        }
                    }
                    PaintCommand::Text {
                        rect: bounds,
                        text,
                        color: ink,
                        font_size,
                        font_family,
                        font_weight,
                        italic,
                        underline,
                        ..
                    } => {
                        let bounds = rect(*bounds, origin);
                        if *font_size <= 0.0 || !painter.clip_rect().intersects(bounds) {
                            continue;
                        }
                        let ink = color(*ink);
                        let format = egui::TextFormat {
                            font_id: font_id(*font_size, font_family),
                            color: ink,
                            italics: *italic,
                            underline: if *underline {
                                Stroke::new((*font_size / 16.0).max(1.0), ink)
                            } else {
                                Stroke::NONE
                            },
                            ..Default::default()
                        };
                        let mut job = egui::text::LayoutJob::default();
                        job.append(text, 0.0, format);
                        let galley = painter.ctx().fonts(|fonts| fonts.layout_job(job));
                        // Egui's built-in proportional font has one weight; overprinting
                        // supplies a bounded synthetic bold without changing advance widths.
                        if *font_weight >= 600 {
                            painter.galley(bounds.min + egui::vec2(0.45, 0.0), galley.clone(), ink);
                        }
                        painter.galley(bounds.min, galley, ink);
                    }
                    PaintCommand::Image {
                        rect: bounds, alt, ..
                    } => {
                        let bounds = rect(*bounds, origin);
                        if !painter.clip_rect().intersects(bounds) {
                            continue;
                        }
                        painter.rect_filled(bounds, 3.0, Color32::from_gray(238));
                        painter.rect_stroke(
                            bounds,
                            3.0,
                            Stroke::new(1.0_f32, Color32::from_gray(190)),
                            egui::StrokeKind::Inside,
                        );
                        painter.text(
                            bounds.center(),
                            egui::Align2::CENTER_CENTER,
                            if alt.is_empty() { "Image" } else { alt },
                            FontId::proportional(12.0),
                            Color32::from_gray(90),
                        );
                    }
                    PaintCommand::PushClip(_) | PaintCommand::PopClip => unreachable!(),
                }
            }
        }
    }
}
