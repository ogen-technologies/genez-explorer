use super::{
    Gesture, PatternPad, Validation, GRID, LINK_WIDTH, LIVE_WIDTH, MIN_POINTS, NODE_RADIUS,
    NODE_SURFACE,
};
use crate::i18n::tr;
use crate::theme::{self, Palette};
use eframe::egui::{self, vec2, Color32, Painter, Pos2, Rect, Response, Stroke, Ui};

fn ink(colors: &Palette) -> Color32 {
    // The accent already contrasts with the field in both built-in themes.
    colors.accent.lerp_to_gamma(colors.activity, 0.42)
}

// A single replaceable, public background per UI. Its geometry and colors
// depend only on layout and palette, never on a pointer or a draft.
#[derive(Clone)]
struct FieldLight {
    rect: Rect,
    rim: Color32,
    center: Color32,
    mesh: std::sync::Arc<egui::Mesh>,
}

impl FieldLight {
    fn new(rect: Rect, rim: Color32, center: Color32) -> Self {
        const SIDES: u32 = 24;
        let mut mesh = egui::Mesh::default();
        mesh.vertices.reserve_exact(SIDES as usize + 1);
        mesh.indices.reserve_exact(SIDES as usize * 3);
        mesh.colored_vertex(rect.center(), center);
        for step in 0..SIDES {
            let angle = std::f32::consts::TAU * step as f32 / SIDES as f32;
            mesh.colored_vertex(
                rect.center() + egui::Vec2::angled(angle) * rect.width() * 0.5,
                rim,
            );
            mesh.add_triangle(0, step + 1, (step + 1) % SIDES + 1);
        }
        Self {
            rect,
            rim,
            center,
            mesh: mesh.into(),
        }
    }

    fn draw(ui: &Ui, rect: Rect, rim: Color32, center: Color32) {
        let id = ui.make_persistent_id("pattern_field_light");
        let mesh = ui.data_mut(|data| {
            let light = data.get_temp_mut_or_insert_with(id, || Self::new(rect, rim, center));
            if light.rect != rect || light.rim != rim || light.center != center {
                *light = Self::new(rect, rim, center);
            }
            light.mesh.clone()
        });
        ui.painter().add(mesh);
    }
}

fn field(ui: &Ui, rect: Rect, colors: &Palette, count: usize, route: Color32) {
    // Retain the parent's clip for the surface, even inside a scroll area.
    let painter = ui.painter();
    let rim = colors.input.lerp_to_gamma(colors.accent, 0.055);
    painter.rect_filled(rect, 26, rim);
    if !theme::performance_mode(ui.ctx()) {
        FieldLight::draw(ui, rect, rim, rim.lerp_to_gamma(route, 0.065));
    }
    let border = if count == 0 {
        colors.border_subtle
    } else {
        rim.lerp_to_gamma(route, 0.28)
    };
    painter.rect_stroke(
        rect,
        26,
        Stroke::new(1.0_f32, border),
        egui::StrokeKind::Inside,
    );
}

fn link(painter: &Painter, from: Pos2, to: Pos2, color: Color32) {
    let edge = [from, to];
    painter.line_segment(edge, Stroke::new(8.0_f32, color.gamma_multiply(0.10)));
    painter.line_segment(edge, Stroke::new(LINK_WIDTH, color));
    let axis = (to - from).normalized();
    let normal = vec2(-axis.y, axis.x);
    let tip = from + (to - from) * 0.5 + axis * 2.5;
    for sign in [-1.0, 1.0] {
        painter.line_segment(
            [tip - axis * 4.5 + normal * (sign * 4.0), tip],
            Stroke::new(1.8_f32, color),
        );
    }
}

struct Node {
    center: Pos2,
    selected: bool,
    end: bool,
    hover: f32,
    focused: bool,
}

impl Node {
    fn paint(self, painter: &Painter, colors: &Palette, route: Color32, feedback: f32) {
        let center = self.center;
        if self.selected {
            // Opaque hub covers the meeting of several segments. Only the
            // newest point expands and settles, without a looping pulse.
            let surface = colors.input.lerp_to_gamma(route, 0.22);
            if self.end {
                painter.circle_filled(
                    center,
                    19.0 + (1.0 - feedback) * 2.5,
                    route.gamma_multiply(0.20),
                );
            }
            painter.circle(
                center,
                NODE_SURFACE,
                surface,
                Stroke::new(1.5_f32, if self.end { route } else { surface }),
            );
            painter.circle_filled(center, NODE_RADIUS, route);
            if self.end {
                painter.circle_filled(center, 3.5 + 2.0 * (1.0 - feedback), colors.input);
            }
        } else {
            if self.hover > 0.0 {
                painter.circle(
                    center,
                    NODE_SURFACE + 3.5 * self.hover,
                    colors.hover.gamma_multiply(self.hover),
                    Stroke::new(1.0_f32, colors.accent.gamma_multiply(self.hover)),
                );
            }
            painter.circle_filled(center, NODE_RADIUS, colors.accent.gamma_multiply(0.09));
            painter.circle_filled(
                center,
                4.75 + 1.75 * self.hover,
                colors.muted.lerp_to_gamma(colors.text, self.hover),
            );
        }
        if self.focused {
            painter.circle_stroke(center, 20.0, Stroke::new(2.0_f32, colors.text));
        }
    }
}

impl PatternPad {
    pub(super) fn paint(
        &self,
        ui: &Ui,
        rect: Rect,
        centers: &[Pos2; 16],
        responses: [Response; 16],
        feedback: f32,
    ) {
        let colors = theme::colors(ui.ctx());
        let route = ink(&colors);
        field(ui, rect, &colors, self.points.len(), route);
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        // In private mode even the accessibility labels omit the selected
        // indices and order. The draft stays owned by the pad in both modes.
        let visible = if self.trace_hidden {
            &[][..]
        } else {
            self.points.as_slice()
        };
        for edge in visible.windows(2) {
            link(
                &painter,
                centers[usize::from(edge[0])],
                centers[usize::from(edge[1])],
                route,
            );
        }
        let cursor = self.gesture.as_ref().and_then(|gesture| gesture.cursor());
        if let Some((&last, cursor)) = visible.last().zip(cursor) {
            let from = centers[usize::from(last)];
            let to = painter.clip_rect().clamp(cursor);
            painter.line_segment(
                [from, to],
                Stroke::new(LIVE_WIDTH, route.gamma_multiply(0.8)),
            );
            if from.distance_sq(to) > NODE_SURFACE * NODE_SURFACE {
                painter.circle_filled(to, 3.0, route);
            }
        }
        // Proximity gives immediate feedback without a persistent hover
        // animation that could replay a previous gesture after clearing.
        let hover = if !self.trace_hidden && cursor.is_none() && ui.is_enabled() {
            ui.input(|input| input.pointer.hover_pos())
        } else {
            None
        };
        for (index, response) in responses.into_iter().enumerate() {
            let order = visible
                .iter()
                .position(|point| usize::from(*point) == index);
            response.widget_info(|| {
                let mut label = tr_format!(
                    "Point ligne {}, colonne {}",
                    "Dot at row {}, column {}",
                    index / GRID + 1,
                    index % GRID + 1
                );
                if let Some(order) = order {
                    label.push_str(&tr_format!(", étape {}", ", step {}", order + 1));
                }
                egui::WidgetInfo::selected(
                    egui::WidgetType::Button,
                    ui.is_enabled(),
                    order.is_some(),
                    label,
                )
            });
            Node {
                center: centers[index],
                selected: order.is_some(),
                end: visible.last() == Some(&(index as u8)),
                hover: hover
                    .filter(|pos| response.rect.contains(*pos) && response.contains_pointer())
                    .map_or(0.0, |pos| {
                        (1.0 - pos.distance(centers[index]) / response.rect.width())
                            .clamp(0.25, 1.0)
                    }),
                focused: response.has_focus(),
            }
            .paint(&painter, &colors, route, feedback);
            if ui.is_enabled() {
                response.on_hover_cursor(if self.gesture.is_some() {
                    egui::CursorIcon::Crosshair
                } else {
                    egui::CursorIcon::PointingHand
                });
            }
        }
    }

    pub(super) fn paint_status(
        &self,
        ui: &mut Ui,
        salt: &str,
        validation: Validation,
        submitted: bool,
    ) {
        let colors = theme::colors(ui.ctx());
        let route = ink(&colors);
        let status = if submitted {
            tr("Déverrouillage du profil…").to_owned()
        } else if validation == Validation::OnDragRelease
            && self.ready()
            && self.gesture.as_ref().is_some_and(Gesture::is_drag)
        {
            tr_format!(
                "Relâchez pour valider · {} points",
                "Release to confirm · {} dots",
                self.points.len()
            )
        } else if self.ready() && self.trace_hidden {
            tr_format!(
                "Schéma prêt · {} points",
                "Pattern ready · {} dots",
                self.points.len()
            )
        } else if self.ready() {
            tr("Schéma prêt à valider.").to_owned()
        } else {
            tr_format!(
                "{}/{} points sélectionnés",
                "{}/{} dots selected",
                self.points.len(),
                MIN_POINTS
            )
        };
        let (rect, _) = ui.allocate_exact_size(
            vec2(
                ui.available_width(),
                ui.text_style_height(&egui::TextStyle::Body),
            ),
            egui::Sense::hover(),
        );
        ui.interact(
            rect,
            ui.make_persistent_id((salt, "status")),
            egui::Sense::hover(),
        )
        .widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Label, ui.is_enabled(), &status)
        });
        let (font, color) = if self.ready() {
            (theme::strong(13.0), route)
        } else {
            (theme::body(13.0), colors.muted)
        };
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            status,
            font,
            color,
        );
        // Six steps to the minimum. Use only the gap below the label so
        // progress cannot resize a legacy grid or cover a hit target.
        let gap = ui.spacing().item_spacing.y;
        let baseline = rect.center_bottom() + vec2(0.0, gap * 0.5);
        if gap >= 6.0 && baseline.y + 2.0 <= ui.clip_rect().bottom() {
            for slot in 0..MIN_POINTS {
                let x = (slot as f32 - (MIN_POINTS - 1) as f32 * 0.5) * 20.0;
                let fill = if slot < self.points.len() {
                    route
                } else {
                    colors.border
                };
                ui.painter().rect_filled(
                    Rect::from_center_size(baseline + vec2(x, 0.0), vec2(15.0, 3.0)),
                    2,
                    fill,
                );
            }
        }
    }
}
