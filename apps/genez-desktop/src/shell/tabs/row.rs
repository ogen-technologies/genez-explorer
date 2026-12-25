//! Presentation of a visible tab or group. A header is a single keyboard
//! target, while a tab and its close button have disjoint hit regions.
use super::*;
use crate::i18n::tr;
use genez_application::{Tab, TabGroup};

fn tab_label(tab: &Tab) -> &str {
    // The title of an actual site is never a translation key.
    if tab.title.is_empty() || (tab.address.is_empty() && tab.title == "Nouvel onglet") {
        tr("Nouvel onglet")
    } else if tab.lifecycle(false) == genez_application::TabLifecycle::Waiting
        && tab.title == "En attente"
    {
        tr("En attente")
    } else {
        &tab.title
    }
}

impl Entry {
    pub(super) fn target(self, mut rect: Rect, compact: bool) -> Rect {
        if !compact && matches!(self.item, TabItem::Tab(_)) {
            rect.max.x -= rect.height();
        }
        rect
    }

    // Titles can change without a structural tab revision. Only shape the
    // updated label, using the same single-line font and insets as the row.
    pub(super) fn measure_top(&mut self, ui: &egui::Ui, browser: &Browser, scale: u32) {
        let group = self
            .group_index
            .filter(|_| matches!(self.item, TabItem::Group(_)));
        let label = match group {
            Some(index) => browser.tab_groups()[index].name.as_str(),
            None => tab_label(&browser.tabs[self.index]),
        };
        let key = Id::new((label, self.members, scale));
        if self.measurement.key == Some(key) {
            return;
        }
        let font = if group.is_some() {
            theme::strong(TOP_TEXT_SIZE)
        } else {
            theme::body(TOP_TEXT_SIZE)
        };
        let measure = |text: String, font| {
            let job = egui::text::LayoutJob::simple_singleline(text, font, Color32::WHITE);
            ui.fonts(|fonts| fonts.layout_job(job).size().x.ceil())
        };
        let counter = if group.is_some() {
            measure(self.members.to_string(), theme::body(12.0)) + 8.0
        } else {
            0.0
        };
        let content = measure(label.to_owned(), font) + counter;
        let controls = TOP_LEADING * 2.0 + LABEL_END_GAP + TITLE_CONTROL_SIZE + TOP_GAP;
        self.measurement = Measurement {
            key: Some(key),
            preferred: (content + controls).min(232.0),
            counter,
        };
    }
}

impl GenezApp {
    pub(super) fn tab_row(
        &self,
        ui: &mut egui::Ui,
        entry: Entry,
        rect: Rect,
        strip: Strip,
    ) -> (egui::Response, Option<Action>) {
        let colors = theme::colors(ui.ctx());
        let tab = &self.browser.tabs[entry.index];
        let group = entry
            .group_index
            .map(|index| &self.browser.tab_groups()[index]);
        let header = matches!(entry.item, TabItem::Group(_));
        let active = !header && tab.id == self.browser.active_tab;
        let id = widget_id(entry.item);
        let target = entry.target(rect, strip.compact);
        let response = ui.interact(target, id, Sense::click_and_drag());
        let targeted = self
            .tab_ui
            .menu
            .as_ref()
            .is_some_and(|m| m.item == Some(entry.item));
        let hovered = response.hovered() || response.has_focus() || targeted;
        let background = if active {
            colors.hover
        } else if hovered {
            colors.card
        } else {
            colors.background
        };
        let radius = if strip.vertical {
            theme::RADIUS_CONTROL
        } else {
            9
        };
        if active || hovered {
            ui.painter().rect_filled(rect, radius, background);
        }
        if targeted {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0_f32, colors.accent),
                egui::StrokeKind::Inside,
            );
        } else if response.has_focus() {
            widgets::focus_ring(ui, target.shrink(1.0), radius.into(), colors.accent);
        }
        let leading = if strip.vertical { 20.0 } else { TOP_LEADING };
        let center = if strip.compact {
            rect.center()
        } else {
            egui::pos2(rect.left() + leading, rect.center().y)
        };
        let title_rect = Rect::from_min_max(
            rect.min + egui::vec2(2.0 * leading, 0.0),
            egui::pos2(rect.right() - rect.height() - LABEL_END_GAP, rect.bottom()),
        );

        let geometry = Row {
            rect,
            title_rect,
            center,
            compact: strip.compact,
            vertical: strip.vertical,
        };
        let label;
        let menu_request = |button: &egui::Response| {
            let keyboard = button.has_focus()
                && button
                    .ctx
                    .input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::F10));
            if !keyboard && !button.secondary_clicked() {
                return None;
            }
            let mut position = if keyboard {
                rect.intersect(strip.rect).left_bottom()
            } else {
                button.interact_pointer_pos().unwrap_or(rect.left_bottom())
            };
            if !strip.vertical {
                // Keep the title of the targeted tab visible above the menu.
                position.y = rect.bottom() + 4.;
            }
            Some(Action::Menu(Some(entry.item), position, keyboard))
        };
        let command;
        if let (TabItem::Group(gid), Some(group)) = (entry.item, group) {
            geometry.paint_group(ui, group, entry.members, entry.measurement.counter);
            label = group.name.as_str();
            response.widget_info(|| {
                let action = if group.collapsed {
                    tr("Déplier")
                } else {
                    tr("Replier")
                };
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    ui.is_enabled(),
                    tr_format!(
                        "{action} {label} · {} onglet{}",
                        "{action} {label} · {} tab{}",
                        entry.members,
                        if entry.members == 1 { "" } else { "s" }
                    ),
                )
            });
            command = menu_request(&response)
                .or_else(|| response.clicked().then_some(Action::Toggle(gid)));
        } else {
            geometry.paint_indicators(ui, group, strip.vertical, active && tab.loading);
            self.paint_tab_icon(ui, tab, &geometry, active, background);
            label = tab_label(tab);
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::SelectableLabel,
                    ui.is_enabled(),
                    active,
                    label,
                )
            });
            if !strip.compact {
                paint_elided_text(
                    ui,
                    title_rect,
                    label,
                    theme::body(geometry.label_size()),
                    if active { colors.text } else { colors.muted },
                );
            }
            let close = (!strip.compact).then(|| geometry.close_button(ui, tab.id, active));
            command = if response.middle_clicked()
                || close
                    .as_ref()
                    .is_some_and(|b| b.clicked() || b.middle_clicked())
            {
                Some(Action::Close(tab.id))
            } else if response.clicked() {
                Some(Action::Select(tab.id))
            } else {
                menu_request(&response).or_else(|| close.as_ref().and_then(menu_request))
            };
        }
        if self.tab_ui.drag.is_none() {
            let hint = |ui: &mut egui::Ui| {
                ui.label(label);
                if header {
                    ui.weak(if group.is_some_and(|g| g.collapsed) {
                        tr("Déplier le groupe")
                    } else {
                        tr("Replier le groupe")
                    });
                } else {
                    if let Some(group) = group {
                        ui.label(&group.name);
                    }
                    match self.browser.network.resolve(tab.route.as_deref()) {
                        Ok(Some(r)) => {
                            ui.label(&r.name);
                        }
                        Err(_) => {
                            ui.label(tr("Route indisponible"));
                        }
                        Ok(None)
                            if !self.browser.network.routes.is_empty() || tab.route.is_some() =>
                        {
                            ui.label(tr("Connexion directe"));
                        }
                        _ => {}
                    }
                }
                ui.weak(tr("Options · Clic droit ou Maj+F10"));
            };
            if strip.compact && response.has_focus() && ui.is_enabled() {
                response.show_tooltip_ui(hint);
            } else {
                response.clone().on_hover_ui(hint);
            }
        }
        (response, command)
    }
    fn paint_tab_icon(
        &self,
        ui: &egui::Ui,
        tab: &Tab,
        row: &Row,
        active: bool,
        background: Color32,
    ) {
        let colors = theme::colors(ui.ctx());
        let center = row.center;
        let radius = row.icon_radius();
        let route = self.browser.network.resolve(tab.route.as_deref());
        let icon = match &route {
            Err(_) => Some((Icon::Shield, colors.error)),
            Ok(Some(_)) => Some((Icon::Shield, colors.accent)),
            _ if tab.loading => Some((Icon::Refresh, colors.muted)),
            _ => None,
        };
        if self.site_icons.paint(
            ui,
            Rect::from_center_size(center, Vec2::splat(2.0 * radius)),
            tab.favicon.as_ref(),
        ) {
            if let Some((Icon::Shield, tint)) = icon {
                let badge = center + Vec2::splat(radius * 0.65);
                ui.painter().circle_filled(badge, 5.5, background);
                widgets::paint_icon(ui, badge, Icon::Shield, tint, 4.5);
            }
        } else if let Some((icon, tint)) = icon {
            widgets::paint_icon(ui, center, icon, tint, radius);
        } else if tab.lifecycle(active) == genez_application::TabLifecycle::Home {
            self.branding.paint_symbol(
                ui,
                Rect::from_center_size(center, Vec2::splat(radius * 2.0)),
                background,
            );
        } else if let Some(letter) = row.compact.then(|| tab.domain_initial()).flatten() {
            ui.painter().text(
                center,
                Align2::CENTER_CENTER,
                letter,
                theme::strong(16.0),
                colors.text,
            );
        } else {
            widgets::paint_icon(
                ui,
                center,
                Icon::Globe,
                if active { colors.text } else { colors.muted },
                radius,
            );
        }
    }
}

struct Row {
    rect: Rect,
    title_rect: Rect,
    center: Pos2,
    compact: bool,
    vertical: bool,
}

fn accent(group: &TabGroup) -> Color32 {
    let [r, g, b] = group.color;
    Color32::from_rgb(r, g, b)
}

impl Row {
    fn icon_radius(&self) -> f32 {
        if !self.vertical {
            TITLE_GLYPH * 0.5
        } else {
            9.0
        }
    }

    fn label_size(&self) -> f32 {
        if !self.vertical {
            TOP_TEXT_SIZE
        } else {
            13.0
        }
    }

    fn trailing_center(&self) -> Pos2 {
        self.rect.right_center() - egui::vec2(self.rect.height() * 0.5, 0.0)
    }

    fn paint_group(&self, ui: &egui::Ui, group: &TabGroup, members: usize, counter: f32) {
        let Self {
            rect: _,
            title_rect,
            center,
            compact,
            vertical,
        } = *self;
        let colors = theme::colors(ui.ctx());
        let tint = accent(group);
        let dot = if compact {
            center - egui::vec2(0.0, 6.0)
        } else {
            center
        };
        let radius = self.icon_radius() - 2.;
        ui.painter().circle_filled(dot, radius, tint);
        ui.painter()
            .circle_stroke(dot, radius, Stroke::new(1.0_f32, colors.muted));
        let count = members.to_string();
        if compact {
            ui.painter().text(
                center + egui::vec2(0.0, 8.0),
                Align2::CENTER_CENTER,
                count,
                theme::strong(11.0),
                colors.text,
            );
        } else {
            let end = title_rect.right();
            ui.painter().text(
                egui::pos2(end, center.y),
                Align2::RIGHT_CENTER,
                count,
                theme::body(12.0),
                colors.muted,
            );
            let mut title = title_rect;
            title.max.x -= if vertical { 22.0 } else { counter };
            paint_elided_text(
                ui,
                title,
                &group.name,
                theme::strong(self.label_size()),
                colors.text,
            );
            let arrow = self.trailing_center();
            let direction = if group.collapsed { Vec2::X } else { Vec2::Y };
            let normal = direction.rot90();
            ui.painter().add(egui::Shape::line(
                vec![
                    arrow - direction * 2.0 - normal * 4.0,
                    arrow + direction * 2.0,
                    arrow - direction * 2.0 + normal * 4.0,
                ],
                Stroke::new(1.5_f32, colors.muted),
            ));
        }
    }
    fn paint_indicators(
        &self,
        ui: &egui::Ui,
        group: Option<&TabGroup>,
        vertical: bool,
        loading: bool,
    ) {
        let rect = self.rect;
        if let Some(tint) = group.map(accent) {
            if vertical {
                ui.painter().vline(
                    rect.left() + 2.0,
                    rect.top() + 6.0..=rect.bottom() - 6.0,
                    Stroke::new(3.0_f32, tint),
                );
            } else {
                ui.painter().hline(
                    rect.left() + 9.0..=rect.right() - 9.0,
                    rect.top() + 1.5,
                    Stroke::new(3.0_f32, tint),
                );
            }
        }
        if loading {
            ui.painter().hline(
                rect.left() + 8.0..=rect.right() - 8.0,
                rect.bottom() - 1.0,
                Stroke::new(2.0_f32, theme::colors(ui.ctx()).activity),
            );
        }
    }
    fn close_button(&self, ui: &mut egui::Ui, id: u64, active: bool) -> egui::Response {
        let colors = theme::colors(ui.ctx());
        let close = Rect::from_center_size(self.trailing_center(), Vec2::splat(self.rect.height()));
        let (button, _) = chrome_action(
            ui,
            close,
            Id::new(("close_tab", id)),
            if active {
                tr("Fermer l’onglet · Ctrl+W")
            } else {
                tr("Fermer l’onglet")
            },
            true,
        );
        widgets::paint_icon(
            ui,
            close.center(),
            Icon::Close,
            if button.hovered() {
                theme::error_ink(colors.error, colors.hover)
            } else {
                colors.muted
            },
            self.icon_radius(),
        );

        button
    }
}
