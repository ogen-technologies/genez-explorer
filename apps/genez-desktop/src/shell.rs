//! Native browser chrome. User intents are passed to the application controller;
//! these panels never perform network requests or access web document contents.
use crate::i18n::tr;
use eframe::egui::{self, Align, Align2, Color32, Key, Layout, RichText, Sense, Stroke};

mod layout;
mod library;
pub(crate) use library::Library;
mod tabs;
pub(crate) use tabs::TabUi;

use crate::{
    app::{GenezApp, HistoryDirection, Panel, View},
    home_view::HomeFavorite,
    theme,
    widgets::{self, paint_elided_text, Icon},
};

pub(super) const TABS_HEIGHT: f32 = 34.0;
// Keep the address row independent of the title strip and the side rail.
const TOOLBAR_SCALE: f32 = 1.15;
// Reserve whole points so the native page viewport and its input map
// always agree on its integer height. Scale controls at full precision.
pub(super) const TOOLBAR_HEIGHT: f32 = 32.0;
pub(super) const RAIL_WIDTH: f32 = 56.0;
const CONTROL_SIZE: f32 = theme::ICON_TARGET;
// Leave two points above and below each title bar target.
const TITLE_CONTROL_SIZE: f32 = TABS_HEIGHT - 4.0;
const TITLE_STEP: f32 = TITLE_CONTROL_SIZE + 4.0;
const WINDOW_INSET: f32 = TITLE_CONTROL_SIZE * 0.5 + 7.0;
const WINDOW_CONTROLS: f32 = WINDOW_INSET + 2.0 * TITLE_STEP + TITLE_CONTROL_SIZE * 0.5;
const TITLE_GLYPH: f32 = 14.0;
const TOOLBAR_CONTROL_SIZE: f32 = 24.0 * TOOLBAR_SCALE;
const TOOLBAR_PAD: f32 = 2.0 * TOOLBAR_SCALE;
const TOOLBAR_STEP: f32 = TOOLBAR_CONTROL_SIZE + 2.0 * TOOLBAR_PAD;
const TOOLBAR_INSET: f32 = TOOLBAR_CONTROL_SIZE * 0.5 + 2.0 * TOOLBAR_PAD;
const TOOLBAR_GLYPH: f32 = 14.0 * TOOLBAR_SCALE;
const ADDRESS_FONT: f32 = 13.0 * TOOLBAR_SCALE;
pub(super) const POPOVER_WIDTH: f32 = 352.0;
pub(super) const MODULE_WIDTH: f32 = 384.0;
const FLOATING_CORNERS: egui::CornerRadius = egui::CornerRadius::same(12);
const DOCKED_CORNERS: egui::CornerRadius = egui::CornerRadius {
    nw: 0,
    sw: 0,
    ..FLOATING_CORNERS
};

fn new_tab_item(browser: &genez_application::Browser) -> widgets::menu::Item<'static> {
    widgets::menu::Item::new(Icon::Plus, tr("Nouvel onglet"))
        .hint("Ctrl+T")
        .enabled(browser.tabs.len() < genez_application::MAX_TABS)
}

fn reopen_item(browser: &genez_application::Browser) -> widgets::menu::Item<'static> {
    widgets::menu::Item::new(Icon::History, tr("Rouvrir l’onglet fermé"))
        .hint(tr("Ctrl+Maj+T"))
        .enabled(browser.has_closed_tab() && browser.tabs.len() < genez_application::MAX_TABS)
}

fn panel_frame(ctx: &egui::Context) -> egui::Frame {
    theme::card_for(ctx)
        .corner_radius(theme::RADIUS_PANEL)
        .shadow(if theme::performance_mode(ctx) {
            egui::epaint::Shadow::NONE
        } else {
            egui::epaint::Shadow {
                offset: [0, 6],
                blur: 16,
                spread: 0,
                color: Color32::from_black_alpha(48),
            }
        })
}

fn control_rect(center: egui::Pos2) -> egui::Rect {
    egui::Rect::from_center_size(center, egui::Vec2::splat(CONTROL_SIZE))
}

fn title_control_rect(center: egui::Pos2) -> egui::Rect {
    egui::Rect::from_center_size(center, egui::Vec2::splat(TITLE_CONTROL_SIZE))
}

fn toolbar_control_rect(center: egui::Pos2) -> egui::Rect {
    egui::Rect::from_center_size(center, egui::Vec2::splat(TOOLBAR_CONTROL_SIZE))
}

/// The chrome uses fixed hit rectangles: a widget's intrinsic height must never
/// change the common centre line of the toolbar or the title bar.
/// Return the painted overlay so a monochrome mark follows the animated fill.
fn chrome_action(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id: egui::Id,
    label: &str,
    enabled: bool,
) -> (egui::Response, Color32) {
    let colors = theme::colors(ui.ctx());
    let enabled = enabled && ui.is_enabled();
    let response = ui.interact(
        rect,
        id,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    let hover = ui.ctx().animate_bool_with_time(
        id.with("hover"),
        enabled && (response.hovered() || response.has_focus()),
        theme::motion_time(ui.ctx()),
    );
    // Inset the painted surface so URL actions never cover the field outline.
    let paint_rect = if rect.height() < TITLE_CONTROL_SIZE {
        rect.shrink(TOOLBAR_PAD)
    } else {
        rect
    };
    let radius = paint_rect.height().min(paint_rect.width()) * 0.5;
    let overlay = if enabled && response.is_pointer_button_down_on() {
        colors.pressed
    } else if hover > 0.0 {
        colors.hover.gamma_multiply(hover)
    } else {
        Color32::TRANSPARENT
    };
    if overlay != Color32::TRANSPARENT {
        ui.painter().rect_filled(paint_rect, radius, overlay);
    }
    if response.has_focus() {
        widgets::focus_ring(ui, paint_rect.shrink(1.0), radius, colors.accent);
    }
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label);
    (response, overlay)
}

fn toolbar_button(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id: &str,
    icon: Icon,
    label: &str,
    enabled: bool,
) -> egui::Response {
    chrome_icon_button_sized(ui, rect, id, icon, label, enabled, TOOLBAR_GLYPH)
}

fn chrome_icon_button_sized(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    id: &str,
    icon: Icon,
    label: &str,
    enabled: bool,
    glyph_size: f32,
) -> egui::Response {
    let colors = theme::colors(ui.ctx());
    let (response, _) = chrome_action(ui, rect, egui::Id::new(id), label, enabled);
    widgets::paint_icon(
        ui,
        rect.center(),
        icon,
        if enabled && (response.hovered() || response.has_focus()) {
            colors.text
        } else if enabled {
            colors.muted
        } else {
            colors.disabled
        },
        glyph_size * 0.5,
    );
    response
}

/// Query and fragment values stay in the real address and are only elided in
/// its resting presentation. Clicking the field always edits the complete URL.
fn display_address(address: &str) -> String {
    match address.find(['?', '#']) {
        Some(index) => format!("{}{}…", &address[..index], &address[index..index + 1]),
        None => address.to_owned(),
    }
}

fn rail_button(
    ui: &mut egui::Ui,
    icon: Icon,
    id: &str,
    label: &str,
    selected: bool,
) -> egui::Response {
    let colors = theme::colors(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), CONTROL_SIZE),
        Sense::hover(),
    );
    if selected {
        ui.painter()
            .rect_filled(rect, CONTROL_SIZE * 0.5, colors.rail_selected);
    }
    let (response, _) = chrome_action(ui, rect, egui::Id::new(id), label, true);
    if response.gained_focus() {
        response.scroll_to_me(Some(Align::Center));
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            label,
        )
    });
    widgets::paint_icon(
        ui,
        egui::pos2(rect.left() + CONTROL_SIZE * 0.5, rect.center().y),
        icon,
        if selected {
            colors.rail_selected_text
        } else {
            colors.muted
        },
        theme::ICON_SIZE * 0.5,
    );
    response
}

fn panel_title(panel: Panel) -> &'static str {
    match panel {
        Panel::Menu => "Menu",
        Panel::Security => tr("Confidentialité du site"),
        Panel::Diagnostic => tr("Diagnostic"),
        Panel::Wallet => tr("Portefeuille"),
        Panel::Keyring => tr("Porte-clef"),
        Panel::Favorites => tr("Favoris"),
        Panel::History => tr("Historique"),
        Panel::Downloads => tr("Téléchargements"),
        Panel::Extensions => "Extensions",
        Panel::Session => tr("Session éphémère"),
        Panel::Protection => tr("Sécurité et confidentialité"),
        Panel::Analysis => tr("Analyse de navigation"),
        Panel::Cloud => "Cloud",
        Panel::Profiles => tr("Profils et paramètres"),
        Panel::Ai => tr("Outils IA"),
    }
}

fn navigation_expansion(ctx: &egui::Context, open: bool) -> f32 {
    widgets::animated_presence(
        ctx,
        egui::Id::new("navigation_expansion"),
        open,
        theme::MOTION_COMPOSITION,
        theme::MOTION_SHEET_EXIT,
    )
}

#[derive(Clone)]
struct PanelSnapshot {
    panel: Panel,
    bounds: egui::Rect,
    paint_bounds: egui::Rect,
    opacity: f32,
    shapes: std::sync::Arc<Vec<egui::epaint::ClippedShape>>,
}

fn navigation_layer() -> egui::LayerId {
    egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("genez_navigation_surface"),
    )
}

fn painted_layer_bounds(ctx: &egui::Context, layer: egui::LayerId) -> egui::Rect {
    ctx.graphics(|graphics| {
        graphics.get(layer).map_or(egui::Rect::NOTHING, |list| {
            list.all_entries()
                .fold(egui::Rect::NOTHING, |bounds, shape| {
                    bounds.union(
                        shape
                            .shape
                            .visual_bounding_rect()
                            .intersect(shape.clip_rect),
                    )
                })
        })
    })
}

fn tool_layer() -> egui::LayerId {
    egui::LayerId::new(egui::Order::Foreground, egui::Id::new("genez_tool_panel"))
}

fn dismiss_layer() -> egui::LayerId {
    // The page is a Background panel; native tools are Foreground areas.
    // Keeping dismissal between them makes input blocking independent of the
    // previous frame's area ordering, including after a close and reopen.
    egui::LayerId::new(egui::Order::Middle, egui::Id::new("tool_dismiss"))
}

/// egui hit-tests the previous pass's widgets. Removing an Area alone leaves
/// those rectangles alive for a pass, so move only this retired UI layer out
/// of its hit-test space. Its outgoing visual uses a separate painter layer.
fn retire_interactive_layer(ctx: &egui::Context, layer: egui::LayerId) {
    if egui::AreaState::load(ctx, layer.id).is_some() {
        ctx.set_transform_layer(
            layer,
            egui::emath::TSTransform::from_translation(egui::Vec2::splat(-1_000_000.0)),
        );
    }
}

fn remember_panel(
    ctx: &egui::Context,
    panel: Panel,
    bounds: egui::Rect,
    opacity: f32,
    sensitive_input: bool,
) -> egui::Rect {
    let keep_snapshot = !sensitive_input && opacity > 0.0 && theme::motion_time(ctx) > 0.0;
    let (shapes, paint_bounds) = ctx.graphics(|graphics| {
        graphics.get(tool_layer()).map_or((None, bounds), |list| {
            let paint_bounds = list
                .all_entries()
                .fold(egui::Rect::NOTHING, |bounds, shape| {
                    bounds.union(
                        shape
                            .shape
                            .visual_bounding_rect()
                            .intersect(shape.clip_rect),
                    )
                });
            // A single bounded decorative snapshot; no page texture or input
            // state is copied. Pathological content simply skips its fade.
            let shapes = (keep_snapshot && list.all_entries().len() <= 2048)
                .then(|| list.all_entries().cloned().collect::<Vec<_>>());
            (shapes, paint_bounds)
        })
    });
    if let Some(shapes) = shapes {
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("tool_panel_snapshot"),
                PanelSnapshot {
                    panel,
                    bounds,
                    paint_bounds,
                    opacity,
                    shapes: std::sync::Arc::new(shapes),
                },
            )
        });
    } else {
        ctx.data_mut(|data| {
            data.remove::<PanelSnapshot>(egui::Id::new("tool_panel_snapshot"));
        });
    }
    paint_bounds
}

#[cfg(test)]
pub(super) fn panel_snapshot_is_retained(ctx: &egui::Context) -> bool {
    ctx.data(|data| {
        data.get_temp::<PanelSnapshot>(egui::Id::new("tool_panel_snapshot"))
            .is_some()
    })
}

fn paint_panel_ghost(
    ctx: &egui::Context,
    panel: Panel,
    opacity: f32,
    body: egui::Rect,
) -> Option<(egui::Rect, egui::Rect)> {
    let snapshot =
        ctx.data(|data| data.get_temp::<PanelSnapshot>(egui::Id::new("tool_panel_snapshot")))?;
    if snapshot.panel != panel || snapshot.opacity <= 0.0 {
        return None;
    }
    let layer = egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("genez_tool_panel_ghost"),
    );
    let mut painter = ctx.layer_painter(layer);
    painter.set_opacity((opacity / snapshot.opacity).clamp(0.0, 1.0));
    for shape in snapshot.shapes.iter() {
        painter
            .with_clip_rect(shape.clip_rect.intersect(body))
            .add(shape.shape.clone());
    }
    ctx.move_to_top(layer);
    ctx.set_sublayer(navigation_layer(), layer);
    Some((
        snapshot.bounds.intersect(body),
        snapshot.paint_bounds.intersect(body),
    ))
}

#[derive(Clone, Copy)]
enum Destination {
    View(View),
    Panel(Panel),
}

#[derive(Clone, Copy)]
struct NavigationItem {
    destination: Destination,
    icon: Icon,
    label: &'static str,
    shortcut: &'static str,
    id: &'static str,
}

impl NavigationItem {
    fn tooltip(self) -> std::borrow::Cow<'static, str> {
        if self.shortcut.is_empty() {
            tr(self.label).into()
        } else {
            format!("{} · {}", tr(self.label), tr(self.shortcut)).into()
        }
    }
}

// The fixed icon rail and application menu share destinations and ordering.
const NAVIGATION: [NavigationItem; 11] = [
    NavigationItem {
        destination: Destination::View(View::Home),
        icon: Icon::Home,
        label: "Accueil",
        shortcut: "",
        id: "rail_home",
    },
    NavigationItem {
        destination: Destination::Panel(Panel::Wallet),
        icon: Icon::Wallet,
        label: "Portefeuille",
        shortcut: "",
        id: "rail_wallet",
    },
    NavigationItem {
        destination: Destination::Panel(Panel::Keyring),
        icon: Icon::Keyring,
        label: "Porte-clef",
        shortcut: "",
        id: "rail_keyring",
    },
    NavigationItem {
        destination: Destination::Panel(Panel::Cloud),
        icon: Icon::Cloud,
        label: "Cloud",
        shortcut: "",
        id: "rail_cloud",
    },
    NavigationItem {
        destination: Destination::Panel(Panel::Favorites),
        icon: Icon::Star,
        label: "Favoris",
        shortcut: "",
        id: "rail_favorites",
    },
    NavigationItem {
        destination: Destination::Panel(Panel::History),
        icon: Icon::History,
        label: "Historique",
        shortcut: "Ctrl+H",
        id: "rail_history",
    },
    NavigationItem {
        destination: Destination::Panel(Panel::Downloads),
        icon: Icon::Download,
        label: "Téléchargements",
        shortcut: "Ctrl+J",
        id: "rail_downloads",
    },
    NavigationItem {
        destination: Destination::Panel(Panel::Extensions),
        icon: Icon::Extensions,
        label: "Extensions",
        shortcut: "",
        id: "rail_extensions",
    },
    NavigationItem {
        destination: Destination::Panel(Panel::Protection),
        icon: Icon::Shield,
        label: "Sécurité",
        shortcut: "",
        id: "rail_security",
    },
    NavigationItem {
        destination: Destination::Panel(Panel::Analysis),
        icon: Icon::Analysis,
        label: "Analyse",
        shortcut: "",
        id: "rail_analysis",
    },
    NavigationItem {
        destination: Destination::Panel(Panel::Profiles),
        icon: Icon::User,
        label: "Profils et paramètres",
        shortcut: "",
        id: "rail_profiles",
    },
];

impl GenezApp {
    pub(super) fn tab_strip(&mut self, ctx: &egui::Context) {
        let colors = theme::colors(ctx);
        egui::TopBottomPanel::top("tabs")
            .exact_height(TABS_HEIGHT)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(colors.background).inner_margin(0))
            .show(ctx, |ui| {
                if self.window_chrome.blocks_input() {
                    ui.disable();
                }
                let bar = ui.max_rect();
                let center_y = bar.center().y;
                let home = title_control_rect(egui::pos2(bar.left() + RAIL_WIDTH * 0.5, center_y));
                let (home_button, overlay) = chrome_action(
                    ui,
                    home,
                    egui::Id::new("genez_home"),
                    tr("Accueil Genez"),
                    !self.confirm_clear,
                );
                self.branding.paint_symbol(
                    ui,
                    egui::Rect::from_center_size(home.center(), egui::Vec2::splat(22.0)),
                    colors.background.blend(overlay),
                );
                if home_button.clicked() {
                    self.open_home_tab();
                }
                let drag_start = if self.tab_ui.side() {
                    self.top_tools(ui, bar)
                } else {
                    self.horizontal_tabs(ui, bar)
                };
                let window_button = |index: f32| {
                    title_control_rect(egui::pos2(
                        bar.right() - WINDOW_INSET - index * TITLE_STEP,
                        center_y,
                    ))
                };
                let minimize = window_button(2.0);
                let maximize = window_button(1.0);
                let close = window_button(0.0);
                let title_area = egui::Rect::from_min_max(
                    egui::pos2(drag_start, bar.top()),
                    egui::pos2(minimize.left(), bar.bottom()),
                );
                if !self.confirm_clear && !self.tab_ui.popup_open() {
                    self.window_chrome
                        .title_bar(ui, title_area, ui.id().with("title_drag"));
                    // Leave native primary presses to the window manager.
                    if ui.is_enabled()
                        && ui.rect_contains_pointer(title_area)
                        && ui.input(|i| i.pointer.secondary_clicked())
                    {
                        if let Some(pos) = ui.ctx().pointer_interact_pos() {
                            self.strip_menu(ctx, pos, false);
                        }
                    }
                }
                self.resources.paint(ui, title_area);
                let (response, _) = chrome_action(
                    ui,
                    minimize,
                    egui::Id::new("genez_minimize"),
                    tr("Réduire"),
                    true,
                );
                ui.painter().line_segment(
                    [
                        minimize.center() - egui::vec2(4.0, 0.0),
                        minimize.center() + egui::vec2(4.0, 0.0),
                    ],
                    Stroke::new(1.2_f32, colors.muted),
                );
                if response.clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
                let (response, _) = chrome_action(
                    ui,
                    maximize,
                    egui::Id::new("genez_maximize"),
                    tr("Agrandir / restaurer"),
                    true,
                );
                ui.painter().rect_stroke(
                    egui::Rect::from_center_size(maximize.center(), egui::Vec2::splat(8.0)),
                    0.0,
                    Stroke::new(1.2_f32, colors.muted),
                    egui::StrokeKind::Inside,
                );
                if response.clicked() {
                    let maximized = ctx.input(|input| input.viewport().maximized.unwrap_or(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                }
                if chrome_icon_button_sized(
                    ui,
                    close,
                    "genez_close",
                    Icon::Close,
                    tr("Fermer Genez"),
                    true,
                    TITLE_GLYPH,
                )
                .clicked()
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                ui.painter().hline(
                    bar.x_range(),
                    bar.bottom() - 0.5,
                    Stroke::new(1.0_f32, colors.border),
                );
            });
    }

    /// The page zoom is local to this tab. Leave the address and all stable
    /// toolbar targets in place, reserving text space only for a non-default zoom.
    fn address_zoom(&self, ui: &mut egui::Ui, text: &mut egui::Rect) -> bool {
        let Some(tab) = self
            .browser
            .active()
            .filter(|tab| tab.live_page && tab.zoom != 100)
        else {
            return false;
        };
        if self.view != View::Browser
            || self.shows_genspeak()
            || text.width() < 260.0 * TOOLBAR_SCALE
        {
            return false;
        }
        Self::address_action(
            ui,
            text,
            "address_zoom",
            52.0 * TOOLBAR_SCALE,
            &tr_format!("{} %", "{}%", tab.zoom),
            tr("Rétablir le zoom à 100 % · Ctrl+0"),
        )
    }

    fn address_action(
        ui: &mut egui::Ui,
        text: &mut egui::Rect,
        id: &str,
        width: f32,
        label: &str,
        tooltip: &str,
    ) -> bool {
        let mut button = *text;
        button.min.x = button.right() - width;
        text.max.x = button.left() - 3.0 * TOOLBAR_PAD;
        let colors = theme::colors(ui.ctx());
        ui.painter().rect_filled(
            button.shrink(TOOLBAR_PAD),
            10.0 * TOOLBAR_SCALE,
            colors.rail_selected,
        );
        let (response, _) = chrome_action(ui, button, egui::Id::new(id), tooltip, true);
        ui.painter().text(
            button.center(),
            Align2::CENTER_CENTER,
            label,
            theme::strong(11.5 * TOOLBAR_SCALE),
            if response.hovered() || response.has_focus() {
                colors.text
            } else {
                colors.rail_selected_text
            },
        );
        response.clicked()
    }

    fn address_restriction(&self, ui: &mut egui::Ui, text: &mut egui::Rect) -> bool {
        if self.view != View::Browser
            || self.shows_genspeak()
            || !self.browser.uses_live_engine()
            || self.navigation_status.visible()
            || text.width() < 320.0 * TOOLBAR_SCALE
        {
            return false;
        }
        let Some(label) = crate::security_view::interaction_limit(&self.browser.settings) else {
            return false;
        };
        let tooltip = tr_format!(
            "{} · Ouvrir les réglages de protection",
            "{} · Open protection settings",
            label
        );
        Self::address_action(
            ui,
            text,
            "address_restriction",
            136.0 * TOOLBAR_SCALE,
            label,
            &tooltip,
        )
    }

    pub(super) fn toolbar(&mut self, ctx: &egui::Context) {
        let colors = theme::colors(ctx);
        self.suggestions_open = false;
        egui::TopBottomPanel::top("address_bar")
            .exact_height(TOOLBAR_HEIGHT)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(colors.toolbar).inner_margin(0))
            .show(ctx, |ui| {
                if self.confirm_clear || self.window_chrome.blocks_input() {
                    ui.disable();
                }
                let bar = ui.max_rect();
                let center_y = bar.center().y;
                let back = self.can_traverse(HistoryDirection::Back);
                let forward = self.can_traverse(HistoryDirection::Forward);
                let loading = self.browser.active().is_some_and(|tab| tab.loading);
                let offset = |index: f32| TOOLBAR_INSET + index * TOOLBAR_STEP;
                let leading =
                    |index| toolbar_control_rect(egui::pos2(bar.left() + offset(index), center_y));
                let trailing =
                    |index| toolbar_control_rect(egui::pos2(bar.right() - offset(index), center_y));
                let back_rect = leading(0.0);
                let forward_rect = leading(1.0);
                let reload_rect = leading(2.0);
                let downloads_rect = trailing(2.0);
                let security_rect = trailing(1.0);
                let menu = trailing(0.0);
                let separator_x = reload_rect.right() + 3.0 * TOOLBAR_PAD;
                ui.painter().vline(
                    separator_x,
                    bar.top() + 4.0 * TOOLBAR_PAD..=bar.bottom() - 4.0 * TOOLBAR_PAD,
                    Stroke::new(1.0_f32, colors.border_subtle),
                );
                if toolbar_button(
                    ui,
                    back_rect,
                    "genez_back",
                    Icon::Back,
                    tr("Précédent · Alt+← ou souris 4"),
                    back,
                )
                .clicked()
                {
                    self.traverse_history(ctx, HistoryDirection::Back);
                }
                if toolbar_button(
                    ui,
                    forward_rect,
                    "genez_forward",
                    Icon::Forward,
                    tr("Suivant · Alt+→ ou souris 5"),
                    forward,
                )
                .clicked()
                {
                    self.traverse_history(ctx, HistoryDirection::Forward);
                }
                if toolbar_button(
                    ui,
                    reload_rect,
                    "genez_reload",
                    if loading { Icon::Stop } else { Icon::Refresh },
                    if loading {
                        tr("Arrêter · Échap")
                    } else {
                        tr("Actualiser · Ctrl+R")
                    },
                    true,
                )
                .clicked()
                {
                    if loading {
                        self.clear_panel_sensitive_input();
                        self.panel = None;
                        self.release_page_pointer();
                        self.browser.stop();
                    } else {
                        self.reload_page();
                    }
                }

                let mut address_right = downloads_rect.left() - 4.0 * TOOLBAR_PAD;
                if self.navigation_status.visible() {
                    let target = egui::Rect::from_min_size(
                        egui::pos2(address_right - crate::protection_ui::BADGE_WIDTH, bar.top()),
                        egui::vec2(crate::protection_ui::BADGE_WIDTH, bar.height()),
                    );
                    if self.navigation_status.badge(
                        ui,
                        target,
                        self.panel == Some(Panel::Diagnostic),
                    ) {
                        self.toggle_panel(ctx, Panel::Diagnostic);
                    }
                    address_right = target.left() - 4.0 * TOOLBAR_PAD;
                }
                let address_rect = egui::Rect::from_min_max(
                    egui::pos2(
                        separator_x + 4.0 * TOOLBAR_PAD,
                        center_y - TOOLBAR_CONTROL_SIZE * 0.5,
                    ),
                    egui::pos2(address_right, center_y + TOOLBAR_CONTROL_SIZE * 0.5),
                );
                let address_id = egui::Id::new("address_input");
                let editing =
                    self.focus_address || ctx.memory(|memory| memory.has_focus(address_id));
                if self.address_has_focus && !editing {
                    // Leaving an unsubmitted edit restores the loaded location.
                    self.sync_address();
                }
                let surface = ui.interact(
                    address_rect,
                    egui::Id::new("address_surface"),
                    Sense::hover(),
                );
                let border = if editing {
                    colors.accent
                } else if surface.hovered() {
                    colors.muted
                } else {
                    colors.border
                };
                widgets::surface(
                    ui,
                    address_rect,
                    f32::from(theme::RADIUS_CONTROL),
                    Some(border),
                );
                if editing {
                    widgets::focus_ring(
                        ui,
                        address_rect.shrink(1.0),
                        f32::from(theme::RADIUS_CONTROL),
                        colors.accent,
                    );
                }

                let active_address = self
                    .browser
                    .active()
                    .map(|tab| tab.address.as_str())
                    .unwrap_or_default();
                let https = active_address.starts_with("https://");
                let can_favorite = !active_address.is_empty();
                let favorite = self
                    .favorites
                    .iter()
                    .any(|item| item.url == active_address && can_favorite);
                let lock_rect = toolbar_control_rect(egui::pos2(
                    address_rect.left() + TOOLBAR_CONTROL_SIZE * 0.5 + TOOLBAR_PAD,
                    center_y,
                ));
                let favorite_rect = toolbar_control_rect(egui::pos2(
                    address_rect.right() - TOOLBAR_CONTROL_SIZE * 0.5 - TOOLBAR_PAD,
                    center_y,
                ));
                let lock = ui.interact(lock_rect, egui::Id::new("address_lock"), Sense::hover());
                widgets::paint_icon(
                    ui,
                    lock_rect.center(),
                    if https { Icon::Lock } else { Icon::Globe },
                    if https { colors.text } else { colors.muted },
                    TOOLBAR_GLYPH * 0.5,
                );
                lock.on_hover_text(if https {
                    tr("Adresse HTTPS ; certificat non évalué par cette interface")
                } else {
                    tr("Adresse ou recherche")
                });
                let mut text_rect = egui::Rect::from_min_max(
                    egui::pos2(lock_rect.right() + 3.0 * TOOLBAR_PAD, address_rect.top()),
                    egui::pos2(
                        favorite_rect.left() - 3.0 * TOOLBAR_PAD,
                        address_rect.bottom(),
                    ),
                );

                let reset_zoom = !editing && self.address_zoom(ui, &mut text_rect);
                let show_restriction = !editing && self.address_restriction(ui, &mut text_rect);
                self.address_has_focus = editing;
                if editing {
                    let mut response = None;
                    widgets::in_rect(ui, text_rect, |ui| {
                        response = Some(
                            ui.add(
                                egui::TextEdit::singleline(&mut self.address)
                                    .id(address_id)
                                    .frame(false)
                                    .margin(0)
                                    .vertical_align(Align::Center)
                                    .min_size(text_rect.size())
                                    .desired_width(text_rect.width())
                                    .hint_text(tr("Rechercher sur le web ou saisir une adresse…"))
                                    .char_limit(8192)
                                    .font(theme::body(ADDRESS_FONT)),
                            ),
                        );
                    });
                    let response = response.expect("address field was drawn");
                    if self.focus_address {
                        response.request_focus();
                        if let Some(mut state) = egui::TextEdit::load_state(ctx, address_id) {
                            state
                                .cursor
                                .set_char_range(Some(egui::text::CCursorRange::two(
                                    egui::text::CCursor::new(0),
                                    egui::text::CCursor::new(self.address.chars().count()),
                                )));
                            state.store(ctx, address_id);
                        }
                        self.focus_address = false;
                    }
                    self.address_has_focus = response.has_focus();
                    let selected =
                        self.local_suggestions(ctx, address_rect, active_address != self.address);
                    if let Some(url) = selected {
                        response.surrender_focus();
                        self.address_has_focus = false;
                        self.suggestions_open = false;
                        self.navigate(&url);
                    } else if response.lost_focus() {
                        if ui.input(|input| input.key_pressed(Key::Enter)) {
                            let address = self.address.clone();
                            self.navigate(&address);
                        } else {
                            self.sync_address();
                        }
                    }
                } else {
                    let response =
                        ui.interact(text_rect, egui::Id::new("address_display"), Sense::click());
                    let (text, color) = if self.address.is_empty() {
                        (
                            tr("Rechercher sur le web ou saisir une adresse…").to_owned(),
                            colors.muted,
                        )
                    } else {
                        (display_address(&self.address), colors.text)
                    };
                    paint_elided_text(ui, text_rect, &text, theme::body(ADDRESS_FONT), color);
                    let response = response.on_hover_text(if self.address.is_empty() {
                        tr("Rechercher ou saisir une adresse")
                    } else {
                        &self.address
                    });
                    if response.clicked() {
                        self.clear_panel_sensitive_input();
                        self.panel = None;
                        self.closing_panel = None;
                        self.release_page_pointer();
                        self.focus_address = true;
                        self.address_has_focus = true;
                        ctx.memory_mut(|memory| memory.request_focus(address_id));
                        ctx.request_repaint();
                    }
                }

                if reset_zoom {
                    self.set_page_zoom(100);
                }
                if show_restriction {
                    self.toggle_panel(ctx, Panel::Protection);
                }
                if toolbar_button(
                    ui,
                    favorite_rect,
                    "address_favorite",
                    Icon::Star,
                    if favorite {
                        tr("Retirer des favoris")
                    } else {
                        tr("Ajouter aux favoris")
                    },
                    can_favorite,
                )
                .clicked()
                {
                    self.toggle_favorite();
                }
                if favorite {
                    widgets::paint_icon(
                        ui,
                        favorite_rect.center(),
                        Icon::Star,
                        colors.accent,
                        TOOLBAR_GLYPH * 0.5,
                    );
                }
                if toolbar_button(
                    ui,
                    downloads_rect,
                    "genez_downloads",
                    Icon::Download,
                    tr("Téléchargements · Ctrl+J"),
                    true,
                )
                .clicked()
                {
                    self.toggle_panel(ctx, Panel::Downloads);
                }
                if toolbar_button(
                    ui,
                    security_rect,
                    "address_security",
                    Icon::Shield,
                    tr("Sécurité et confidentialité"),
                    true,
                )
                .clicked()
                {
                    self.toggle_panel(ctx, Panel::Security);
                }
                if toolbar_button(ui, menu, "genez_menu", Icon::Menu, tr("Menu Genez"), true)
                    .clicked()
                {
                    self.toggle_panel(ctx, Panel::Menu);
                }
                ui.painter().hline(
                    bar.x_range(),
                    bar.bottom() - 0.5,
                    Stroke::new(1.0_f32, colors.border),
                );
            });
    }

    fn destination_selected(&self, destination: Destination) -> bool {
        match destination {
            Destination::View(view) => self.view == view,
            Destination::Panel(panel) => self.panel == Some(panel),
        }
    }

    fn activate_destination(&mut self, ctx: &egui::Context, destination: Destination) {
        match destination {
            Destination::View(View::Home) => self.open_home_tab(),
            Destination::View(view) => self.open_view(ctx, view),
            Destination::Panel(panel) => self.toggle_panel(ctx, panel),
        }
    }

    /// egui resolves input from the previous pass. Consume these named rail
    /// responses before painting so the continuous surface has no delayed frame.
    fn rail_commands(&mut self, ctx: &egui::Context) {
        if self.confirm_clear || self.window_chrome.blocks_input() {
            return;
        }
        if ctx
            .read_response(egui::Id::new("rail_toggle"))
            .is_some_and(|response| response.clicked())
        {
            self.toggle_last_module(ctx);
            return;
        }
        for item in &NAVIGATION {
            if ctx
                .read_response(egui::Id::new(item.id))
                .is_some_and(|response| response.clicked())
            {
                self.activate_destination(ctx, item.destination);
                return;
            }
        }
    }

    fn rail_contents(&mut self, ui: &mut egui::Ui) {
        if self.confirm_clear || self.window_chrome.blocks_input() {
            ui.disable();
        }
        ui.spacing_mut().item_spacing.y = 4.0;
        let module_open = self.panel.is_some_and(Panel::is_module);
        let _ = rail_button(
            ui,
            if module_open {
                Icon::ChevronLeft
            } else {
                Icon::ChevronRight
            },
            "rail_toggle",
            if module_open {
                tr("Fermer le module · Ctrl+Maj+B")
            } else {
                tr("Ouvrir le module · Ctrl+Maj+B")
            },
            module_open,
        );
        ui.add_space(12.0);
        egui::ScrollArea::vertical()
            .id_salt("rail_destinations")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .auto_shrink([false, false])
            .max_height(ui.available_height())
            .min_scrolled_height(0.0)
            .show(ui, |ui| {
                for item in &NAVIGATION {
                    if matches!(
                        item.destination,
                        Destination::Panel(Panel::Favorites | Panel::Protection | Panel::Profiles)
                    ) {
                        ui.add_space(5.0);
                        ui.separator();
                        ui.add_space(5.0);
                    }
                    let _ = rail_button(
                        ui,
                        item.icon,
                        item.id,
                        &item.tooltip(),
                        self.destination_selected(item.destination),
                    );
                }
            });
    }

    /// Paint one continuous surface while retaining a fixed 56-point hit area
    /// for the rail. The content layer can retire without stealing rail clicks.
    fn navigation_surface(
        &mut self,
        ctx: &egui::Context,
        body: egui::Rect,
        module_shown: bool,
        expansion: f32,
    ) -> egui::Rect {
        let colors = theme::colors(ctx);
        let rail = ctx
            .data(|data| data.get_temp::<egui::Rect>(egui::Id::new("minimal_rail_bounds")))
            .expect("reserved rail");
        let content_width = MODULE_WIDTH.min(body.width()).max(1.0);
        let full = egui::Rect::from_min_max(
            rail.min,
            egui::pos2(rail.right() + content_width, rail.bottom()),
        );
        let visible = egui::Rect::from_min_max(
            rail.min,
            egui::pos2(
                rail.right()
                    + if module_shown {
                        content_width * expansion
                    } else {
                        0.0
                    },
                rail.bottom(),
            ),
        );
        let layer = navigation_layer();
        egui::Area::new(layer.id)
            .order(layer.order)
            .sense(Sense::hover())
            .fade_in(false)
            .fixed_pos(rail.min)
            .constrain(false)
            .show(ctx, |ui| {
                ui.set_min_size(rail.size());
                ui.set_max_size(rail.size());
                ui.set_clip_rect(egui::Rect::from_min_max(rail.min, body.max));
                if module_shown {
                    if !theme::performance_mode(ctx) {
                        ui.painter().add(
                            egui::epaint::Shadow {
                                offset: [4, 0],
                                blur: 16,
                                spread: 0,
                                color: Color32::from_black_alpha(44),
                            }
                            .as_shape(visible, DOCKED_CORNERS),
                        );
                    }
                    let mut glass = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt("navigation_glass")
                            .max_rect(full),
                    );
                    glass.set_clip_rect(visible);
                    self.paint_module_glass(&glass, full, DOCKED_CORNERS);
                } else {
                    ui.painter().rect_filled(rail, 0.0, colors.background);
                }
                let mut icons = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("navigation_icons")
                        .max_rect(rail.shrink2(egui::vec2(6.0, 8.0)))
                        .layout(Layout::top_down(Align::Min)),
                );
                icons.set_clip_rect(rail);
                self.rail_contents(&mut icons);
                ui.painter().vline(
                    visible.right() - 0.5,
                    visible.y_range(),
                    Stroke::new(1.0_f32, colors.border_subtle),
                );
            });
        ctx.move_to_top(layer);
        let paint_bounds = painted_layer_bounds(ctx, layer);
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("minimal_navigation_visible_bounds"), visible);
            data.insert_temp(
                egui::Id::new("minimal_navigation_paint_bounds"),
                paint_bounds,
            );
        });
        paint_bounds
    }

    fn tool_contents(&mut self, ui: &mut egui::Ui, panel: Panel, maximum_height: f32) {
        let ctx = ui.ctx().clone();
        let colors = theme::colors(&ctx);
        let is_module = panel.is_module();
        let (header, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), CONTROL_SIZE),
            Sense::hover(),
        );
        widgets::paint_icon(
            ui,
            egui::pos2(header.left() + 10.0, header.center().y),
            match panel {
                Panel::Security | Panel::Diagnostic => Icon::Shield,
                Panel::Wallet => Icon::Wallet,
                Panel::Keyring => Icon::Keyring,
                Panel::Favorites => Icon::Star,
                Panel::History | Panel::Session => Icon::History,
                Panel::Downloads => Icon::Download,
                Panel::Extensions => Icon::Extensions,
                Panel::Menu => Icon::Menu,
                Panel::Protection => Icon::Shield,
                Panel::Analysis => Icon::Analysis,
                Panel::Cloud => Icon::Cloud,
                Panel::Profiles => Icon::User,
                Panel::Ai => Icon::Brain,
            },
            colors.accent,
            theme::ICON_SIZE * 0.5,
        );
        let close_rect = control_rect(egui::pos2(
            header.right() - CONTROL_SIZE * 0.5,
            header.center().y,
        ));
        let title_rect = egui::Rect::from_min_max(
            egui::pos2(header.left() + 30.0, header.top()),
            egui::pos2(
                close_rect.left() - if panel == Panel::History { 70.0 } else { 6.0 },
                header.bottom(),
            ),
        );
        let title = ui.interact(
            title_rect,
            egui::Id::new("tool_panel_title"),
            Sense::focusable_noninteractive(),
        );
        title.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Label, ui.is_enabled(), panel_title(panel))
        });
        if self.panel_focus_pending {
            title.request_focus();
            self.panel_focus_pending = false;
        }
        paint_elided_text(
            ui,
            title_rect,
            panel_title(panel),
            theme::heading(16.0),
            colors.text,
        );
        // Keep Close first in keyboard order. The history switch can discard the entire session.
        if chrome_icon_button_sized(
            ui,
            close_rect,
            "tool_panel_close",
            Icon::Close,
            tr("Fermer · Échap"),
            true,
            theme::ICON_SIZE,
        )
        .clicked()
        {
            self.close_panel(&ctx);
        }
        if panel == Panel::History {
            let rect = egui::Rect::from_center_size(
                egui::pos2(close_rect.left() - 34.0, header.center().y),
                egui::vec2(48.0, CONTROL_SIZE),
            );
            let enabled = !self.browser.settings.history_disabled;
            let response = widgets::header_switch(
                ui,
                rect,
                egui::Id::new("history_toggle"),
                tr("Enregistrer l’historique"),
                enabled,
            )
            .on_hover_text(if enabled {
                tr("Désactiver, fermer les onglets et effacer l’historique")
            } else {
                tr("Reprendre l’enregistrement des prochaines visites")
            });
            if response.clicked() {
                self.set_history_enabled(&ctx, !enabled);
            }
        }
        ui.add_space(4.0);
        ui.separator();
        ui.add_space(8.0);
        if matches!(
            panel,
            Panel::Protection
                | Panel::Analysis
                | Panel::Cloud
                | Panel::Profiles
                | Panel::Ai
                | Panel::Favorites
                | Panel::History
        ) {
            self.tool_panel(ui, panel);
        } else {
            egui::ScrollArea::vertical()
                .id_salt(("tool_panel_content", panel_title(panel)))
                .auto_shrink([false, !is_module])
                .min_scrolled_height(0.0)
                .max_height(if is_module {
                    ui.available_height()
                } else {
                    (maximum_height - 120.0).max(0.0)
                })
                .show(ui, |ui| self.tool_panel(ui, panel));
        }
    }

    pub(super) fn utility_view(&mut self, ui: &mut egui::Ui) {
        let colors = theme::colors(ui.ctx());
        let mut navigation: Option<String> = None;
        match self.view {
            View::Favorites => {
                ui.heading(tr("Vos favoris"));
                theme::description(ui, tr("Les adresses que vous avez choisies de garder."));
                ui.add_space(16.0);
                self.library(ui, true);
            }
            view => {
                let (icon, title, description, detail) = match view {
                    View::Ai => (
                        Icon::Brain,
                        tr("Votre espace IA"),
                        tr("Accédez aux outils d’intelligence artificielle sur le web."),
                        tr("L’assistant local n’est pas encore intégré. Les raccourcis ouvrent les sites des services dans un onglet de navigation."),
                    ),
                    _ => return,
                };
                widgets::icon(ui, icon, colors.muted, 28.0);
                ui.add_space(14.0);
                ui.heading(title);
                theme::description(ui, description);
                ui.add_space(24.0);
                theme::card_for(ui.ctx()).show(ui, |ui| {
                    ui.set_max_width(700.0);
                    ui.label(detail);
                });
                ui.add_space(20.0);
                ui.horizontal_wrapped(|ui| {
                    let links: &[(&str, &str)] = match view {
                        View::Ai => &[
                            ("OpenAI", "https://openai.com/"),
                            ("Hugging Face", "https://huggingface.co/"),
                        ],
                        _ => &[],
                    };
                    for (label, url) in links {
                        if widgets::primary(ui, label).clicked() {
                            navigation = Some((*url).into());
                        }
                    }
                });
            }
        }
        if let Some(address) = navigation {
            self.navigate(&address);
        }
    }

    /// One bounded collection UI serves both the module and legacy intents.
    /// Only visible rows are built, and URLs retain their original values.
    pub(super) fn overlays(&mut self, ctx: &egui::Context) {
        let colors = theme::colors(ctx);
        let body = ctx.available_rect();
        self.rail_commands(ctx);
        let panel_at_start = self.panel;
        let module_open = self.panel.is_some_and(Panel::is_module);
        // One reversible width transition survives changes of module content.
        let mut expansion = navigation_expansion(ctx, module_open);
        let mut shown = self
            .panel
            .filter(|panel| panel.is_module())
            .map(|panel| (panel, expansion));
        if shown.is_none() && self.panel.is_none() && expansion > 0.0 {
            shown = self
                .closing_panel
                .filter(|panel| panel.is_module())
                .map(|panel| (panel, expansion));
        }
        for panel in [Panel::Menu, Panel::Security, Panel::Diagnostic] {
            let opacity = widgets::animated_presence(
                ctx,
                egui::Id::new(("tool_panel_presence", panel_title(panel))),
                self.panel == Some(panel),
                theme::MOTION_SHEET_ENTER,
                theme::MOTION_SHEET_EXIT,
            );
            if self.panel == Some(panel)
                || (self.panel.is_none() && self.closing_panel == Some(panel) && opacity > 0.0)
            {
                shown = Some((panel, opacity));
            }
        }
        if self.panel.is_none() && shown.is_none() {
            self.closing_panel = None;
        }
        if self.panel.is_some() || self.confirm_clear {
            ctx.set_transform_layer(dismiss_layer(), egui::emath::TSTransform::IDENTITY);
            let backdrop = egui::Area::new(dismiss_layer().id)
                .order(dismiss_layer().order)
                .fade_in(false)
                .fixed_pos(body.min)
                .constrain(false)
                .show(ctx, |ui| {
                    ui.allocate_exact_size(body.size(), Sense::click()).1
                });
            if backdrop.inner.clicked()
                && self.panel.is_some()
                && !self.confirm_clear
                && !self.window_chrome.blocks_input()
            {
                self.close_panel(ctx);
            }
        }
        // A backdrop may have closed the tool during this pass.
        if self.panel != panel_at_start {
            expansion = navigation_expansion(ctx, self.panel.is_some_and(Panel::is_module));
            shown = self.panel.or(self.closing_panel).and_then(|panel| {
                let opacity = if panel.is_module() {
                    expansion
                } else {
                    widgets::animated_presence(
                        ctx,
                        egui::Id::new(("tool_panel_presence", panel_title(panel))),
                        self.panel == Some(panel),
                        theme::MOTION_SHEET_ENTER,
                        theme::MOTION_SHEET_EXIT,
                    )
                };
                (self.panel == Some(panel) || opacity > 0.0).then_some((panel, opacity))
            });
        }
        let module_shown = shown.is_some_and(|(panel, _)| panel.is_module());
        let floating = self.tab_ui.side();
        // Retiring a hidden area shifts its hit region off screen. egui retains
        // that transform until it is explicitly reset, including across layouts.
        if !floating || module_shown {
            ctx.set_transform_layer(navigation_layer(), egui::emath::TSTransform::IDENTITY);
        }
        let module_width = MODULE_WIDTH.min(body.width()).max(1.0);
        let (module_visible, navigation_paint) = if floating {
            if let Some((panel, opacity)) = shown.filter(|(p, _)| p.is_module()) {
                self.floating_module(ctx, panel, body, opacity)
            } else {
                retire_interactive_layer(ctx, navigation_layer());
                (egui::Rect::NOTHING, egui::Rect::NOTHING)
            }
        } else {
            let paint = self.navigation_surface(ctx, body, module_shown, expansion);
            let visible = egui::Rect::from_min_max(
                body.min,
                egui::pos2(body.left() + module_width * expansion, body.bottom()),
            );
            (visible, paint)
        };
        let mut bounds = None;
        if let Some((panel, opacity)) = shown {
            let is_module = panel.is_module();
            let clip = if is_module { module_visible } else { body };
            if self.panel == Some(panel) {
                // A footer action can clear the pad after its trace has been
                // painted in this pass. Latch before and after rendering so
                // authentication geometry never enters the outgoing cache.
                let sensitive_before = self.sensitive_panel_input(panel);
                let margin = if is_module {
                    0.0
                } else {
                    12.0_f32.min(body.width().min(body.height()).max(0.0) * 0.25)
                };
                let usable = if floating && is_module {
                    module_visible
                } else {
                    body.shrink(margin)
                };
                let width = if is_module && floating {
                    usable.width()
                } else if is_module {
                    module_width
                } else {
                    POPOVER_WIDTH.min(usable.width()).max(1.0)
                };
                let maximum_height = usable.height().max(1.0);
                let position = egui::pos2(
                    if is_module {
                        usable.left()
                    } else {
                        usable.right() - width
                    },
                    usable.top(),
                );
                let layout_rect =
                    egui::Rect::from_min_size(position, egui::vec2(width, maximum_height));
                let layer = tool_layer();
                ctx.set_transform_layer(layer, egui::emath::TSTransform::IDENTITY);
                let response = egui::Area::new(layer.id)
                    .order(layer.order)
                    .sense(Sense::hover())
                    .fade_in(false)
                    .fixed_pos(position)
                    .constrain(false)
                    .show(ctx, |ui| {
                        ui.set_opacity(opacity);
                        ui.set_clip_rect(clip);
                        if self.window_chrome.blocks_input() {
                            ui.disable();
                        }
                        if is_module {
                            // Layout stays fixed; only the reveal and the Area's
                            // hit bounds expand. Hidden controls cannot intercept.
                            ui.set_min_size(egui::vec2(
                                module_visible.width().max(0.0),
                                maximum_height,
                            ));
                            ui.set_max_size(egui::vec2(
                                module_visible.width().max(0.0),
                                maximum_height,
                            ));
                            let mut contents = ui.new_child(
                                egui::UiBuilder::new()
                                    .id_salt("joined_module_contents")
                                    .max_rect(layout_rect.shrink(16.0))
                                    .layout(Layout::top_down(Align::Min)),
                            );
                            let content_clip = layout_rect.shrink(16.0).intersect(clip);
                            contents.set_clip_rect(egui::Rect::from_min_max(
                                content_clip.min,
                                content_clip.max.max(content_clip.min),
                            ));
                            self.tool_contents(&mut contents, panel, maximum_height);
                        } else {
                            ui.set_width(width);
                            ui.set_max_height(maximum_height);
                            panel_frame(ctx)
                                .inner_margin(16)
                                .show(ui, |ui| self.tool_contents(ui, panel, maximum_height));
                        }
                    });
                let layout_bounds = if is_module {
                    layout_rect
                } else {
                    response.response.rect
                };
                let sensitive_input = sensitive_before || self.sensitive_panel_input(panel);
                let mut paint_bounds =
                    remember_panel(ctx, panel, layout_bounds, opacity, sensitive_input);
                if is_module {
                    paint_bounds = paint_bounds.union(navigation_paint);
                }
                if self.panel == Some(panel) {
                    bounds = Some((layout_bounds, opacity, paint_bounds));
                    ctx.move_to_top(layer);
                    // move_to_top preserves the relative order of areas that
                    // both request it. The persistent rail can otherwise end
                    // up above a reopened tool and paint its glass over the
                    // text. Declare the actual surface/content relationship.
                    ctx.set_sublayer(navigation_layer(), layer);
                } else {
                    if is_module {
                        navigation_expansion(ctx, false);
                    }
                    retire_interactive_layer(ctx, layer);
                    if self.closing_panel == Some(panel) {
                        bounds =
                            paint_panel_ghost(ctx, panel, opacity, clip).map(|(rect, paint)| {
                                (
                                    rect,
                                    opacity,
                                    if is_module {
                                        paint.union(navigation_paint)
                                    } else {
                                        paint
                                    },
                                )
                            });
                    }
                }
            } else {
                retire_interactive_layer(ctx, tool_layer());
                bounds = paint_panel_ghost(ctx, panel, opacity, clip).map(|(rect, paint)| {
                    (
                        rect,
                        opacity,
                        if is_module {
                            paint.union(navigation_paint)
                        } else {
                            paint
                        },
                    )
                });
            }
        } else {
            retire_interactive_layer(ctx, tool_layer());
            ctx.data_mut(|data| {
                data.remove::<PanelSnapshot>(egui::Id::new("tool_panel_snapshot"));
            });
        }
        if self.panel.is_none() && !self.confirm_clear {
            retire_interactive_layer(ctx, dismiss_layer());
        }
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("minimal_tool_active"), self.panel.is_some());
            let is_module = shown.is_some_and(|(panel, _)| panel.is_module());
            data.insert_temp(egui::Id::new("minimal_tool_is_module"), is_module);
            data.insert_temp(
                egui::Id::new("minimal_module_active"),
                self.panel.is_some_and(Panel::is_module),
            );
            if let Some((rect, opacity, paint_bounds)) = bounds.filter(|_| is_module) {
                data.insert_temp(egui::Id::new("minimal_module_bounds"), rect);
                data.insert_temp(egui::Id::new("minimal_module_opacity"), opacity);
                data.insert_temp(egui::Id::new("minimal_module_paint_bounds"), paint_bounds);
            } else {
                data.remove::<egui::Rect>(egui::Id::new("minimal_module_bounds"));
                data.remove::<f32>(egui::Id::new("minimal_module_opacity"));
                data.remove::<egui::Rect>(egui::Id::new("minimal_module_paint_bounds"));
            }
            if let Some((rect, opacity, paint_bounds)) = bounds {
                data.insert_temp(egui::Id::new("minimal_tool_bounds"), rect);
                data.insert_temp(egui::Id::new("minimal_tool_opacity"), opacity);
                data.insert_temp(egui::Id::new("minimal_tool_paint_bounds"), paint_bounds);
            } else {
                data.remove::<egui::Rect>(egui::Id::new("minimal_tool_bounds"));
                data.remove::<f32>(egui::Id::new("minimal_tool_opacity"));
                data.remove::<egui::Rect>(egui::Id::new("minimal_tool_paint_bounds"));
            }
        });
        if let Some((message, error)) = self.notice.clone() {
            egui::Area::new(egui::Id::new("notification"))
                .anchor(Align2::RIGHT_BOTTOM, egui::vec2(-20.0, -20.0))
                .order(egui::Order::Foreground)
                .fade_in(false)
                .show(ctx, |ui| {
                    if self.window_chrome.blocks_input() {
                        ui.disable();
                    }
                    let frame = if error {
                        panel_frame(ctx)
                            .fill(colors.error_background)
                            .stroke(Stroke::new(1.0_f32, colors.error_border))
                    } else {
                        panel_frame(ctx)
                    };
                    frame.show(ui, |ui| {
                        ui.set_width(388.0_f32.min((body.width() - 72.0).max(1.0)));
                        ui.horizontal(|ui| {
                            widgets::icon(
                                ui,
                                if error { Icon::Alert } else { Icon::Check },
                                if error { colors.error } else { colors.activity },
                                20.0,
                            );
                            ui.label(
                                RichText::new(if error {
                                    tr("Action impossible")
                                } else {
                                    "Information"
                                })
                                .font(theme::strong(14.0)),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if widgets::icon_button(
                                    ui,
                                    Icon::Close,
                                    tr("Fermer la notification"),
                                    true,
                                )
                                .clicked()
                                {
                                    self.notice = None;
                                }
                            });
                        });
                        egui::ScrollArea::vertical()
                            .id_salt("notification_message")
                            .max_height((body.height() * 0.4).clamp(44.0, 240.0))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(tr(&message))
                                        .font(theme::body(13.0))
                                        .color(if error { colors.error } else { colors.text }),
                                );
                            });
                    });
                });
        }
        if self.confirm_clear {
            let dialog_id = egui::Id::new("clear_private_data_dialog");
            ctx.set_transform_layer(
                egui::LayerId::new(egui::Order::Foreground, dialog_id),
                egui::emath::TSTransform::IDENTITY,
            );
            egui::Window::new(tr("Effacer les données de cette session"))
                .id(dialog_id)
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .frame(panel_frame(ctx).corner_radius(theme::RADIUS_DIALOG))
                .default_width(388.0)
                .max_width((body.width() - 80.0).clamp(1.0, 388.0))
                .show(ctx, |ui| {
                    if self.window_chrome.blocks_input() { ui.disable(); }
                    ui.set_width((body.width() - 80.0).clamp(1.0, 388.0));
                    theme::description(
                        ui,
                        tr("Les documents, l’historique, les cookies et le journal d’analyse seront supprimés. Les chargements en cours seront annulés."),
                    );
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        if widgets::secondary_sized(ui, tr("Annuler"), egui::vec2(ui.available_width(), 44.0)).clicked() {
                            self.confirm_clear = false;
                        }
                        let clear = egui::Button::new(RichText::new(tr("Effacer maintenant")).font(theme::strong(14.0)).color(colors.danger_text))
                            .fill(colors.danger).stroke(Stroke::NONE).corner_radius(255)
                            .min_size(egui::vec2(ui.available_width(), 52.0));
                        if ui.add(clear).clicked() {
                            self.forget_tools();
                            self.tab_ui.cancel();
                            self.realtime.close();
                            self.browser.clear_private_data();
                            self.analysis.invalidate();
                            self.sync_address();
                            self.confirm_clear = false;
                            self.renderer.invalidate();
                            self.live_renderer.invalidate();
                            self.visits.clear();
                            self.reset_observed_locations();
                            self.home.clear_query();
                            self.view = View::Home;
                            self.notice = Some((
                                tr("Les données de la session ont été effacées.").into(),
                                false,
                            ));
                        }
                    });
                });
            if self.confirm_clear {
                ctx.move_to_top(egui::LayerId::new(egui::Order::Foreground, dialog_id));
            } else {
                retire_interactive_layer(
                    ctx,
                    egui::LayerId::new(egui::Order::Foreground, dialog_id),
                );
                retire_interactive_layer(ctx, dismiss_layer());
            }
        }
    }

    fn tool_panel(&mut self, ui: &mut egui::Ui, panel: Panel) {
        let ctx = ui.ctx().clone();
        match panel {
            Panel::Menu => {
                use widgets::menu::{divider, Item};
                ui.spacing_mut().item_spacing.y = 2.;
                if !self.tab_ui.side() && new_tab_item(&self.browser).show(ui).clicked() {
                    self.new_tab();
                }
                if reopen_item(&self.browser).show(ui).clicked() {
                    self.reopen_tab(&ctx);
                }
                self.realtime_menu(ui);
                divider(ui);
                for item in &NAVIGATION {
                    if matches!(
                        item.destination,
                        Destination::Panel(Panel::Favorites | Panel::Protection)
                    ) {
                        divider(ui);
                    }
                    if Item::new(item.icon, tr(item.label))
                        .hint(tr(item.shortcut))
                        .selected(self.destination_selected(item.destination))
                        .show(ui)
                        .clicked()
                    {
                        self.activate_destination(&ctx, item.destination);
                    }
                }
                if widgets::navigation_item(ui, Icon::Brain, tr("Outils IA"), self.view == View::Ai)
                    .clicked()
                {
                    self.toggle_panel(&ctx, Panel::Ai);
                }
                if widgets::navigation_item(ui, Icon::History, tr("Données de session"), false)
                    .clicked()
                {
                    self.toggle_panel(&ctx, Panel::Session);
                }
                divider(ui);
                theme::presentation_settings(ui);
                if Item::new(Icon::Globe, tr("Démonstration locale"))
                    .show(ui)
                    .clicked()
                {
                    self.open_view(&ctx, View::Browser);
                    if let Err(error) = self.browser.open_demo() {
                        self.notice = Some((error, true));
                    }
                    self.sync_address();
                }
                if Item::new(Icon::Alert, tr("Effacer les données de session…"))
                    .danger()
                    .show(ui)
                    .clicked()
                {
                    self.clear_panel_sensitive_input();
                    self.panel = None;
                    self.confirm_clear = true;
                }
            }
            Panel::Security => crate::privacy_view::show(self, ui),
            Panel::Diagnostic => {
                self.navigation_status.browser_diagnostic(ui);
                let size = egui::vec2(ui.available_width(), theme::ICON_TARGET);
                if widgets::secondary_sized(ui, tr("Mon profil"), size).clicked() {
                    self.toggle_panel(&ctx, Panel::Profiles);
                }
            }
            Panel::Session => {
                ui.label(RichText::new(tr("Données de navigation")).strong());
                ui.add_space(8.0);
                theme::description(
                    ui,
                    tr("Favoris, historique et journal d’analyse sont conservés pendant cette exécution. Les cookies suivent les réglages de sécurité du profil et de la route réseau."),
                );
                if let Some(profile) = self
                    .profiles
                    .as_ref()
                    .and_then(crate::profiles_ui::ProfileManager::active_profile)
                {
                    ui.add_space(8.0);
                    theme::description(
                        ui,
                        if profile.restore_tabs {
                            tr("Les adresses des onglets sont mémorisées sur cet appareil, uniquement pour ce profil. Les connexions aux sites ne sont pas restaurées.")
                        } else {
                            tr("La mémorisation des onglets est désactivée pour ce profil.")
                        },
                    );
                    if widgets::secondary(ui, tr("Gérer les profils")).clicked() {
                        self.toggle_panel(&ctx, Panel::Profiles);
                    }
                }
                ui.add_space(12.0);
                theme::description(
                    ui,
                    tr("Fermer un onglet détruit son contexte de site. L’effacement de session ferme les contextes, annule les chargements et vide les données de navigation."),
                );
                if widgets::secondary(ui, tr("Effacer les données de session…")).clicked() {
                    self.clear_panel_sensitive_input();
                    self.panel = None;
                    self.confirm_clear = true;
                }
            }
            Panel::Wallet => {
                ui.label(RichText::new(tr("Aucun portefeuille connecté")).strong());
                ui.add_space(8.0);
                theme::description(
                    ui,
                    tr("La connexion, la gestion des clés et la signature de transactions ne sont pas encore disponibles."),
                );
            }
            Panel::Keyring => {
                ui.label(RichText::new(tr("Votre porte-clef")).strong());
                ui.add_space(8.0);
                theme::description(
                    ui,
                    tr("Le stockage de clés et d’identifiants de sites n’est pas encore disponible. Aucune clé n’est créée, importée ou exposée par ce module."),
                );
            }
            Panel::Favorites | Panel::History => self.library(ui, panel == Panel::Favorites),
            Panel::Protection | Panel::Analysis | Panel::Cloud | Panel::Profiles | Panel::Ai => {
                self.show_native_module(ui, panel);
            }
            Panel::Downloads => self.download_panel(ui),
            Panel::Extensions => theme::description(
                ui,
                tr("Le chargement d’extensions n’est pas encore disponible."),
            ),
        }
    }
}

impl GenezApp {
    fn local_suggestions(
        &mut self,
        ctx: &egui::Context,
        rect: egui::Rect,
        changed: bool,
    ) -> Option<String> {
        if !changed || self.panel.is_some() || self.browser.settings.history_disabled {
            return None;
        }
        let filter = self.address.trim();
        if !(2..=128).contains(&filter.len()) {
            return None;
        }
        let filter = filter.to_lowercase();
        let mut results = Vec::new();
        for entry in self.favorites.iter().chain(self.visits.iter()) {
            if (entry.title.to_lowercase().contains(&filter)
                || entry.url.to_lowercase().contains(&filter)
                || entry
                    .tags
                    .iter()
                    .any(|tag| tag.to_lowercase().contains(&filter)))
                && !results.iter().any(|e: &&HomeFavorite| e.url == entry.url)
            {
                results.push(entry);
                if results.len() == 6 {
                    break;
                }
            }
        }
        if results.is_empty() {
            return None;
        }
        self.suggestions_open = true;
        let mut selected = None;
        egui::Area::new("local_suggestions".into())
            .order(egui::Order::Foreground)
            .fixed_pos(rect.left_bottom() + egui::vec2(0., 6.))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width((rect.width() - 16.).max(120.));
                    for entry in results {
                        let label = format!("{}  ·  {}", entry.title, entry.url);
                        let (bounds, response) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), 32.),
                            Sense::click(),
                        );
                        let colors = theme::colors(ui.ctx());
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::Button,
                                ui.is_enabled(),
                                &label,
                            )
                        });
                        if response.hovered() || response.has_focus() {
                            ui.painter()
                                .rect_filled(bounds, theme::RADIUS_FIELD, colors.hover);
                        }
                        let center = bounds.left_center() + egui::vec2(16., 0.);
                        if !self.site_icons.paint(
                            ui,
                            egui::Rect::from_center_size(center, egui::Vec2::splat(16.)),
                            entry.favicon.as_ref(),
                        ) {
                            widgets::paint_icon(ui, center, Icon::Globe, colors.muted, 8.);
                        }
                        let mut text = bounds;
                        text.min.x += 32.;
                        paint_elided_text(ui, text, &label, theme::body(13.), colors.text);
                        if response.clicked() || response.is_pointer_button_down_on() {
                            selected = Some(entry.url.clone());
                        }
                    }
                });
            });
        selected
    }
    fn download_panel(&mut self, ui: &mut egui::Ui) {
        theme::description(ui,tr("Transfert sans cookies via la route de cet onglet. Aucun fichier existant ne sera remplacé."));
        ui.add_space(6.);
        ui.add(
            egui::TextEdit::singleline(&mut self.download_url)
                .char_limit(8192)
                .hint_text(tr("Adresse HTTP ou HTTPS"))
                .desired_width(f32::INFINITY),
        );
        ui.add(
            egui::TextEdit::singleline(&mut self.destination)
                .char_limit(4096)
                .hint_text(tr("Chemin absolu du fichier"))
                .desired_width(f32::INFINITY),
        );
        if widgets::primary(ui, tr("Télécharger")).clicked() {
            let result = self
                .browser
                .settings_for(self.browser.active_tab)
                .and_then(|settings| {
                    genez_infrastructure::downloads::Download::start(
                        self.download_url.trim(),
                        std::path::Path::new(&self.destination),
                        settings,
                    )
                });
            match result {
                Ok(job) => {
                    if self.downloads.len() >= 12 {
                        if let Some(index) = self
                            .downloads
                            .iter()
                            .rposition(|d| d.progress().result.is_some())
                        {
                            self.downloads.remove(index);
                        }
                    }
                    self.downloads.insert(0, job);
                    self.download_url.clear();
                    self.destination.clear();
                }
                Err(reason) => self.notice = Some((reason, true)),
            }
        }
        ui.separator();
        let mut remove = None;
        for (index, job) in self.downloads.iter().enumerate() {
            let progress = job.progress();
            ui.add(egui::Label::new(RichText::new(&job.filename).strong()).truncate());
            if let Some(result) = progress.result {
                ui.horizontal_wrapped(|ui| {
                    match result {
                        Err(error) => ui.label(tr(&error)),
                        Ok(_) => ui.label(tr_format!(
                            "Terminé · {} octets",
                            "Complete · {} bytes",
                            progress.bytes
                        )),
                    };
                    if ui.small_button(tr("Retirer")).clicked() {
                        remove = Some(index);
                    }
                });
            } else {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(200));
                if let Some(total) = progress.total.filter(|&n| n > 0) {
                    ui.add(
                        egui::ProgressBar::new(progress.bytes as f32 / total as f32)
                            .show_percentage(),
                    );
                }
                ui.horizontal(|ui| {
                    ui.label(tr_format!(
                        "{} Kio · {} Kio/s",
                        "{} KiB · {} KiB/s",
                        progress.bytes / 1024,
                        progress.bytes_per_second / 1024
                    ));
                    if ui.small_button(tr("Annuler")).clicked() {
                        job.cancel();
                    }
                });
            }
            ui.separator();
        }
        if let Some(index) = remove {
            self.downloads.remove(index);
        }
    }
}
