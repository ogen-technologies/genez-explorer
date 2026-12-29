//! A single ordered projection, hit test and scroll model serves all three positions.
use super::*;
use egui::{Id, Pos2, Rect, Vec2};
use genez_application::{
    Browser, TabDrop, TabGroupId, TabItem, TabLayoutPreferences, TabMove, TabPlacement,
};
mod drag;
mod menu;
mod row;
use drag::TabDragState;
use menu::{Action, GroupEditor, TabMenu};

fn widget_id(item: TabItem) -> Id {
    match item {
        TabItem::Tab(id) => Id::new(("browser_tab", id)),
        TabItem::Group(id) => Id::new(("tab_group", id)),
    }
}

const SIDE_TAB_HEIGHT: f32 = 44.0 * 0.8;
const SIDE_TAB_GAP: f32 = 4.0 * 0.8;
const TOP_GAP: f32 = 4.0;
const TOP_LEADING: f32 = 15.0;
const TOP_TEXT_SIZE: f32 = 12.0;
const LABEL_END_GAP: f32 = 3.0;

// A slot includes the trailing gap. Its boundaries drive painting,
// hit testing, drag destinations and visibility in both orientations.
#[derive(Clone, Copy, Default)]
struct Slot {
    start: f32,
    end: f32,
}

#[derive(Clone, Copy, Default)]
struct Measurement {
    key: Option<Id>,
    preferred: f32,
    counter: f32,
}

#[derive(Clone, Copy)]
struct Entry {
    item: TabItem,
    index: usize,
    members: usize,
    group_index: Option<usize>,
    slot: Slot,
    measurement: Measurement,
}

#[derive(Default)]
pub(crate) struct TabUi {
    pub(crate) layout: TabLayoutPreferences,
    pub(crate) layout_dirty: bool,
    rows: Vec<Entry>,
    revision: Option<(u64, u64)>,
    scroll: f32,
    viewport: Option<(bool, u32)>,
    drag: Option<TabDragState>,
    resizing: bool,
    pub(super) slider_width: Option<u16>,
    pending_focus: Option<Id>,
    menu: Option<TabMenu>,
    editor: Option<GroupEditor>,
}

impl TabUi {
    pub(crate) fn side(&self) -> bool {
        self.layout.placement != TabPlacement::Top
    }

    pub(super) fn popup_open(&self) -> bool {
        self.menu.is_some() || self.editor.is_some()
    }

    pub(crate) fn blocked(&self) -> bool {
        self.drag.is_some() || self.popup_open() || self.resizing
    }

    pub(crate) fn cancel(&mut self) {
        self.drag = None;
        self.pending_focus = None;
        self.menu = None;
        self.editor = None;
        self.resizing = false;
        self.slider_width = None;
    }

    pub(crate) fn set_layout(&mut self, layout: TabLayoutPreferences) {
        if layout != self.layout {
            self.cancel();
            self.layout = layout;
            self.viewport = None;
            self.layout_dirty = true;
        }
    }

    // Do not retain copies of titles or group names in the projection.
    fn refresh(&mut self, browser: &Browser) {
        let key = (browser.tab_revision(), browser.active_tab);
        if self.revision == Some(key) {
            return;
        }
        self.revision = Some(key);
        self.viewport = None;
        self.rows.clear();
        let mut previous = None;
        let mut group_index = None;
        let mut collapsed = false;
        for (index, tab) in browser.tabs.iter().enumerate() {
            if previous != tab.group() {
                previous = tab.group();
                collapsed = false;
                group_index =
                    previous.and_then(|id| browser.tab_groups().iter().position(|g| g.id == id));
                if let Some(group) = group_index.map(|i| &browser.tab_groups()[i]) {
                    collapsed = group.collapsed;
                    self.rows.push(Entry {
                        item: TabItem::Group(group.id),
                        group_index,
                        index,
                        slot: Slot::default(),
                        measurement: Measurement::default(),
                        members: browser.tabs[index..]
                            .iter()
                            .take_while(|t| t.group() == previous)
                            .count(),
                    });
                }
            }
            if !collapsed || tab.id == browser.active_tab {
                self.rows.push(Entry {
                    item: TabItem::Tab(tab.id),
                    group_index,
                    index,
                    members: 0,
                    slot: Slot::default(),
                    measurement: Measurement::default(),
                });
            }
        }
    }

    fn layout_strip(&mut self, ui: &egui::Ui, browser: &Browser, mut rect: Rect) -> Strip {
        self.refresh(browser);
        let vertical = self.side();
        let mut preferred = 0.0;
        let mut flexible = 0.0;
        // Only long labels give up space when crowded. Keep the compact
        // width of short tabs and the previous 136-point overflow threshold.
        const COMPACT_STEP: f32 = 136.0;
        if !vertical {
            let scale = ui.ctx().pixels_per_point().to_bits();
            for entry in &mut self.rows {
                entry.measure_top(ui, browser, scale);
                preferred += entry.measurement.preferred;
                flexible += (entry.measurement.preferred - COMPACT_STEP).max(0.0);
            }
        }
        let shrink = if flexible > 0.0 {
            ((preferred - rect.width()) / flexible).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let mut total = 0.0;
        for entry in &mut self.rows {
            let step = if vertical {
                SIDE_TAB_HEIGHT + SIDE_TAB_GAP
            } else {
                let width = entry.measurement.preferred;
                width - shrink * (width - COMPACT_STEP).max(0.0)
            };
            let end = total + step;
            if entry.slot.end != end {
                self.viewport = None;
            }
            entry.slot = Slot { start: total, end };
            total = end;
        }
        if !vertical {
            rect.max.x = rect.left() + rect.width().min(total);
        }
        Strip {
            rect,
            total,
            vertical,
            compact: vertical && self.layout.collapsed,
        }
    }

    fn update_scroll(&mut self, ctx: &egui::Context, strip: Strip, active: u64) {
        let length = strip.length();
        let limit = (strip.total - length).max(0.0);
        let key = (strip.vertical, length.to_bits());
        if self.viewport != Some(key) {
            if let Some(row) = self
                .rows
                .iter()
                .find(|row| row.item == TabItem::Tab(active))
            {
                let Slot { start, end } = row.slot;
                if start < self.scroll || end > self.scroll + length {
                    self.scroll = (start + end - length) * 0.5;
                }
            }
            self.viewport = Some(key);
        }
        if let Some(point) = ctx.pointer_hover_pos().filter(|p| strip.rect.contains(*p)) {
            let delta = ctx.input(|i| i.raw_scroll_delta);
            self.scroll -= delta.x + delta.y;
            if self.drag.is_some() {
                let pos = strip.coordinate(point);
                let speed = ((pos - length + 28.0).max(0.0) - (28.0 - pos).max(0.0)) * 18.0;
                let next =
                    (self.scroll + speed * ctx.input(|i| i.stable_dt.min(0.05))).clamp(0.0, limit);
                if next != self.scroll {
                    self.scroll = next;
                    ctx.request_repaint();
                }
            }
        }
        self.scroll = self.scroll.clamp(0.0, limit);
    }
}

#[derive(Clone, Copy)]
struct Strip {
    rect: Rect,
    total: f32,
    vertical: bool,
    compact: bool,
}

impl Strip {
    fn length(self) -> f32 {
        if self.vertical {
            self.rect.height()
        } else {
            self.rect.width()
        }
    }

    fn coordinate(self, point: Pos2) -> f32 {
        if self.vertical {
            point.y - self.rect.top()
        } else {
            point.x - self.rect.left()
        }
    }

    fn row(self, slot: Slot, scroll: f32) -> Rect {
        let offset = slot.start - scroll;
        if self.vertical {
            Rect::from_min_size(
                self.rect.min + egui::vec2(0.0, offset),
                egui::vec2(self.rect.width(), SIDE_TAB_HEIGHT),
            )
        } else {
            Rect::from_min_size(
                self.rect.min + egui::vec2(offset, 0.0),
                egui::vec2(slot.end - slot.start - TOP_GAP, self.rect.height()),
            )
        }
    }
}

impl GenezApp {
    pub(super) fn strip_menu(&mut self, ctx: &egui::Context, pos: Pos2, keyboard: bool) {
        if !self.tab_ui.blocked() {
            self.tab_action(ctx, Action::Menu(None, pos, keyboard));
        }
    }

    pub(crate) fn tab_input(&mut self, ctx: &egui::Context) -> bool {
        let blocked = self.tab_ui.blocked();
        if self.confirm_clear || self.window_chrome.blocks_input() || !ctx.input(|i| i.focused) {
            if self.tab_ui.editor.is_some() {
                GroupEditor::clear_input(ctx);
            }
            self.tab_ui.cancel();
            return blocked;
        }
        if blocked {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
                self.tab_ui.dismiss(ctx);
            }
            return true;
        }
        // The modal still owns focus during its dismissal pass.
        if let Some(id) = self.tab_ui.pending_focus.take() {
            ctx.memory_mut(|m| m.request_focus(id));
        }
        false
    }

    pub(super) fn draw_tabs(&mut self, ui: &mut egui::Ui, space: Rect) -> Rect {
        let strip = self.tab_ui.layout_strip(ui, &self.browser, space);
        let rect = strip.rect;
        let enabled = !self.confirm_clear
            && !self.window_chrome.blocks_input()
            && self.tab_ui.menu.is_none()
            && self.tab_ui.editor.is_none();
        if enabled {
            self.tab_ui
                .update_scroll(ui.ctx(), strip, self.browser.active_tab);
        }
        let mut action = None;
        widgets::in_rect(ui, rect, |ui| {
            if !enabled {
                ui.disable();
            }
            let first = self
                .tab_ui
                .rows
                .partition_point(|entry| entry.slot.end <= self.tab_ui.scroll);
            for &entry in &self.tab_ui.rows[first..] {
                if entry.slot.start >= self.tab_ui.scroll + strip.length() {
                    break;
                }
                let row = strip.row(entry.slot, self.tab_ui.scroll);
                let (response, cmd) = self.tab_row(ui, entry, row, strip);
                if cmd.is_some() {
                    action = cmd;
                }
                if response.drag_started_by(egui::PointerButton::Primary) && enabled {
                    self.tab_ui.drag = Some(TabDragState::new(entry.item));
                }
            }
        });
        if enabled && strip.vertical && action.is_none() {
            let mut gap = rect;
            gap.min.y += strip.total - self.tab_ui.scroll;
            if gap.is_positive()
                && ui.rect_contains_pointer(gap)
                && ui.input(|i| i.pointer.secondary_clicked())
            {
                if let Some(pos) = ui.ctx().pointer_interact_pos() {
                    self.strip_menu(ui.ctx(), pos, false);
                }
            }
        }
        if self.tab_ui.drag.is_some() {
            action = self.update_tab_drag(ui, strip);
        }
        if let Some(command) = action {
            self.tab_action(ui.ctx(), command);
        }
        rect
    }
}

impl TabUi {
    // Preview a divider during the gesture. Resize the actual page once on drop.
    pub(super) fn resize_handle(
        &mut self,
        ui: &mut egui::Ui,
        right: bool,
        bounds: Rect,
        layout: &mut TabLayoutPreferences,
    ) {
        let start = if right {
            bounds.left()
        } else {
            bounds.right() - 6.
        };
        let grip = Rect::from_min_size(
            egui::pos2(start, bounds.top()),
            egui::vec2(6., bounds.height()),
        );
        let response = ui
            .interact(grip, Id::new("tab_sidebar_resize"), Sense::drag())
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        if response.drag_started_by(egui::PointerButton::Primary) {
            self.resizing = true;
        }
        if self.resizing {
            let Some(point) = ui.input(|i| i.pointer.interact_pos()) else {
                self.resizing = false;
                return;
            };
            let width = (if right {
                bounds.right() - point.x
            } else {
                point.x - bounds.left()
            })
            .round()
            .clamp(
                f32::from(TabLayoutPreferences::MIN_WIDTH),
                f32::from(TabLayoutPreferences::MAX_WIDTH),
            );
            let x = if right {
                bounds.right() - width
            } else {
                bounds.left() + width
            };
            ui.ctx()
                .layer_painter(egui::LayerId::new(
                    egui::Order::Tooltip,
                    Id::new("tabs_width"),
                ))
                .vline(
                    x,
                    bounds.y_range(),
                    Stroke::new(2.0_f32, theme::colors(ui.ctx()).accent),
                );
            if response.drag_stopped() {
                layout.width = width as u16;
                self.resizing = false;
            }
        }
    }
}
