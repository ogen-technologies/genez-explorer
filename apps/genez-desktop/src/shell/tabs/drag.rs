use super::*;
use crate::i18n::tr;
use std::time::Duration;

const GROUP_DWELL: f64 = 0.35;

pub(super) struct TabDragState {
    source: TabItem,
    hovering: Option<(u64, f64)>,
}

impl TabDragState {
    pub(super) fn new(source: TabItem) -> Self {
        Self {
            source,
            hovering: None,
        }
    }

    fn destination(
        &mut self,
        ctx: &egui::Context,
        browser: &Browser,
        entry: Entry,
        fraction: f32,
    ) -> Option<Action> {
        if entry.item == self.source {
            self.hovering = None;
            return None;
        }
        let target = &browser.tabs[entry.index];
        let mut item = entry.item;
        match self.source {
            TabItem::Group(group) => {
                if target.group() == Some(group) {
                    return None;
                }
                if let Some(other) = target.group() {
                    item = TabItem::Group(other);
                }
            }
            TabItem::Tab(source) => {
                if (0.28..=0.72).contains(&fraction) {
                    if let Some(group) = target.group() {
                        self.hovering = None;
                        return Some(Action::Move(TabMove {
                            source: self.source,
                            destination: TabDrop::Into(group),
                        }));
                    }
                    // Crossing the middle during a normal reorder must not create groups.
                    let now = ctx.input(|i| i.time);
                    let since = match self.hovering {
                        Some((id, since)) if id == target.id => since,
                        _ => now,
                    };
                    self.hovering = Some((target.id, since));
                    let remaining = GROUP_DWELL - (now - since);
                    if remaining <= 0.0 {
                        return Some(Action::Create(target.id, Some(source)));
                    }
                    ctx.request_repaint_after(Duration::from_secs_f64(remaining));
                } else {
                    self.hovering = None;
                }
            }
        }
        let destination = if fraction < 0.5 {
            TabDrop::Before(item)
        } else {
            TabDrop::After(item)
        };
        Some(Action::Move(TabMove {
            source: self.source,
            destination,
        }))
    }
}

impl GenezApp {
    pub(super) fn update_tab_drag(&mut self, ui: &egui::Ui, strip: Strip) -> Option<Action> {
        let ctx = ui.ctx();
        let mut drag = self.tab_ui.drag.take()?;
        let (point, released, down) = ctx.input(|i| {
            (
                i.pointer.interact_pos(),
                i.pointer.primary_released(),
                i.pointer.primary_down(),
            )
        });
        let point = point?;
        if !down && !released {
            return None;
        }
        let position = strip.coordinate(point) + self.tab_ui.scroll;
        let index = self
            .tab_ui
            .rows
            .partition_point(|entry| entry.slot.end <= position);
        let mut rect = strip.rect;
        let action = if !strip.rect.contains(point) {
            drag.hovering = None;
            None
        } else if let Some(&entry) = self.tab_ui.rows.get(index) {
            rect = strip.row(entry.slot, self.tab_ui.scroll);
            // The close button is not part of the grouping target. In
            // particular the centre of a one-letter title must still work.
            let fraction = if strip.vertical {
                (point.y - rect.top()) / rect.height()
            } else {
                (point.x - rect.left()) / entry.target(rect, false).width()
            };
            drag.destination(ctx, &self.browser, entry, fraction)
        } else {
            if strip.vertical {
                rect.min.y += strip.total - self.tab_ui.scroll;
            } else {
                rect.min.x = rect.right();
            }
            Some(Action::Move(TabMove {
                source: drag.source,
                destination: TabDrop::End,
            }))
        };
        if released {
            return action;
        }
        let colors = theme::colors(ctx);
        let painter = ui.painter().with_clip_rect(strip.rect);
        let outline = Stroke::new(2.0_f32, colors.accent);
        let mut grouping = false;
        match &action {
            Some(
                Action::Create(..)
                | Action::Move(TabMove {
                    destination: TabDrop::Into(_),
                    ..
                }),
            ) => {
                grouping = true;
                painter.rect_stroke(
                    rect.shrink(1.0),
                    theme::RADIUS_CONTROL,
                    outline,
                    egui::StrokeKind::Inside,
                );
            }
            Some(Action::Move(change)) => {
                let after = matches!(change.destination, TabDrop::After(_));
                // A dragged group is inserted at an outer boundary, never inside another group.
                if let TabDrop::Before(TabItem::Group(group))
                | TabDrop::After(TabItem::Group(group)) = change.destination
                {
                    let mut matches = self
                        .tab_ui
                        .rows
                        .iter()
                        .filter(|r| self.browser.tabs[r.index].group() == Some(group));
                    if let Some(target) = if after {
                        matches.next_back()
                    } else {
                        matches.next()
                    } {
                        rect = strip.row(target.slot, self.tab_ui.scroll);
                    }
                }
                if strip.vertical {
                    painter.hline(
                        rect.x_range(),
                        if after {
                            rect.bottom()
                        } else {
                            rect.top() + 1.0
                        },
                        outline,
                    );
                } else {
                    painter.vline(
                        if after {
                            rect.right()
                        } else {
                            rect.left() + 1.0
                        },
                        rect.y_range(),
                        outline,
                    );
                }
            }
            _ => {}
        }
        let title = match drag.source {
            TabItem::Tab(id) => self
                .browser
                .tabs
                .iter()
                .find(|t| t.id == id)?
                .title
                .as_str(),
            TabItem::Group(id) => self.browser.tab_group(id)?.name.as_str(),
        };
        let text = if grouping {
            tr("Regrouper les onglets")
        } else {
            title
        };
        let screen = ctx.screen_rect();
        let origin = (point + egui::vec2(12., 14.))
            .min(screen.max - egui::vec2(192., 40.))
            .max(screen.min);
        let card = Rect::from_min_size(origin, egui::vec2(188., 36.));
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            Id::new("tab_drag"),
        ));
        painter.rect_filled(card, 12., colors.card);
        painter.rect_stroke(card, 12., outline, egui::StrokeKind::Inside);
        let mut job = egui::text::LayoutJob::simple_singleline(
            text.to_owned(),
            theme::strong(13.0),
            colors.text,
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(164.0);
        let title = ctx.fonts(|f| f.layout_job(job));
        painter.galley(
            egui::pos2(card.left() + 12.0, card.center().y - title.size().y * 0.5),
            title,
            colors.text,
        );
        ctx.set_cursor_icon(if action.is_some() {
            egui::CursorIcon::Grabbing
        } else {
            egui::CursorIcon::NotAllowed
        });
        self.tab_ui.drag = Some(drag);
        None
    }
}
