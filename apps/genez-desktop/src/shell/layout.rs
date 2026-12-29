//! Layout reservations. A tool floats above the existing page in every mode.
use super::*;
use crate::i18n::tr;
use genez_application::{TabLayoutPreferences, TabPlacement};

impl tabs::TabUi {
    pub(crate) fn settings(&mut self, ui: &mut egui::Ui) {
        let c = theme::colors(ui.ctx());
        ui.label(RichText::new("Navigation").font(theme::heading(16.0)));
        theme::description(ui, tr("Position des onglets pour ce profil"));
        let mut layout = self.layout;
        let width = ((ui.available_width() - 2. * ui.spacing().item_spacing.x) / 3.).max(60.);
        ui.horizontal(|ui| {
            for (position, name) in [
                (TabPlacement::Top, tr("Haut")),
                (TabPlacement::Left, tr("Gauche")),
                (TabPlacement::Right, tr("Droite")),
            ] {
                let active = layout.placement == position;
                let (bounds, _) = ui.allocate_exact_size(egui::vec2(width, 68.), Sense::hover());
                let item = ui.interact(
                    bounds,
                    egui::Id::new(("tab_placement", position as u8)),
                    Sense::click_and_drag(),
                );
                item.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::SelectableLabel,
                        ui.is_enabled(),
                        active,
                        name,
                    )
                });
                if item.gained_focus() {
                    item.scroll_to_me(None);
                }
                let ink = if active { c.accent } else { c.muted };
                ui.painter().rect_filled(
                    bounds,
                    12.,
                    if item.hovered() || active {
                        c.hover
                    } else {
                        c.card
                    },
                );
                if active || item.has_focus() {
                    ui.painter().rect_stroke(
                        bounds,
                        12.,
                        Stroke::new(1.5_f32, c.accent),
                        egui::StrokeKind::Inside,
                    );
                }
                let window = egui::Rect::from_center_size(
                    bounds.center() - egui::vec2(0., 10.),
                    egui::vec2(34., 24.),
                );
                ui.painter().rect_stroke(
                    window,
                    4.,
                    Stroke::new(1.0_f32, ink),
                    egui::StrokeKind::Inside,
                );
                let mut strip = window.shrink(3.);
                match position {
                    TabPlacement::Top => strip.max.y = strip.min.y + 4.,
                    TabPlacement::Left => strip.max.x = strip.min.x + 6.,
                    TabPlacement::Right => strip.min.x = strip.max.x - 6.,
                }
                ui.painter().rect_filled(strip, 2., ink);
                ui.painter().text(
                    bounds.center() + egui::vec2(0., 17.),
                    Align2::CENTER_CENTER,
                    name,
                    theme::strong(13.),
                    c.text,
                );
                if item
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    layout.placement = position;
                }
            }
        });
        if layout.placement != TabPlacement::Top {
            widgets::settings_switch(
                ui,
                &mut layout.collapsed,
                tr("Réduire la colonne aux icônes"),
            );
            ui.horizontal(|ui| {
                ui.label(tr("Largeur"));
                // Match the divider: only commit a continuous resize once.
                let mut width = self.slider_width.take().unwrap_or(layout.width);
                let slider = ui.add(
                    egui::Slider::new(
                        &mut width,
                        TabLayoutPreferences::MIN_WIDTH..=TabLayoutPreferences::MAX_WIDTH,
                    )
                    .suffix(" pt"),
                );
                if slider.dragged() || slider.is_pointer_button_down_on() {
                    self.slider_width = Some(width);
                } else if slider.changed() || slider.drag_stopped() {
                    layout.width = width;
                }
            });
        }
        if layout != self.layout {
            self.set_layout(layout);
            ui.ctx().request_repaint();
        }
        ui.add_space(12.);
    }
}

impl GenezApp {
    pub(super) fn horizontal_tabs(&mut self, ui: &mut egui::Ui, bar: egui::Rect) -> f32 {
        let available = (bar.width()
            - RAIL_WIDTH
            - WINDOW_CONTROLS
            - TITLE_STEP
            - 18.0
            - crate::resources::Resources::reserved(bar.width()))
        .max(1.0);
        let space = egui::Rect::from_min_size(
            egui::pos2(bar.left() + RAIL_WIDTH, bar.top() + 2.0),
            egui::vec2(available, TITLE_CONTROL_SIZE),
        );
        let rect = self.draw_tabs(ui, space);
        let plus = title_control_rect(egui::pos2(
            rect.right() + 4. + TITLE_CONTROL_SIZE * 0.5,
            bar.center().y,
        ));
        let add = chrome_icon_button_sized(
            ui,
            plus,
            "genez_new_tab",
            Icon::Plus,
            tr("Nouvel onglet · Ctrl+T"),
            !self.confirm_clear,
            TITLE_GLYPH,
        );
        let keyboard =
            add.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::F10));
        if add.clicked() {
            self.new_tab();
        } else if add.secondary_clicked() || keyboard {
            self.strip_menu(ui.ctx(), plus.left_bottom(), keyboard);
        }
        plus.right()
    }

    pub(super) fn top_tools(&self, ui: &mut egui::Ui, bar: egui::Rect) -> f32 {
        let c = theme::colors(ui.ctx());
        let mut left = bar.left() + RAIL_WIDTH + 4.;
        let open = self.panel.is_some_and(Panel::is_module);
        let mut button = |icon, id: &'static str, name: &str, selected, separated| {
            if separated {
                ui.painter().vline(
                    left + 4.,
                    bar.top() + 10.0..=bar.bottom() - 10.,
                    Stroke::new(1.0_f32, c.border),
                );
                left += 12.;
            }
            let rect =
                title_control_rect(egui::pos2(left + TITLE_CONTROL_SIZE * 0.5, bar.center().y));
            if selected {
                ui.painter()
                    .rect_filled(rect, TITLE_CONTROL_SIZE * 0.5, c.rail_selected);
            }
            let (response, _) =
                chrome_action(ui, rect, egui::Id::new(id), name, !self.confirm_clear);
            widgets::paint_icon(
                ui,
                rect.center(),
                icon,
                if selected {
                    c.rail_selected_text
                } else if response.hovered() {
                    c.text
                } else {
                    c.muted
                },
                TITLE_GLYPH * 0.5,
            );
            left += TITLE_STEP;
        };
        button(
            Icon::Menu,
            "rail_toggle",
            if open {
                tr("Fermer le module · Ctrl+Maj+B")
            } else {
                tr("Dernier module · Ctrl+Maj+B")
            },
            open,
            false,
        );
        for item in &NAVIGATION {
            let separated = matches!(
                item.destination,
                Destination::Panel(Panel::Favorites | Panel::Protection | Panel::Profiles)
            );
            button(
                item.icon,
                item.id,
                &item.tooltip(),
                self.destination_selected(item.destination),
                separated,
            );
        }
        left
    }

    pub(crate) fn sidebar(&mut self, ctx: &egui::Context) {
        let layout = self.tab_ui.layout;
        let vertical = self.tab_ui.side();
        let right = layout.placement == TabPlacement::Right;
        let width = if !vertical || layout.collapsed {
            RAIL_WIDTH
        } else {
            f32::from(layout.width)
        };
        let side = if right {
            egui::SidePanel::right("tabs_right")
        } else {
            egui::SidePanel::left("navigation")
        };
        let panel = side
            .exact_width(width)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::colors(ctx).background)
                    .inner_margin(0),
            )
            .show(ctx, |ui| {
                if vertical {
                    self.vertical_tabs(ui, right);
                }
            });
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("minimal_rail_bounds"), panel.response.rect)
        });
    }

    fn vertical_tabs(&mut self, ui: &mut egui::Ui, right: bool) {
        let colors = theme::colors(ui.ctx());
        let bounds = ui.max_rect();
        let mut layout = self.tab_ui.layout;
        let collapsed = layout.collapsed;
        let inner = bounds.shrink(6.);
        let enabled =
            !self.confirm_clear && !self.window_chrome.blocks_input() && !self.tab_ui.popup_open();
        if !enabled {
            ui.disable();
        }
        let toggle = control_rect(egui::pos2(inner.right() - 22., inner.top() + 22.));
        let icon = if collapsed != right {
            Icon::ChevronRight
        } else {
            Icon::ChevronLeft
        };
        if chrome_icon_button_sized(
            ui,
            toggle,
            "tab_sidebar_toggle",
            icon,
            if collapsed {
                tr("Développer les onglets")
            } else {
                tr("Réduire les onglets")
            },
            enabled,
            18.,
        )
        .clicked()
        {
            layout.collapsed = !collapsed;
        }
        if !collapsed {
            ui.painter().text(
                egui::pos2(inner.left() + 12., toggle.center().y),
                Align2::LEFT_CENTER,
                tr("Onglets"),
                theme::strong(13.),
                colors.muted,
            );
        }
        let mut tabs = inner;
        tabs.min.y = toggle.bottom() + 4.;
        self.draw_tabs(ui, tabs);
        let edge = if right { bounds.left() } else { bounds.right() };
        ui.painter().vline(
            edge,
            bounds.y_range(),
            Stroke::new(1.0_f32, colors.border_subtle),
        );
        if !collapsed && enabled {
            self.tab_ui.resize_handle(ui, right, bounds, &mut layout);
        }
        if layout != self.tab_ui.layout {
            self.tab_ui.set_layout(layout);
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn floating_module(
        &mut self,
        ctx: &egui::Context,
        panel: Panel,
        body: egui::Rect,
        opacity: f32,
    ) -> (egui::Rect, egui::Rect) {
        let anchor = ctx
            .read_response(egui::Id::new(panel.trigger()))
            .map_or(body.center().x, |r| r.rect.center().x);
        let room = body.shrink(8.);
        let width = MODULE_WIDTH.min(room.width()).max(1.);
        let x = (anchor - width * 0.5).clamp(room.left(), (room.right() - width).max(room.left()));
        let full =
            egui::Rect::from_min_size(egui::pos2(x, room.top()), egui::vec2(width, room.height()));
        let layer = navigation_layer();
        egui::Area::new(layer.id)
            .order(layer.order)
            .interactable(false)
            .fade_in(false)
            .fixed_pos(full.min)
            .constrain(false)
            .show(ctx, |ui| {
                ui.set_min_size(full.size());
                ui.set_opacity(opacity);
                ui.set_clip_rect(body);
                if !theme::performance_mode(ctx) {
                    ui.painter().add(
                        egui::epaint::Shadow {
                            offset: [0, 4],
                            blur: 16,
                            spread: 0,
                            color: Color32::from_black_alpha(52),
                        }
                        .as_shape(full, FLOATING_CORNERS),
                    );
                }
                self.paint_module_glass(ui, full, FLOATING_CORNERS);
                ui.painter().rect_stroke(
                    full,
                    FLOATING_CORNERS,
                    Stroke::new(1.0_f32, theme::colors(ctx).border),
                    egui::StrokeKind::Inside,
                );
            });
        ctx.move_to_top(layer);
        (full, painted_layer_bounds(ctx, layer))
    }
}
