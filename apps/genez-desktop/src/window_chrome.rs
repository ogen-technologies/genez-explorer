//! Frameless-window gestures belong to the native window manager, before any
//! browser panel or web page gets a chance to interpret the same press.
use crate::i18n::tr;
use eframe::egui::{self, CursorIcon, Event, PointerButton, Rect, ResizeDirection, Sense, Stroke};

use crate::{theme, widgets};

const EDGE: f32 = 6.0;
const CORNER: f32 = 14.0;
const TITLE_CLICK_SLOP: f32 = 6.0;

/// Reserve the native east edge and south-east corner when the page touches
/// them. A right-hand tab strip already provides that separation.
pub(crate) fn scrollbar_bounds(ctx: &egui::Context, mut page: Rect) -> Rect {
    let can_resize = ctx.input(|input| {
        let v = input.viewport();
        !v.maximized.unwrap_or(false) && !v.fullscreen.unwrap_or(false)
    });
    let screen = ctx.screen_rect();
    if can_resize && page.right() > screen.right() - CORNER {
        page.max.x = page.right().min(screen.right() - EDGE);
        page.max.y = page.bottom().min(screen.bottom() - CORNER);
    }
    page
}

struct TitlePress {
    id: egui::Id,
    position: egui::Pos2,
    window_position: Option<egui::Pos2>,
    moved: bool,
    native_started: bool,
}

#[derive(Default)]
pub(super) struct WindowChrome {
    active: Option<ResizeDirection>,
    blocks_input: bool,
    cursor: Option<CursorIcon>,
    title_press: Option<TitlePress>,
    title_click: Option<egui::Id>,
}

impl WindowChrome {
    pub(super) fn blocks_input(&self) -> bool {
        self.blocks_input
    }

    pub(super) fn resizing(&self) -> bool {
        self.active.is_some()
    }

    fn actions_enabled(&self, ui: &egui::Ui) -> bool {
        !self.blocks_input
            && ui.is_enabled()
            && ui.input(|input| {
                input.focused
                    && input.viewport().focused.unwrap_or(true)
                    && !input
                        .events
                        .iter()
                        .any(|event| matches!(event, Event::WindowFocused(false)))
            })
    }

    /// Only the free title area is draggable. The current native press is the
    /// authority, including after a compositor swallowed the preceding Up.
    pub(super) fn title_bar(&mut self, ui: &mut egui::Ui, rect: Rect, id: egui::Id) {
        let enabled = self.actions_enabled(ui)
            && !ui.input(|input| input.viewport().fullscreen.unwrap_or(false));
        // Native movement owns its press. Registering a click/drag widget
        // here would leave egui's potential-click id captured when the OS
        // consumes Up, stealing the next click on a different control.
        ui.interact(rect, id, Sense::hover());
        if !enabled {
            self.title_press = None;
            self.title_click = None;
            return;
        }
        let (events, current_press, window_position, maximized, double_clicked) =
            ui.input(|input| {
                let events = input
                    .events
                    .iter()
                    .filter(|event| {
                        matches!(
                            event,
                            Event::PointerMoved(_)
                                | Event::PointerButton { .. }
                                | Event::PointerGone
                                | Event::WindowFocused(false)
                        )
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                let current_press = input.pointer.primary_down()
                    && input
                        .events
                        .iter()
                        .rev()
                        .find_map(|event| match event {
                            Event::PointerButton {
                                button, pressed, ..
                            } => Some(*button == PointerButton::Primary && *pressed),
                            _ => None,
                        })
                        .unwrap_or(false);
                (
                    events,
                    current_press,
                    input.viewport().outer_rect.map(|rect| rect.min),
                    input.viewport().maximized.unwrap_or(false),
                    input.pointer.button_double_clicked(PointerButton::Primary),
                )
            });
        if events
            .iter()
            .any(|event| matches!(event, Event::PointerGone | Event::WindowFocused(false)))
        {
            self.title_press = None;
            self.title_click = None;
            return;
        }
        if let Some(press) = &mut self.title_press {
            if press
                .window_position
                .zip(window_position)
                .is_some_and(|(before, now)| before != now)
            {
                press.moved = true;
            }
        }
        let mut start_drag = false;
        let mut toggle_maximized = false;
        for event in events {
            match event {
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    ..
                } => {
                    // No dependency on egui's previous dragged id: a native
                    // gesture is allowed to consume its release entirely.
                    if self.title_press.take().is_some() {
                        self.title_click = None;
                    }
                    let valid = pos.is_finite()
                        && rect.intersect(ui.clip_rect()).contains(pos)
                        && ui
                            .ctx()
                            .layer_id_at(pos)
                            .is_none_or(|layer| layer == ui.layer_id());
                    if valid {
                        self.title_press = Some(TitlePress {
                            id,
                            position: pos,
                            window_position,
                            moved: false,
                            native_started: false,
                        });
                        start_drag = current_press;
                    } else {
                        self.title_click = None;
                    }
                }
                Event::PointerMoved(pos) => {
                    if let Some(press) = &mut self.title_press {
                        press.moved |= !pos.is_finite()
                            || pos.distance_sq(press.position)
                                > TITLE_CLICK_SLOP * TITLE_CLICK_SLOP;
                    }
                }
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    ..
                } => {
                    if let Some(press) = self.title_press.take() {
                        self.blocks_input |= press.native_started;
                        let click = press.id == id
                            && !press.moved
                            && pos.is_finite()
                            && pos.distance_sq(press.position)
                                <= TITLE_CLICK_SLOP * TITLE_CLICK_SLOP
                            && rect.contains(pos);
                        if click && self.title_click == Some(id) && double_clicked {
                            toggle_maximized = true;
                            self.title_click = None;
                        } else {
                            self.title_click = click.then_some(id);
                        }
                    }
                }
                Event::PointerButton { .. } => {
                    self.title_press = None;
                    self.title_click = None;
                    start_drag = false;
                }
                _ => {}
            }
        }
        if start_drag && current_press {
            if let Some(press) = &mut self.title_press {
                press.native_started = true;
                self.blocks_input = true;
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
        } else if toggle_maximized && !current_press {
            self.blocks_input = true;
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        }
        // The compositor owns the drag after StartDrag. Do not keep all UI
        // blocked waiting indefinitely for an Up it is permitted to swallow.
    }

    /// Three independent 44-point targets; profile busy state is not involved.
    pub(super) fn controls(&self, ui: &mut egui::Ui, rect: Rect) {
        debug_assert_eq!(rect.size(), egui::vec2(132.0, 44.0));
        let colors = theme::colors(ui.ctx());
        let maximized = ui.input(|input| input.viewport().maximized.unwrap_or(false));
        let fullscreen = ui.input(|input| input.viewport().fullscreen.unwrap_or(false));
        for (index, id, label) in [
            (0, "genez_minimize", tr("Réduire")),
            (
                1,
                "genez_maximize",
                if maximized {
                    tr("Restaurer")
                } else {
                    tr("Agrandir")
                },
            ),
            (2, "genez_close", tr("Fermer Genez")),
        ] {
            let target = Rect::from_min_size(
                rect.min + egui::vec2(index as f32 * 44.0, 0.0),
                egui::Vec2::splat(44.0),
            );
            let enabled = self.actions_enabled(ui) && (index != 1 || !fullscreen);
            let id = egui::Id::new(id);
            let response = ui.interact(target, id, Sense::click());
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label)
            });
            let hover = ui.ctx().animate_bool_with_time(
                id.with("hover"),
                enabled && (response.hovered() || response.has_focus()),
                theme::motion_time(ui.ctx()),
            );
            if hover > 0.0 {
                ui.painter()
                    .rect_filled(target, 22.0, colors.hover.gamma_multiply(hover));
            }
            if enabled && response.is_pointer_button_down_on() {
                ui.painter().rect_filled(target, 22.0, colors.pressed);
            }
            if response.has_focus() {
                widgets::focus_ring(ui, target.shrink(1.0), 22.0, colors.accent);
            }
            let ink = if !enabled {
                colors.disabled
            } else if response.hovered() || response.has_focus() {
                colors.text
            } else {
                colors.muted
            };
            match index {
                0 => {
                    ui.painter().line_segment(
                        [
                            target.center() - egui::vec2(6.0, 0.0),
                            target.center() + egui::vec2(6.0, 0.0),
                        ],
                        Stroke::new(1.2_f32, ink),
                    );
                }
                1 => {
                    ui.painter().rect_stroke(
                        Rect::from_center_size(target.center(), egui::Vec2::splat(11.0)),
                        0.0,
                        Stroke::new(1.2_f32, ink),
                        egui::StrokeKind::Inside,
                    );
                }
                _ => widgets::paint_icon(
                    ui,
                    target.center(),
                    widgets::Icon::Close,
                    ink,
                    theme::ICON_SIZE * 0.5,
                ),
            }
            if enabled && !self.blocks_input && response.clicked() {
                ui.ctx().send_viewport_cmd(match index {
                    0 => egui::ViewportCommand::Minimized(true),
                    1 => egui::ViewportCommand::Maximized(!maximized),
                    _ => egui::ViewportCommand::Close,
                });
            }
            response
                .on_hover_cursor(if enabled {
                    CursorIcon::PointingHand
                } else {
                    CursorIcon::Default
                })
                .on_hover_text(label);
        }
    }

    pub(super) fn begin_frame(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| {
            !input.focused
                || !input.viewport().focused.unwrap_or(true)
                || input
                    .events
                    .iter()
                    .any(|event| matches!(event, Event::PointerGone | Event::WindowFocused(false)))
        }) {
            self.title_press = None;
            self.title_click = None;
        }
        let (enabled, pressed, down, any_down, interrupted, current_press, hover) =
            ctx.input(|input| {
                let viewport = input.viewport();
                (
                    input.focused
                        && viewport.focused.unwrap_or(true)
                        && !viewport.maximized.unwrap_or(false)
                        && !viewport.fullscreen.unwrap_or(false),
                    input.events.iter().rev().find_map(|event| match event {
                        Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed: true,
                            ..
                        } => Some(*pos),
                        _ => None,
                    }),
                    input.pointer.primary_down(),
                    input.pointer.any_down(),
                    input.events.iter().any(|event| {
                        matches!(event, Event::PointerGone | Event::WindowFocused(false))
                    }),
                    input
                        .events
                        .iter()
                        .rev()
                        .find_map(|event| match event {
                            Event::PointerButton {
                                button, pressed, ..
                            } => Some(*button == PointerButton::Primary && *pressed),
                            _ => None,
                        })
                        .unwrap_or(false),
                    input.pointer.hover_pos(),
                )
            });
        self.cursor = None;
        self.blocks_input = false;
        if !enabled {
            self.blocks_input = self.active.take().is_some();
            return;
        }
        // A fresh press always starts a new gesture. In particular, the native
        // compositor may have swallowed the previous gesture's button release.
        if let Some(position) = pressed {
            self.active = None;
            if let Some(direction) = resize_direction(ctx.screen_rect(), position) {
                self.blocks_input = true;
                if down && !interrupted && current_press {
                    // Wayland requires the current button-press serial; X11
                    // also expects Button1 to be held. Never defer to a drag
                    // threshold or issue this after a batched button release.
                    ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
                    self.active = Some(direction);
                    self.cursor = Some(resize_cursor(direction));
                }
            }
            return;
        }
        if let Some(direction) = self.active {
            // Own the final release frame as well: it must not become a click
            // in the web page. PointerGone does not clear egui's held buttons.
            self.blocks_input = true;
            if !down || interrupted {
                self.active = None;
            } else {
                self.cursor = Some(resize_cursor(direction));
            }
            return;
        }
        // Moving a page drag onto an edge must never start a window gesture.
        if !any_down {
            self.cursor = hover
                .and_then(|position| resize_direction(ctx.screen_rect(), position))
                .map(resize_cursor);
        }
    }

    pub(super) fn finish_frame(&self, ctx: &egui::Context) {
        // Apply after the chrome and page so their hover cursors cannot hide
        // the window edge cursor. No overlay widgets or repaint loop needed.
        if let Some(cursor) = self.cursor {
            ctx.set_cursor_icon(cursor);
        }
    }
}

fn resize_direction(bounds: Rect, position: egui::Pos2) -> Option<ResizeDirection> {
    if !bounds.is_positive() || !bounds.contains(position) {
        return None;
    }
    let left = position.x - bounds.left();
    let right = bounds.right() - position.x;
    let top = position.y - bounds.top();
    let bottom = bounds.bottom() - position.y;
    use ResizeDirection as D;
    if left < CORNER && top < CORNER {
        Some(D::NorthWest)
    } else if right < CORNER && top < CORNER {
        Some(D::NorthEast)
    } else if left < CORNER && bottom < CORNER {
        Some(D::SouthWest)
    } else if right < CORNER && bottom < CORNER {
        Some(D::SouthEast)
    } else if left < EDGE {
        Some(D::West)
    } else if right < EDGE {
        Some(D::East)
    } else if top < EDGE {
        Some(D::North)
    } else if bottom < EDGE {
        Some(D::South)
    } else {
        None
    }
}

fn resize_cursor(direction: ResizeDirection) -> CursorIcon {
    use ResizeDirection as D;
    match direction {
        D::North | D::South => CursorIcon::ResizeVertical,
        D::East | D::West => CursorIcon::ResizeHorizontal,
        D::NorthEast | D::SouthWest => CursorIcon::ResizeNeSw,
        D::NorthWest | D::SouthEast => CursorIcon::ResizeNwSe,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_corners_and_outside_use_window_coordinates() {
        let bounds = Rect::from_min_max(egui::pos2(20.0, 40.0), egui::pos2(1020.0, 740.0));
        for (offset, expected) in [
            ((3.0, 3.0), ResizeDirection::NorthWest),
            ((997.0, 3.0), ResizeDirection::NorthEast),
            ((3.0, 697.0), ResizeDirection::SouthWest),
            ((997.0, 697.0), ResizeDirection::SouthEast),
            ((500.0, 3.0), ResizeDirection::North),
            ((500.0, 697.0), ResizeDirection::South),
            ((3.0, 350.0), ResizeDirection::West),
            ((997.0, 350.0), ResizeDirection::East),
        ] {
            assert_eq!(
                resize_direction(bounds, bounds.min + egui::vec2(offset.0, offset.1)),
                Some(expected)
            );
        }
        assert_eq!(resize_direction(bounds, bounds.center()), None);
        assert_eq!(resize_direction(bounds, egui::pos2(19.0, 300.0)), None);
        assert_eq!(resize_direction(bounds, egui::pos2(1021.0, 300.0)), None);
        assert_eq!(resize_direction(bounds, egui::pos2(35.0, 55.0)), None);
    }

    struct Header {
        ctx: egui::Context,
        chrome: WindowChrome,
        viewport: egui::ViewportInfo,
        time: f64,
    }
    impl Header {
        fn new() -> Self {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut header = Self {
                ctx,
                chrome: WindowChrome::default(),
                viewport: egui::ViewportInfo {
                    outer_rect: Some(Rect::from_min_size(
                        egui::pos2(100.0, 200.0),
                        egui::vec2(800.0, 500.0),
                    )),
                    ..Default::default()
                },
                time: 0.0,
            };
            header.draw(vec![]);
            header
        }
        fn draw(&mut self, events: Vec<Event>) -> Vec<egui::ViewportCommand> {
            self.time += 1.0 / 60.0;
            let output = self.ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 500.0),
                    )),
                    time: Some(self.time),
                    focused: self.viewport.focused.unwrap_or(true),
                    viewports: [(egui::ViewportId::ROOT, self.viewport.clone())]
                        .into_iter()
                        .collect(),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    self.chrome.begin_frame(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        self.chrome.title_bar(
                            ui,
                            Rect::from_min_max(egui::pos2(40.0, 20.0), egui::pos2(620.0, 64.0)),
                            egui::Id::new("native_test_title"),
                        );
                        self.chrome.controls(
                            ui,
                            Rect::from_min_size(egui::pos2(644.0, 20.0), egui::vec2(132.0, 44.0)),
                        );
                    });
                    self.chrome.finish_frame(ctx);
                },
            );
            output
                .viewport_output
                .values()
                .flat_map(|viewport| viewport.commands.clone())
                .collect()
        }
        fn button(&mut self, position: egui::Pos2, pressed: bool) -> Vec<egui::ViewportCommand> {
            self.draw(vec![
                Event::PointerMoved(position),
                pointer(position, PointerButton::Primary, pressed),
            ])
        }
        fn control_center(&self, id: &str) -> egui::Pos2 {
            self.ctx
                .read_response(egui::Id::new(id))
                .unwrap()
                .rect
                .center()
        }
    }
    fn pointer(position: egui::Pos2, button: PointerButton, pressed: bool) -> Event {
        Event::PointerButton {
            pos: position,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }
    fn only_drag(commands: &[egui::ViewportCommand]) {
        assert_eq!(commands, &[egui::ViewportCommand::StartDrag]);
    }

    #[test]
    fn consecutive_native_title_drags_use_each_real_press_with_or_without_release() {
        for swallowed_up in [false, true] {
            let mut header = Header::new();
            let start = egui::pos2(120.0, 40.0);
            let moved = egui::pos2(180.0, 40.0);
            for _ in 0..4 {
                only_drag(&header.button(start, true));
                assert!(header.chrome.blocks_input());
                assert!(header.draw(vec![Event::PointerMoved(moved)]).is_empty());
                // Native ownership cannot stall the rest of the UI forever
                // merely because its final release is never delivered.
                assert!(!header.chrome.blocks_input());
                if !swallowed_up {
                    assert!(header.button(moved, false).is_empty());
                    assert!(header.chrome.blocks_input());
                }
            }
        }
    }

    #[test]
    fn first_control_click_after_a_swallowed_title_release_remains_usable() {
        for (id, expected) in [
            ("genez_minimize", egui::ViewportCommand::Minimized(true)),
            ("genez_maximize", egui::ViewportCommand::Maximized(true)),
            ("genez_close", egui::ViewportCommand::Close),
        ] {
            let mut header = Header::new();
            only_drag(&header.button(egui::pos2(120.0, 40.0), true));
            // No Up, PointerGone, focus change or synthetic input reset.
            let control = header.control_center(id);
            assert!(header.button(control, true).is_empty());
            assert_eq!(
                header.button(control, false),
                vec![expected],
                "First post-native click on {id} must work"
            );
        }
    }

    #[test]
    fn title_release_over_window_controls_does_not_activate_them() {
        for (id, expected) in [
            ("genez_minimize", egui::ViewportCommand::Minimized(true)),
            ("genez_maximize", egui::ViewportCommand::Maximized(true)),
            ("genez_close", egui::ViewportCommand::Close),
        ] {
            let mut header = Header::new();
            only_drag(&header.button(egui::pos2(120.0, 40.0), true));
            let control = header.control_center(id);
            assert!(header.draw(vec![Event::PointerMoved(control)]).is_empty());
            assert!(header.button(control, false).is_empty());
            assert!(header.chrome.blocks_input());
            assert!(header.button(control, true).is_empty());
            assert_eq!(header.button(control, false), vec![expected]);
        }
    }

    #[test]
    fn interrupted_native_title_gestures_recover_on_the_next_press() {
        for interruption in [Event::PointerGone, Event::WindowFocused(false)] {
            let mut header = Header::new();
            let start = egui::pos2(120.0, 40.0);
            only_drag(&header.button(start, true));
            assert!(header.draw(vec![interruption]).is_empty());
            only_drag(&header.button(start, true));
            assert!(header.button(start, false).is_empty());
        }
    }

    #[test]
    fn only_two_completed_title_clicks_toggle_maximize_or_restore() {
        for maximized in [false, true] {
            let mut header = Header::new();
            header.viewport.maximized = Some(maximized);
            let start = egui::pos2(120.0, 40.0);
            only_drag(&header.button(start, true));
            assert!(header.button(start, false).is_empty());
            only_drag(&header.button(start, true));
            assert_eq!(
                header.button(start, false),
                vec![egui::ViewportCommand::Maximized(!maximized)]
            );
        }
    }

    #[test]
    fn moving_the_native_window_does_not_turn_the_next_click_into_a_double_click() {
        let mut header = Header::new();
        let start = egui::pos2(120.0, 40.0);
        only_drag(&header.button(start, true));
        // The compositor may update the window position without delivering
        // motion events in window-local coordinates during a native move.
        header.viewport.outer_rect = header
            .viewport
            .outer_rect
            .map(|rect| rect.translate(egui::vec2(40.0, 20.0)));
        assert!(header.button(start, false).is_empty());
        only_drag(&header.button(start, true));
        assert!(header.button(start, false).is_empty());
    }

    #[test]
    fn native_title_drag_rejects_batched_releases_chords_and_page_drags() {
        let start = egui::pos2(120.0, 40.0);
        for events in [
            vec![
                pointer(start, PointerButton::Primary, true),
                pointer(start, PointerButton::Primary, false),
            ],
            vec![pointer(start, PointerButton::Secondary, true)],
            vec![
                pointer(start, PointerButton::Primary, true),
                pointer(start, PointerButton::Secondary, false),
            ],
        ] {
            let mut header = Header::new();
            assert!(header.draw(events).is_empty());
        }
        let mut header = Header::new();
        assert!(header.button(egui::pos2(120.0, 240.0), true).is_empty());
        assert!(header.draw(vec![Event::PointerMoved(start)]).is_empty());
        assert!(header.button(start, false).is_empty());
        header.viewport.fullscreen = Some(true);
        assert!(header.button(start, true).is_empty());
    }

    #[test]
    fn native_edge_resize_keeps_priority_over_the_title_and_controls() {
        let mut header = Header::new();
        assert_eq!(
            header.button(egui::pos2(3.0, 40.0), true),
            vec![egui::ViewportCommand::BeginResize(ResizeDirection::West)]
        );
        assert!(header
            .draw(vec![Event::PointerMoved(egui::pos2(120.0, 40.0))])
            .is_empty());
        assert!(header.button(egui::pos2(120.0, 40.0), false).is_empty());
        only_drag(&header.button(egui::pos2(120.0, 40.0), true));
    }
}
