//! Shared command rows for the application menu and native context menus.
//! Labels and group names are presentation only. Selection uses command IDs.
use super::{focus_ring, paint_elided_text, paint_icon, theme, Icon};
use eframe::egui::{self, Align2, Color32, Id, Key, Modifiers, Rect, Response, Sense, Stroke, Ui};

const ROW_HEIGHT: f32 = 34.;
const CORNER: f32 = 8.;
const INSET: f32 = 10.;

enum Mark {
    Icon(Icon),
    Dot(Color32),
}

pub(crate) struct Item<'a> {
    mark: Mark,
    label: &'a str,
    hint: &'a str,
    selected: bool,
    danger: bool,
    enabled: bool,
}

impl<'a> Item<'a> {
    pub(crate) fn new(icon: Icon, label: &'a str) -> Self {
        Self {
            mark: Mark::Icon(icon),
            label,
            hint: "",
            selected: false,
            danger: false,
            enabled: true,
        }
    }

    pub(crate) fn group(label: &'a str, [r, g, b]: [u8; 3]) -> Self {
        Self {
            mark: Mark::Dot(Color32::from_rgb(r, g, b)),
            ..Self::new(Icon::Folder, label)
        }
    }

    pub(crate) fn hint(mut self, hint: &'a str) -> Self {
        self.hint = hint;
        self
    }

    pub(crate) fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub(crate) fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub(crate) fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub(crate) fn show(self, ui: &mut Ui) -> Response {
        self.row(ui, None, false)
    }

    fn row(self, ui: &mut Ui, id: Option<Id>, keyboard: bool) -> Response {
        let (auto, rect) = ui.allocate_space(egui::vec2(ui.available_width(), ROW_HEIGHT));
        let enabled = self.enabled && ui.is_enabled();
        let response = ui.interact(
            rect,
            id.unwrap_or(auto),
            if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                enabled,
                self.selected,
                self.label,
            )
        });
        if response.gained_focus() {
            response.scroll_to_me(None);
        }
        let response = if enabled {
            response.on_hover_cursor(egui::CursorIcon::PointingHand)
        } else {
            response
        };
        if !ui.is_rect_visible(rect) {
            return response;
        }
        let c = theme::colors(ui.ctx());
        let hot = enabled && (response.has_focus() || (!keyboard && response.hovered()));
        let fill = if response.is_pointer_button_down_on() {
            c.pressed
        } else if hot && self.danger {
            c.error_background
        } else if hot {
            c.hover
        } else if self.selected {
            c.rail_selected
        } else {
            Color32::TRANSPARENT
        };
        if fill != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, CORNER, fill);
        }
        let ink = if !enabled {
            c.disabled
        } else if self.danger {
            theme::error_ink(
                c.error,
                if fill == Color32::TRANSPARENT {
                    c.panel
                } else {
                    fill
                },
            )
        } else if self.selected && !hot {
            c.rail_selected_text
        } else {
            c.text
        };
        if response.has_focus() {
            focus_ring(
                ui,
                rect.shrink(1.),
                CORNER,
                if self.danger { ink } else { c.accent },
            );
        }
        let secondary = if !enabled || self.selected || hot {
            ink
        } else {
            c.muted
        };
        let center = rect.left_center() + egui::vec2(INSET + 8., 0.);
        match self.mark {
            Mark::Icon(icon) => paint_icon(
                ui,
                center,
                icon,
                if self.danger { ink } else { secondary },
                8.,
            ),
            Mark::Dot(tint) => {
                ui.painter().circle_filled(center, 5., tint);
                ui.painter()
                    .circle_stroke(center, 5., Stroke::new(1.0_f32, c.muted));
            }
        }
        let mut label = Rect::from_min_max(
            rect.min + egui::vec2(36., 0.),
            rect.max - egui::vec2(INSET, 0.),
        );
        if self.selected {
            paint_icon(
                ui,
                label.right_center() - egui::vec2(7., 0.),
                Icon::Check,
                ink,
                8.,
            );
            label.max.x -= 24.;
        } else if !self.hint.is_empty() {
            let hint = ui.painter().text(
                label.right_center(),
                Align2::RIGHT_CENTER,
                self.hint,
                theme::body(11.5),
                if self.danger && hot {
                    ink
                } else if enabled {
                    c.muted
                } else {
                    c.disabled
                },
            );
            label.max.x = hint.left() - 10.;
        }
        if paint_elided_text(ui, label, self.label, theme::body(13.), ink) {
            response.on_hover_text(self.label)
        } else {
            response
        }
    }
}

pub(crate) fn divider(ui: &mut Ui) {
    let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), 9.));
    let line = rect.shrink2(egui::vec2(INSET, 0.));
    ui.painter().hline(
        line.x_range(),
        line.center().y,
        Stroke::new(1.0_f32, theme::colors(ui.ctx()).border_subtle),
    );
}

enum Entry<'a, A> {
    Command(Item<'a>, A),
    Inactive(Item<'a>),
    Section(&'a str),
    Divider,
    Note(&'a str),
}

/// Constructed only while the menu is open. Borrow labels from the live model.
pub(crate) struct List<'a, A>(Vec<Entry<'a, A>>);

impl<'a, A> List<'a, A> {
    pub(crate) fn new() -> Self {
        Self(Vec::new())
    }

    pub(crate) fn add(&mut self, item: Item<'a>, action: A) {
        self.0.push(if item.enabled {
            Entry::Command(item, action)
        } else {
            Entry::Inactive(item)
        });
    }

    pub(crate) fn section(&mut self, title: &'a str) {
        self.0.push(Entry::Section(title));
    }

    pub(crate) fn note(&mut self, text: &'a str) {
        self.0.push(Entry::Note(text));
    }

    fn draw(self, ui: &mut Ui, id: Id, keyboard: bool) -> Option<A> {
        let mut command = None;
        let mut index = 0;
        for entry in self.0 {
            match entry {
                Entry::Command(item, action) => {
                    if item
                        .row(ui, Some(id.with(("command", index))), keyboard)
                        .clicked()
                    {
                        command = Some(action);
                    }
                    index += 1;
                }
                Entry::Inactive(item) => {
                    item.show(ui);
                }
                Entry::Divider => divider(ui),
                Entry::Section(text) => {
                    let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), 26.));
                    paint_elided_text(
                        ui,
                        rect.shrink2(egui::vec2(INSET, 0.)),
                        text,
                        theme::strong(11.5),
                        theme::colors(ui.ctx()).muted,
                    );
                }
                Entry::Note(text) => {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(10, 4))
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(text)
                                        .font(theme::body(12.))
                                        .color(theme::colors(ui.ctx()).muted),
                                )
                                .wrap()
                                .selectable(false),
                            );
                        });
                }
            }
        }
        command
    }

    pub(crate) fn divide(&mut self) {
        self.0.push(Entry::Divider);
    }
}

/// Keep keyboard navigation inside the popup, including when a long list scrolls.
/// Section headings and explanatory text are never keyboard stops.
pub(crate) struct Popup {
    position: egui::Pos2,
    opening: bool,
    cursor: Option<usize>,
}

pub(crate) enum Outcome<A> {
    Open,
    Dismiss,
    Run(A),
}

impl Popup {
    pub(crate) fn new(position: egui::Pos2, keyboard: bool) -> Self {
        Self {
            position,
            opening: true,
            cursor: keyboard.then_some(0),
        }
    }

    fn navigate(&mut self, ctx: &egui::Context, count: usize) {
        ctx.input_mut(|input| {
            let none = Modifiers::NONE;
            let last = count - 1;
            let current = self.cursor.map(|i| i.min(last));
            self.cursor = if input.consume_key(none, Key::Home) {
                Some(0)
            } else if input.consume_key(none, Key::End) {
                Some(last)
            } else if input.consume_key(none, Key::ArrowUp)
                || input.consume_key(Modifiers::SHIFT, Key::Tab)
            {
                Some(current.and_then(|i| i.checked_sub(1)).unwrap_or(last))
            } else if input.consume_key(none, Key::ArrowDown) || input.consume_key(none, Key::Tab) {
                Some(current.map_or(0, |i| (i + 1) % count))
            } else {
                current
            };
        });
    }

    pub(crate) fn show<A>(
        &mut self,
        ctx: &egui::Context,
        id: Id,
        frame: egui::Frame,
        list: List<'_, A>,
    ) -> Outcome<A> {
        let count = list
            .0
            .iter()
            .filter(|e| matches!(e, Entry::Command(..)))
            .count();
        if count == 0 {
            return Outcome::Dismiss;
        }
        let row_id = |index: usize| id.with(("command", index));
        // A stationary pointer must not light up a second row during keyboard navigation.
        if ctx.input(|i| i.pointer.delta() != egui::Vec2::ZERO || i.pointer.any_pressed())
            && !self.opening
        {
            if let Some(cursor) = self.cursor.take() {
                ctx.memory_mut(|m| m.surrender_focus(row_id(cursor)));
            }
        }
        self.navigate(ctx, count);
        if let Some(cursor) = self.cursor {
            ctx.memory_mut(|m| m.request_focus(row_id(cursor)));
        }
        let opening = std::mem::take(&mut self.opening);
        let bounds = ctx.screen_rect().shrink(6.);
        let width = (bounds.width() - 16.).clamp(1., 284.);
        let height = (bounds.height() - 16.).clamp(1., 496.);
        let area = egui::Area::new(id)
            .order(egui::Order::Foreground)
            .fixed_pos(self.position)
            .constrain_to(bounds)
            .movable(false)
            .fade_in(false);
        // A transparent modal backdrop consumes outside clicks, including on
        // close buttons and other native controls.
        let modal = egui::Modal::new(id)
            .area(area)
            .backdrop_color(Color32::TRANSPARENT)
            .frame(
                frame
                    .inner_margin(6)
                    .corner_radius(14)
                    .stroke(Stroke::new(1.0_f32, theme::colors(ctx).border)),
            )
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.set_max_height(height);
                ui.spacing_mut().item_spacing.y = 0.;
                let mut scroll = egui::ScrollArea::vertical()
                    .id_salt(id)
                    .max_height(height)
                    .auto_shrink([false, true]);
                if opening {
                    scroll = scroll.vertical_scroll_offset(0.);
                }
                scroll
                    .show(ui, |ui| list.draw(ui, id, self.cursor.is_some()))
                    .inner
            });
        ctx.move_to_top(modal.response.layer_id);
        if let Some(action) = modal.inner {
            Outcome::Run(action)
        } else if !opening
            && (modal.backdrop_response.clicked() || modal.response.clicked_elsewhere())
        {
            Outcome::Dismiss
        } else {
            Outcome::Open
        }
    }
}
