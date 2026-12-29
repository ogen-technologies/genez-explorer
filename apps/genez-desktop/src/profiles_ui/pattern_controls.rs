use crate::i18n::tr;
use crate::theme;
use eframe::egui::{self, vec2, Color32, Id, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2};

pub(super) const HELP: &str = "Tab et Maj+Tab pour naviguer, Entrée ou Espace pour ajouter, Retour arrière pour corriger. Les points traversés sont inclus.";
pub(super) const TARGET: f32 = 44.0;

pub(super) fn header_button(ui: &mut Ui, id: &str, label: &str, filled: bool) -> Response {
    let colors = theme::colors(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(TARGET), Sense::hover());
    let response = ui.interact(rect, Id::new(id), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });
    let background = if response.is_pointer_button_down_on() {
        colors.pressed
    } else if response.hovered() || response.has_focus() {
        colors.hover
    } else if filled {
        colors.panel
    } else {
        Color32::TRANSPARENT
    };
    ui.painter()
        .circle_filled(rect.center(), if filled { 18.0 } else { 22.0 }, background);
    if response.has_focus() {
        ui.painter()
            .circle_stroke(rect.center(), 21.0, Stroke::new(2.0_f32, colors.accent));
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label)
}

pub(super) fn visibility(ui: &mut Ui, hidden: bool) -> bool {
    let label = if hidden {
        tr("Afficher le tracé")
    } else {
        tr("Masquer le tracé")
    };
    let response = header_button(ui, "profile_trace_visibility", label, true);
    let center = response.rect.center();
    let colors = theme::colors(ui.ctx());
    let painter = ui.painter();
    let stroke = Stroke::new(1.6_f32, colors.text);
    for side in [-1.0, 1.0] {
        let arc = egui::epaint::CubicBezierShape::from_points_stroke(
            [
                center - vec2(9.0, 0.0),
                center + vec2(-4.5, side * 8.0),
                center + vec2(4.5, side * 8.0),
                center + vec2(9.0, 0.0),
            ],
            false,
            Color32::TRANSPARENT,
            stroke,
        );
        painter.add(arc);
    }
    painter.circle_stroke(center, 2.4, stroke);
    if hidden != response.clicked() {
        let diagonal = vec2(7.5, 7.5);
        let line = [center - diagonal, center + diagonal];
        painter.line_segment(line, Stroke::new(4.0_f32, colors.panel));
        painter.line_segment(line, stroke);
    }
    response.clicked()
}

fn keyboard(ui: &Ui, center: Pos2, color: Color32) {
    let painter = ui.painter();
    painter.rect_stroke(
        Rect::from_center_size(center, vec2(17.0, 12.0)),
        3,
        Stroke::new(1.2_f32, color),
        egui::StrokeKind::Inside,
    );
    for y in [-2.5, 0.0] {
        for x in [-4.5, -1.5, 1.5, 4.5] {
            painter.circle_filled(center + vec2(x, y), 0.8, color);
        }
    }
    painter.line_segment(
        [center + vec2(-3.0, 2.8), center + vec2(3.0, 2.8)],
        Stroke::new(1.3_f32, color),
    );
}

pub(super) fn help_button(ui: &mut Ui, open: bool) -> Response {
    let label = tr("Saisie au clavier");
    let colors = theme::colors(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width().min(172.0), TARGET),
        Sense::click(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), open, label)
    });
    let surface = rect.shrink2(vec2(0.0, 6.0));
    let hover = response.hovered() || response.has_focus();
    let ink = if hover || open {
        colors.text
    } else {
        colors.muted
    };
    ui.painter()
        .rect_filled(surface, 16, if hover { colors.hover } else { colors.input });
    if response.has_focus() {
        crate::widgets::focus_ring(ui, surface, 16.0, colors.accent);
    }
    let center = rect.center();
    keyboard(ui, center - vec2(61.0, 0.0), ink);
    ui.painter().text(
        center + vec2(3.0, 0.0),
        egui::Align2::CENTER_CENTER,
        label,
        theme::body(12.0),
        ink,
    );
    let pivot = center + vec2(62.0, 0.0);
    let sign = if open { -1.0 } else { 1.0 };
    for x in [-4.0, 4.0] {
        ui.painter().line_segment(
            [pivot + vec2(x, -2.0 * sign), pivot + vec2(0.0, 2.0 * sign)],
            Stroke::new(1.5_f32, ink),
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}
