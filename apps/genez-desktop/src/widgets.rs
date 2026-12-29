use eframe::egui::{self, Color32, Pos2, Rect, Response, RichText, Sense, Stroke, Ui, Vec2};

use crate::theme;

pub(crate) mod menu;

#[derive(Clone, Copy)]
struct PresenceTransition {
    from: f32,
    target: f32,
    started: f64,
    duration: f32,
}

impl PresenceTransition {
    fn value(self, now: f64) -> f32 {
        if self.duration <= 0.0 {
            return self.target;
        }
        let elapsed = ((now - self.started) / f64::from(self.duration)).clamp(0.0, 1.0);
        egui::lerp(self.from..=self.target, ease_out(elapsed as f32))
    }
}

/// UIX's cubic-bezier(.22, .8, .24, 1), evaluated only while a component moves.
fn ease_out(progress: f32) -> f32 {
    if progress <= 0.0 || progress >= 1.0 {
        return progress.clamp(0.0, 1.0);
    }
    let cubic = |t: f32, a: f32, b: f32| {
        let inverse = 1.0 - t;
        3.0 * inverse * inverse * t * a + 3.0 * inverse * t * t * b + t * t * t
    };
    let mut lower = 0.0;
    let mut upper = 1.0;
    for _ in 0..12 {
        let middle = (lower + upper) * 0.5;
        if cubic(middle, 0.22, 0.24) < progress {
            lower = middle;
        } else {
            upper = middle;
        }
    }
    cubic((lower + upper) * 0.5, 0.8, 1.0)
}

/// Reversible, bounded transitions keep their current visual position when a
/// command is repeated. Once settled, they do not schedule another repaint.
pub(super) fn animated_presence(
    ctx: &egui::Context,
    id: egui::Id,
    open: bool,
    enter: f32,
    exit: f32,
) -> f32 {
    let now = ctx.input(|input| input.time);
    let target = if open { 1.0 } else { 0.0 };
    let duration = if theme::motion_time(ctx) <= 0.0 {
        0.0
    } else if open {
        enter
    } else {
        exit
    };
    let (value, running) = ctx.data_mut(|data| {
        let mut transition =
            data.get_temp::<PresenceTransition>(id)
                .unwrap_or(PresenceTransition {
                    from: 0.0,
                    target: 0.0,
                    started: now,
                    duration: 0.0,
                });
        let current = transition.value(now);
        if target != transition.target || duration <= 0.0 {
            transition = PresenceTransition {
                from: current,
                target,
                started: now,
                duration,
            };
        }
        let value = transition.value(now);
        let running =
            (value - target).abs() > f32::EPSILON && now - transition.started < f64::from(duration);
        data.insert_temp(id, transition);
        (value, running)
    });
    if running {
        ctx.request_repaint();
    }
    value
}

/// Paint inside an already allocated rectangle without advancing its parent
/// cursor a second time. This keeps virtualized rows at their declared height.
pub fn in_rect(ui: &mut Ui, rect: egui::Rect, contents: impl FnOnce(&mut Ui)) {
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    child.spacing_mut().interact_size.y = child.spacing().interact_size.y.min(rect.height());
    contents(&mut child);
}

/// Small, resolution-independent line icons shared by the browser chrome.
#[derive(Clone, Copy)]
pub enum Icon {
    Processor,
    Memory,
    Globe,
    Shield,
    Analysis,
    Back,
    Forward,
    Refresh,
    Close,
    Plus,
    Home,
    Wallet,
    Keyring,
    Cloud,
    User,
    Cube,
    Star,
    History,
    Download,
    Extensions,
    Settings,
    Search,
    Arrow,
    Brain,
    Menu,
    ChevronLeft,
    ChevronRight,
    Lock,
    Stop,
    Alert,
    Folder,
    Edit,
    Remove,
    Tabs(genez_application::TabPlacement),
    Check,
}

pub fn icon(ui: &mut Ui, kind: Icon, color: Color32, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_icon(ui, rect.center(), kind, color, size.min(20.0) * 0.5);
    response
}

pub fn icon_button(ui: &mut Ui, kind: Icon, label: &str, enabled: bool) -> Response {
    icon_button_sized(ui, kind, label, enabled, theme::CONTROL_SIZE)
}

pub fn icon_button_sized(
    ui: &mut Ui,
    kind: Icon,
    label: &str,
    enabled: bool,
    size: f32,
) -> Response {
    let colors = theme::colors(ui.ctx());
    ui.add_enabled_ui(enabled, |ui| {
        let enabled = ui.is_enabled();
        let size = size.max(theme::ICON_TARGET);
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
        let hover = ui.ctx().animate_bool_with_time(
            response.id.with("hover"),
            enabled && (response.hovered() || response.has_focus()),
            theme::motion_time(ui.ctx()),
        );
        if hover > 0.0 {
            ui.painter().circle_filled(
                rect.center(),
                size * 0.5,
                colors.hover.gamma_multiply(hover),
            );
        }
        if enabled && response.is_pointer_button_down_on() {
            ui.painter()
                .circle_filled(rect.center(), size * 0.5, colors.pressed);
        }
        if response.has_focus() {
            focus_ring(ui, rect.shrink(0.5), size * 0.5, colors.accent);
        }
        paint_icon(
            ui,
            rect.center(),
            kind,
            if enabled && (response.hovered() || response.has_focus()) {
                colors.text
            } else if enabled {
                colors.muted
            } else {
                colors.disabled
            },
            theme::ICON_SIZE.min(size - 8.0) * 0.5,
        );
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(label)
    })
    .inner
}

pub fn paint_icon(ui: &Ui, c: Pos2, kind: Icon, color: Color32, r: f32) {
    let painter = ui.painter();
    let stroke = Stroke::new(theme::ICON_STROKE * (r / 9.0).clamp(0.75, 1.0), color);
    let point = |x: f32, y: f32| Pos2::new(c.x + x * r, c.y + y * r);
    let line = |a: (f32, f32), b: (f32, f32)| {
        painter.line_segment([point(a.0, a.1), point(b.0, b.1)], stroke);
    };
    let path = |points: &[(f32, f32)], closed: bool| {
        let points = points.iter().map(|&(x, y)| point(x, y)).collect();
        painter.add(if closed {
            egui::Shape::closed_line(points, stroke)
        } else {
            egui::Shape::line(points, stroke)
        });
    };
    let arc = |center: (f32, f32), radius: f32, start: f32, end: f32| {
        let points = (0..=20)
            .map(|index| {
                let angle = start + (end - start) * index as f32 / 20.0;
                point(
                    center.0 + radius * angle.cos(),
                    center.1 + radius * angle.sin(),
                )
            })
            .collect();
        painter.add(egui::Shape::line(points, stroke));
    };
    match kind {
        Icon::Processor => {
            for offset in [-0.31, 0.31] {
                for sign in [-1., 1.] {
                    line((sign * 0.71, offset), (sign, offset));
                    line((offset, sign * 0.71), (offset, sign));
                }
            }
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::splat(1.42 * r)),
                1.5,
                stroke,
                egui::StrokeKind::Middle,
            );
            painter.rect_filled(Rect::from_center_size(c, Vec2::splat(0.65 * r)), 0.5, color);
        }
        Icon::Memory => {
            painter.rect_stroke(
                Rect::from_min_max(point(-1., -0.57), point(1., 0.38)),
                1.5,
                stroke,
                egui::StrokeKind::Middle,
            );
            for x in [-0.53, 0., 0.53] {
                line((x, -0.24), (x, 0.04));
            }
            for x in [-0.72, -0.36, 0.36, 0.72] {
                line((x, 0.39), (x, 0.66));
            }
        }
        Icon::Globe => {
            painter.circle_stroke(c, r, stroke);
            line((-1.0, 0.0), (1.0, 0.0));
            painter.add(egui::Shape::ellipse_stroke(
                c,
                egui::vec2(r * 0.45, r),
                stroke,
            ));
        }
        Icon::Shield => {
            path(
                &[
                    (0.0, -1.0),
                    (0.85, -0.6),
                    (0.65, 0.45),
                    (0.0, 1.0),
                    (-0.65, 0.45),
                    (-0.85, -0.6),
                ],
                true,
            );
            path(&[(-0.3, 0.0), (-0.05, 0.25), (0.38, -0.25)], false);
        }
        Icon::Analysis => {
            line((-0.8, 0.85), (-0.8, 0.1));
            line((0.0, 0.85), (0.0, -0.85));
            line((0.8, 0.85), (0.8, -0.3));
        }
        Icon::Back => {
            path(&[(-0.1, -0.7), (-0.8, 0.0), (-0.1, 0.7)], false);
            line((-0.8, 0.0), (0.8, 0.0));
        }
        Icon::Forward | Icon::Arrow => {
            path(&[(0.1, -0.7), (0.8, 0.0), (0.1, 0.7)], false);
            line((0.8, 0.0), (-0.8, 0.0));
        }
        Icon::Refresh => {
            arc((0.0, 0.0), 0.85, 0.1, 5.5);
            path(&[(0.25, -0.95), (0.87, -0.48), (0.25, -0.35)], false);
        }
        Icon::Close => {
            line((-0.55, -0.55), (0.55, 0.55));
            line((-0.55, 0.55), (0.55, -0.55));
        }
        Icon::Plus => {
            line((-0.7, 0.0), (0.7, 0.0));
            line((0.0, -0.7), (0.0, 0.7));
        }
        Icon::Home => {
            path(&[(-1.0, -0.05), (0.0, -0.95), (1.0, -0.05)], false);
            path(
                &[
                    (-0.77, -0.2),
                    (-0.77, 0.9),
                    (-0.23, 0.9),
                    (-0.23, 0.2),
                    (0.23, 0.2),
                    (0.23, 0.9),
                    (0.77, 0.9),
                    (0.77, -0.2),
                ],
                false,
            );
        }
        Icon::Wallet => {
            path(
                &[
                    (0.6, -0.85),
                    (-0.65, -0.85),
                    (-0.9, -0.58),
                    (-0.9, 0.75),
                    (0.85, 0.75),
                    (0.85, -0.55),
                    (-0.6, -0.55),
                ],
                false,
            );
            path(
                &[(0.85, -0.05), (0.2, -0.05), (0.2, 0.42), (0.85, 0.42)],
                false,
            );
            painter.circle_filled(point(0.43, 0.18), r * 0.075, color);
        }
        Icon::Keyring => {
            painter.circle_stroke(point(0.35, -0.35), r * 0.58, stroke);
            line((-0.06, 0.06), (-0.9, 0.9));
            line((-0.67, 0.67), (-0.43, 0.91));
            line((-0.43, 0.43), (-0.19, 0.67));
            painter.circle_filled(point(0.5, -0.5), r * 0.07, color);
        }
        Icon::Cloud => {
            for points in [
                [(-0.55, 0.65), (-1.0, 0.65), (-1.05, -0.05), (-0.65, -0.1)],
                [(-0.65, -0.1), (-0.7, -0.95), (0.42, -1.0), (0.56, -0.35)],
                [(0.56, -0.35), (1.15, -0.4), (1.15, 0.65), (0.55, 0.65)],
            ] {
                painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
                    points.map(|(x, y)| point(x, y)),
                    false,
                    Color32::TRANSPARENT,
                    stroke,
                ));
            }
            line((-0.55, 0.65), (0.55, 0.65));
        }
        Icon::User => {
            painter.circle_stroke(point(0.0, -0.5), r * 0.38, stroke);
            arc(
                (0.0, 0.95),
                0.8,
                std::f32::consts::PI,
                std::f32::consts::TAU,
            );
        }
        Icon::Cube => {
            path(
                &[
                    (0.0, -1.0),
                    (0.9, -0.5),
                    (0.9, 0.5),
                    (0.0, 1.0),
                    (-0.9, 0.5),
                    (-0.9, -0.5),
                ],
                true,
            );
            path(&[(-0.9, -0.5), (0.0, 0.0), (0.9, -0.5)], false);
            line((0.0, 0.0), (0.0, 1.0));
        }
        Icon::Star => {
            let points: Vec<_> = (0..10)
                .map(|index| {
                    let angle =
                        std::f32::consts::TAU * index as f32 / 10.0 - std::f32::consts::FRAC_PI_2;
                    let radius = if index % 2 == 0 { 1.0 } else { 0.46 };
                    (angle.cos() * radius, angle.sin() * radius)
                })
                .collect();
            path(&points, true);
        }
        Icon::History => {
            painter.circle_stroke(c, r, stroke);
            path(&[(0.0, -0.6), (0.0, 0.0), (0.5, 0.22)], false);
        }
        Icon::Download => {
            path(
                &[(-0.85, 0.35), (-0.85, 0.85), (0.85, 0.85), (0.85, 0.35)],
                false,
            );
            line((0.0, -0.95), (0.0, 0.35));
            path(&[(-0.45, -0.08), (0.0, 0.38), (0.45, -0.08)], false);
        }
        Icon::Extensions => {
            path(
                &[
                    (-0.75, -0.7),
                    (-0.2, -0.7),
                    (-0.25, -0.95),
                    (-0.12, -1.12),
                    (0.12, -1.12),
                    (0.25, -0.95),
                    (0.2, -0.7),
                    (0.75, -0.7),
                    (0.75, -0.2),
                    (0.97, -0.25),
                    (1.1, -0.12),
                    (1.1, 0.12),
                    (0.97, 0.25),
                    (0.75, 0.2),
                    (0.75, 0.8),
                    (0.2, 0.8),
                    (0.25, 0.58),
                    (0.12, 0.45),
                    (-0.12, 0.45),
                    (-0.25, 0.58),
                    (-0.2, 0.8),
                    (-0.75, 0.8),
                    (-0.75, 0.2),
                    (-0.5, 0.25),
                    (-0.38, 0.12),
                    (-0.38, -0.12),
                    (-0.5, -0.25),
                    (-0.75, -0.2),
                ],
                true,
            );
        }
        Icon::Settings => {
            let points: Vec<_> = (0..24)
                .map(|index| {
                    let angle = std::f32::consts::TAU * index as f32 / 24.0;
                    let radius = if matches!(index % 4, 0 | 3) {
                        0.76
                    } else {
                        1.0
                    };
                    (angle.cos() * radius, angle.sin() * radius)
                })
                .collect();
            path(&points, true);
            painter.circle_stroke(c, r * 0.33, stroke);
        }
        Icon::Search => {
            painter.circle_stroke(point(-0.15, -0.15), r * 0.7, stroke);
            line((0.38, 0.38), (0.92, 0.92));
        }
        Icon::Brain => {
            for side in [-1.0, 1.0] {
                let outline: Vec<_> = [
                    (0.0, -0.85),
                    (0.25, -1.0),
                    (0.52, -0.85),
                    (0.55, -0.55),
                    (0.87, -0.42),
                    (0.93, -0.1),
                    (0.7, 0.12),
                    (0.83, 0.4),
                    (0.67, 0.72),
                    (0.35, 0.78),
                    (0.23, 0.95),
                    (0.0, 0.82),
                ]
                .into_iter()
                .map(|(x, y)| (x * side, y))
                .collect();
                path(&outline, false);
                path(
                    &[
                        (0.45 * side, -0.6),
                        (0.25 * side, -0.35),
                        (0.35 * side, -0.05),
                    ],
                    false,
                );
                path(
                    &[(0.66 * side, 0.12), (0.37 * side, 0.17), (0.23 * side, 0.5)],
                    false,
                );
            }
            line((0.0, -0.85), (0.0, 0.82));
        }
        Icon::Menu => {
            for y in [-0.65, 0.0, 0.65] {
                line((-0.8, y), (0.8, y));
            }
        }
        Icon::ChevronLeft => path(&[(0.35, -0.65), (-0.3, 0.0), (0.35, 0.65)], false),
        Icon::ChevronRight => path(&[(-0.35, -0.65), (0.3, 0.0), (-0.35, 0.65)], false),
        Icon::Lock => {
            // Lucide's 24-unit lock, preserving the body and straight shackle
            // proportions when the address bar paints its 18-point icon.
            painter.rect_stroke(
                egui::Rect::from_min_max(point(-0.75, -1.0 / 12.0), point(0.75, 5.0 / 6.0)),
                r / 6.0,
                stroke,
                egui::StrokeKind::Inside,
            );
            line((-5.0 / 12.0, -1.0 / 12.0), (-5.0 / 12.0, -5.0 / 12.0));
            arc(
                (0.0, -5.0 / 12.0),
                5.0 / 12.0,
                std::f32::consts::PI,
                std::f32::consts::TAU,
            );
            line((5.0 / 12.0, -5.0 / 12.0), (5.0 / 12.0, -1.0 / 12.0));
        }
        Icon::Stop => {
            painter.rect_filled(
                egui::Rect::from_center_size(c, Vec2::splat(r * 1.35)),
                1.5,
                color,
            );
        }
        Icon::Alert => {
            painter.circle_stroke(c, r * 0.83, stroke);
            line((0.0, -0.34), (0.0, 0.0));
            painter.circle_filled(point(0.0, 0.34), stroke.width * 0.55, color);
        }
        Icon::Folder => path(
            &[
                (-0.94, -0.75),
                (-0.25, -0.75),
                (0.02, -0.43),
                (0.94, -0.43),
                (0.94, 0.74),
                (-0.94, 0.74),
            ],
            true,
        ),
        Icon::Edit => {
            path(
                &[
                    (-0.88, 0.88),
                    (-0.74, 0.30),
                    (0.46, -0.90),
                    (0.90, -0.46),
                    (-0.30, 0.74),
                ],
                true,
            );
            line((0.18, -0.62), (0.62, -0.18));
        }
        Icon::Remove => line((-0.72, 0.), (0.72, 0.)),
        Icon::Tabs(placement) => {
            use genez_application::TabPlacement;
            painter.rect_stroke(
                egui::Rect::from_center_size(c, egui::vec2(r * 1.9, r * 1.6)),
                2.,
                stroke,
                egui::StrokeKind::Middle,
            );
            match placement {
                TabPlacement::Top => line((-0.95, -0.22), (0.95, -0.22)),
                TabPlacement::Left => line((-0.29, -0.8), (-0.29, 0.8)),
                TabPlacement::Right => line((0.29, -0.8), (0.29, 0.8)),
            }
        }
        Icon::Check => path(&[(-0.6, 0.0), (-0.17, 0.42), (0.67, -0.42)], false),
    }
}

/// A crisp keyboard-focus outline. The outline stays
/// inside its control and never casts a halo over neighbouring content.
pub fn focus_ring(ui: &Ui, rect: egui::Rect, radius: f32, color: Color32) {
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(2.0_f32, color),
        egui::StrokeKind::Inside,
    );
}

/// Opaque, uniform browser surface with a single interior outline.
pub fn surface(ui: &Ui, rect: egui::Rect, radius: f32, accent: Option<Color32>) {
    let colors = theme::colors(ui.ctx());
    if !rect.is_positive() {
        return;
    }
    let radius = radius.clamp(0.0, rect.width().min(rect.height()) * 0.5);
    ui.painter().rect_filled(rect, radius, colors.input);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0_f32, accent.unwrap_or(colors.border)),
        egui::StrokeKind::Inside,
    );
}

pub(crate) fn paint_elided_text(
    ui: &egui::Ui,
    rect: egui::Rect,
    text: &str,
    font: egui::FontId,
    color: Color32,
) -> bool {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap.max_width = rect.width().max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    let position = egui::pos2(rect.left(), rect.center().y - galley.size().y * 0.5);
    let elided = galley.elided;
    ui.painter()
        .with_clip_rect(rect.intersect(ui.clip_rect()))
        .galley(position, galley, color);
    elided
}

pub fn navigation_item(ui: &mut Ui, kind: Icon, label: &str, selected: bool) -> Response {
    menu::Item::new(kind, label).selected(selected).show(ui)
}

pub fn primary(ui: &mut Ui, label: &str) -> Response {
    primary_sized(ui, label, egui::vec2(0.0, 52.0))
}

pub fn primary_sized(ui: &mut Ui, label: &str, min_size: Vec2) -> Response {
    let colors = theme::colors(ui.ctx());
    let button = egui::Button::new(
        RichText::new(label)
            .font(theme::strong(14.0))
            .color(colors.accent_text),
    )
    .fill(colors.accent)
    .stroke(Stroke::NONE)
    .corner_radius(255)
    .min_size(egui::vec2(min_size.x, min_size.y.max(52.0)));
    if min_size.x > 0.0 {
        ui.add_sized(egui::vec2(min_size.x, min_size.y.max(52.0)), button)
    } else {
        ui.add(button)
    }
}

pub fn secondary(ui: &mut Ui, label: &str) -> Response {
    secondary_sized(ui, label, egui::vec2(0.0, theme::ICON_TARGET))
}

pub fn secondary_sized(ui: &mut Ui, label: &str, min_size: Vec2) -> Response {
    let colors = theme::colors(ui.ctx());
    let button = egui::Button::new(RichText::new(label).font(theme::body(13.0)))
        .fill(colors.card)
        .stroke(Stroke::new(1.0_f32, colors.border))
        .corner_radius(255)
        .min_size(egui::vec2(min_size.x, min_size.y.max(theme::ICON_TARGET)));
    if min_size.x > 0.0 {
        ui.add_sized(
            egui::vec2(min_size.x, min_size.y.max(theme::ICON_TARGET)),
            button,
        )
    } else {
        ui.add(button)
    }
}

/// Fields use the shared 14-point radius independently of capsule buttons.
pub fn text_field(ui: &mut Ui, edit: egui::TextEdit<'_>) -> Response {
    let colors = theme::colors(ui.ctx());
    ui.scope(|ui| {
        let visuals = ui.visuals_mut();
        for widget in [
            &mut visuals.widgets.noninteractive,
            &mut visuals.widgets.inactive,
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
            &mut visuals.widgets.open,
        ] {
            widget.corner_radius = theme::RADIUS_FIELD.into();
        }
        visuals.selection.stroke = Stroke::new(2.0_f32, colors.accent);
        ui.add(edit.margin(egui::vec2(12.0, 8.0)))
    })
    .inner
}

/// A native, keyboard-focusable checkbox presented as the shared UIX switch.
/// The preference changes on activation; its short transition is paint only.
pub fn settings_switch(ui: &mut Ui, value: &mut bool, label: &str) -> Response {
    let colors = theme::colors(ui.ctx());
    let width = ui.available_width();
    let galley = ui.painter().layout(
        label.to_owned(),
        theme::body(14.0),
        if ui.is_enabled() {
            colors.text
        } else {
            colors.disabled
        },
        (width - 64.0).max(1.0),
    );
    let height = theme::ICON_TARGET.max(galley.size().y + 8.0);
    let (rect, mut response) = ui.allocate_exact_size(egui::vec2(width, height), Sense::click());
    if response.clicked() && ui.is_enabled() {
        *value = !*value;
        response.mark_changed();
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *value, label)
    });
    if response.gained_focus() {
        response.scroll_to_me(Some(egui::Align::Center));
    }
    paint_switch(ui, rect, &response, *value);
    let text_rect =
        egui::Rect::from_min_max(rect.min, egui::pos2(rect.right() - 64.0, rect.bottom()));
    ui.painter()
        .with_clip_rect(text_rect.intersect(ui.clip_rect()))
        .galley(
            egui::pos2(rect.left(), rect.center().y - galley.size().y * 0.5),
            galley,
            colors.text,
        );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn header_switch(
    ui: &mut Ui,
    rect: egui::Rect,
    id: egui::Id,
    label: &str,
    value: bool,
) -> Response {
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), value, label)
    });
    paint_switch(ui, rect, &response, value);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}
fn paint_switch(ui: &Ui, rect: egui::Rect, response: &Response, value: bool) {
    let colors = theme::colors(ui.ctx());
    let track = egui::Rect::from_center_size(
        egui::pos2(rect.right() - 24.0, rect.center().y),
        egui::vec2(48.0, 28.0),
    );
    let progress = ui.ctx().animate_bool_with_time(
        response.id.with("checked"),
        value,
        theme::motion_time(ui.ctx()),
    );
    let fill = if value {
        colors.activity
    } else if response.hovered() {
        colors.hover
    } else {
        colors.card
    };
    ui.painter().rect_filled(track, 14.0, fill);
    ui.painter().rect_stroke(
        track,
        14.0,
        Stroke::new(1.0_f32, colors.border),
        egui::StrokeKind::Inside,
    );
    ui.painter().circle_filled(
        egui::pos2(track.left() + 14.0 + 20.0 * progress, track.center().y),
        10.0,
        if value {
            colors.activity_text
        } else {
            colors.text
        },
    );
    if response.has_focus() {
        focus_ring(
            ui,
            rect.shrink(1.0),
            f32::from(theme::RADIUS_CONTROL),
            colors.accent,
        );
    }
}

pub fn badge(ui: &mut Ui, label: &str, color: Color32) {
    badge_with_fill(
        ui,
        label,
        color,
        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 22),
    );
}

pub fn activity_badge(ui: &mut Ui, label: &str) {
    let colors = theme::colors(ui.ctx());
    badge_with_fill(ui, label, colors.activity, colors.activity_background);
}

fn badge_with_fill(ui: &mut Ui, label: &str, color: Color32, fill: Color32) {
    egui::Frame::new()
        .fill(fill)
        .corner_radius(255)
        .inner_margin(egui::Margin::symmetric(9, 4))
        .show(ui, |ui| {
            ui.label(RichText::new(label).font(theme::strong(11.0)).color(color));
        });
}

pub fn metric(ui: &mut Ui, value: &str, label: &str) {
    let colors = theme::colors(ui.ctx());
    ui.label(
        RichText::new(value)
            .font(theme::heading(25.0))
            .color(colors.text),
    );
    ui.label(RichText::new(label).size(11.0).color(colors.muted));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_width_capsules_center_their_labels_in_a_left_aligned_form() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut controls = Vec::new();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(380.0, 240.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    controls.push((
                        "Continuer",
                        primary_sized(ui, "Continuer", egui::vec2(320.0, 52.0)).rect,
                    ));
                    controls.push((
                        "Annuler",
                        secondary_sized(ui, "Annuler", egui::vec2(320.0, 44.0)).rect,
                    ));
                });
            },
        );
        for (label, rect) in controls {
            let text = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text == label => {
                        Some(egui::Rect::from_min_size(text.pos, text.galley.size()))
                    }
                    _ => None,
                })
                .expect("The native button must paint its label");
            assert!(
                (text.center().x - rect.center().x).abs() <= 0.75,
                "{label}: {text:?} inside {rect:?}"
            );
            assert!(rect.contains_rect(text));
        }
    }

    #[test]
    fn uix_easing_is_bounded_monotonic_and_settles_exactly() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        let mut previous = 0.0;
        for step in 0..=100 {
            let value = ease_out(step as f32 / 100.0);
            assert!((previous..=1.0).contains(&value));
            previous = value;
        }
        assert!(ease_out(0.5) > 0.8);
    }

    #[test]
    fn presence_interruption_keeps_its_position_and_reduced_motion_snaps() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        theme::set_reduced_motion(&ctx, false);
        let id = egui::Id::new("presence_test");
        let frame = |time, open| {
            let mut value = 0.0;
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    value = animated_presence(ctx, id, open, 0.36, 0.22);
                },
            );
            value
        };
        assert_eq!(frame(0.0, false), 0.0);
        assert_eq!(frame(0.1, true), 0.0);
        let opening = frame(0.2, true);
        assert!(opening > 0.0 && opening < 1.0);
        let closing = frame(0.2, false);
        assert!((opening - closing).abs() < 0.001);
        assert!(frame(0.3, false) < closing);
        assert_eq!(frame(0.5, false), 0.0);
        theme::set_reduced_motion(&ctx, true);
        assert_eq!(frame(0.6, true), 1.0);
        assert_eq!(frame(0.7, false), 0.0);
    }

    #[test]
    fn settings_switch_changes_once_per_native_pointer_and_keyboard_activation() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        theme::set_reduced_motion(&ctx, true);
        let mut value = false;
        let mut render = |events: Vec<egui::Event>| {
            let mut result = None;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(320.0, 200.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let response = settings_switch(ui, &mut value, "Une préférence");
                        result = Some((response.id, response.rect, response.changed(), value));
                    });
                },
            );
            result.unwrap()
        };
        let (id, rect, _, _) = render(vec![]);
        assert!(rect.height() >= 44.0);
        let (_, _, changed, checked) = render(vec![
            egui::Event::PointerMoved(rect.center()),
            egui::Event::PointerButton {
                pos: rect.center(),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            },
            egui::Event::PointerButton {
                pos: rect.center(),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            },
        ]);
        assert!(changed && checked);
        assert!(!render(vec![]).2);
        ctx.memory_mut(|memory| memory.request_focus(id));
        let (_, _, changed, checked) = render(vec![egui::Event::Key {
            key: egui::Key::Space,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }]);
        assert!(changed && !checked);
        assert!(!render(vec![]).2);
    }
}
