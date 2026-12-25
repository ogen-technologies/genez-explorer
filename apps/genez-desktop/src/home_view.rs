//! Native start page. Only the controller opens sites or changes panels.
use crate::i18n::tr;
mod horizon;

use eframe::egui::{self, Align, Align2, Color32, Layout, Rect, RichText, Sense, Stroke, Vec2};

use crate::{
    branding::Branding,
    site_icons::SiteIcons,
    theme::{self, Palette},
    widgets::{self, Icon},
};

pub(crate) const SLOGAN: &str = "Explore without the noise.";
const MAX_FAVORITES: usize = 8;
const GAP: f32 = 12.;

#[derive(Default)]
pub struct HomeState {
    pub query: String,
    horizon: horizon::Horizon,
    matches: Vec<usize>,
    indexed_revision: Option<u64>,
}

impl HomeState {
    pub fn clear_query(&mut self) {
        self.query.clear();
        self.matches.clear();
        self.indexed_revision = None;
    }

    /// Keep at most eight indices, never a copy of the sites or search term.
    fn local_matches(&mut self, favorites: &[HomeFavorite], revision: u64) -> &[usize] {
        if self.indexed_revision != Some(revision) {
            self.matches.clear();
            let query = self.query.trim();
            if !query.is_empty() {
                let folded = query.to_lowercase();
                self.matches.extend(
                    favorites
                        .iter()
                        .enumerate()
                        .filter(|(_, favorite)| favorite.matches_query(&folded))
                        .map(|(index, _)| index)
                        .take(MAX_FAVORITES),
                );
            }
            self.indexed_revision = Some(revision);
        }
        &self.matches
    }
}

pub use genez_application::profiles::Favorite as HomeFavorite;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HomeAction {
    Navigate(String),
    ShowFavorites,
    ShowHistory,
    ShowDownloads,
    ShowSecurity,
    AddFavorite,
}

struct LayoutSize {
    width: f32,
    columns: usize,
    brand: f32,
    search: f32,
    tile: f32,
    spacing: f32,
    top: f32,
}

impl LayoutSize {
    fn new(bounds: Vec2, favorites: usize) -> Self {
        let inset = if bounds.x < 520. { 16. } else { 32. };
        let width = (bounds.x - inset * 2.).clamp(0., 744.);
        let columns = if width >= 648. {
            3
        } else if width >= 424. {
            2
        } else {
            1
        };
        let rows = (favorites.min(MAX_FAVORITES) + 1).div_ceil(columns);
        let compact = bounds.y < 630. || (rows > 2 && bounds.y < 720.);
        let brand = if compact {
            108.
        } else if bounds.y < 750. {
            144.
        } else {
            164.
        };
        let (search, tile, spacing) = if compact {
            (56., 66., 16.)
        } else {
            (64., 76., 26.)
        };
        let height = brand
            + 34.
            + spacing * 3.
            + search
            + 44.
            + 6.
            + tile * rows as f32
            + GAP * (rows - 1) as f32
            + 44.;
        let top = ((bounds.y - height) * 0.45).clamp(16., 256.);
        Self {
            width,
            columns,
            brand,
            search,
            tile,
            spacing,
            top,
        }
    }
}

pub fn show(
    ui: &mut egui::Ui,
    branding: &Branding,
    state: &mut HomeState,
    favorites: &[HomeFavorite],
    revision: u64,
    icons: &SiteIcons,
) -> Option<HomeAction> {
    let bounds = ui.available_rect_before_wrap();
    let size = LayoutSize::new(bounds.size(), favorites.len());
    let colors = theme::colors(ui.ctx());
    let axis = size.top + size.brand + 34. + size.spacing + size.search * 0.5;
    state.horizon.paint(ui, bounds, axis, colors);
    let mut action = None;
    let mut page = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("home_page")
            .max_rect(bounds)
            .layout(Layout::top_down(Align::Center)),
    );
    page.set_clip_rect(bounds.intersect(ui.clip_rect()));
    egui::ScrollArea::vertical()
        .id_salt("home_scroll")
        .auto_shrink([false, false])
        .show(&mut page, |ui| {
            ui.set_width(bounds.width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.add_space(size.top);
            ui.allocate_ui_with_layout(
                egui::vec2(size.width, 0.),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(size.width);
                    let brand = block(ui, size.width, size.brand);
                    branding.paint_stacked(ui, brand, colors.background);
                    ui.add_space(6.);
                    let caption = block(ui, size.width, 28.);
                    ui.painter().text(
                        caption.center(),
                        Align2::CENTER_CENTER,
                        SLOGAN,
                        theme::body(if size.width < 340. { 16. } else { 19. }),
                        colors.text.lerp_to_gamma(colors.muted, 0.30),
                    );
                    ui.add_space(size.spacing);
                    if let Some(query) = search(ui, state, &size, colors) {
                        action = Some(HomeAction::Navigate(query));
                    }
                    ui.add_space(size.spacing);
                    let matches = state.local_matches(favorites, revision);
                    shortcuts(ui, &size, favorites, matches, icons, colors, &mut action);
                    ui.add_space(size.spacing);
                    tools(ui, size.width, colors, &mut action);
                    ui.add_space(18.);
                },
            );
        });
    ui.advance_cursor_after_rect(bounds);
    action
}

fn block(ui: &mut egui::Ui, width: f32, height: f32) -> Rect {
    ui.allocate_exact_size(egui::vec2(width, height), Sense::hover())
        .0
}

fn button(ui: &egui::Ui, rect: Rect, name: &str, id: impl std::hash::Hash) -> egui::Response {
    let response = ui.interact(rect, egui::Id::new(id), Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), name));
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn accent(colors: Palette) -> Color32 {
    if colors.accent == theme::ACCENT && colors.accent_text == theme::BG {
        Color32::from_rgb(117, 230, 213)
    } else {
        colors.accent
    }
}

fn search(
    ui: &mut egui::Ui,
    state: &mut HomeState,
    size: &LayoutSize,
    colors: Palette,
) -> Option<String> {
    let query = &mut state.query;
    let rect = block(ui, size.width, size.search);
    let r = rect.height() / 2.;
    let left = egui::pos2(rect.left() + r, rect.center().y);
    let submit_rect = Rect::from_center_size(
        egui::pos2(rect.right() - r, rect.center().y),
        Vec2::splat(44.),
    );
    let clear_rect = submit_rect.translate(egui::vec2(-47., 0.));
    let editable = Rect::from_min_max(
        egui::pos2(left.x + 22., rect.top() + 2.),
        egui::pos2(clear_rect.left() - 6., rect.bottom() - 2.),
    );
    let painter = ui.painter();
    painter.rect_filled(rect, r, colors.card.lerp_to_gamma(colors.input, 0.25));
    // Padding and the lens focus the same editor without an extra Tab stop.
    let surface = ui
        .interact(
            rect,
            ui.id().with("home_search_surface"),
            Sense::click().difference(Sense::focusable_noninteractive()),
        )
        .on_hover_cursor(egui::CursorIcon::Text);
    let mut editor = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("home_search")
            .max_rect(editable)
            .layout(Layout::left_to_right(Align::Center)),
    );
    editor.set_clip_rect(editable.intersect(ui.clip_rect()));
    let hint = if size.width >= 424. {
        tr("Rechercher ou saisir une adresse")
    } else {
        tr("Rechercher…")
    };
    let response = editor.add_sized(
        editable.size(),
        egui::TextEdit::singleline(query)
            .id(egui::Id::new("home_search_input"))
            .frame(false)
            .margin(0)
            .min_size(editable.size())
            .vertical_align(Align::Center)
            .font(theme::body(16.))
            .text_color(colors.text)
            .hint_text(RichText::new(hint).color(colors.muted))
            .char_limit(4096),
    );
    if response.changed() {
        state.indexed_revision = None;
    }
    let active = response.has_focus();
    let color = accent(colors);
    let painter = ui.painter();
    let border = if active {
        color
    } else if ui.rect_contains_pointer(rect) {
        colors.muted
    } else {
        colors.border.lerp_to_gamma(colors.accent, 0.22)
    };
    painter.rect_stroke(
        rect,
        r,
        Stroke::new(if active { 2.0_f32 } else { 1. }, border),
        egui::StrokeKind::Inside,
    );
    widgets::paint_icon(
        ui,
        left,
        Icon::Search,
        if active { color } else { colors.muted },
        9.,
    );
    if surface.clicked() {
        response.request_focus();
    }
    if !query.is_empty() {
        let clear = button(
            ui,
            clear_rect,
            tr("Effacer la recherche"),
            "home_search_clear",
        );
        if clear.hovered() || clear.has_focus() {
            painter.circle_filled(clear_rect.center(), 16., colors.hover);
        }
        if clear.has_focus() {
            widgets::focus_ring(ui, clear_rect.shrink(5.), 17., color);
        }
        widgets::paint_icon(ui, clear_rect.center(), Icon::Close, colors.muted, 8.);
        if clear.on_hover_text(tr("Effacer la recherche")).clicked() {
            query.clear();
            state.indexed_revision = None;
            response.request_focus();
        }
    }
    let label = tr("Rechercher ou ouvrir l’adresse");
    let submit = button(ui, submit_rect, label, "home_search_submit");
    let fill = if submit.is_pointer_button_down_on() {
        color.gamma_multiply(0.8)
    } else if submit.hovered() {
        color.lerp_to_gamma(colors.text, 0.2)
    } else {
        color
    };
    painter.circle_filled(submit_rect.center(), 22., fill);
    widgets::paint_icon(
        ui,
        submit_rect.center(),
        Icon::Arrow,
        colors.accent_text,
        10.,
    );
    if submit.has_focus() {
        widgets::focus_ring(ui, submit_rect.expand(3.), 25., color);
    }
    let enter = response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
    if submit.on_hover_text(label).clicked() || enter {
        if query.trim().is_empty() {
            response.request_focus();
        } else {
            return Some(query.trim().to_owned());
        }
    }
    None
}

fn shortcuts(
    ui: &mut egui::Ui,
    size: &LayoutSize,
    favorites: &[HomeFavorite],
    matches: &[usize],
    icons: &SiteIcons,
    colors: Palette,
    action: &mut Option<HomeAction>,
) {
    let header = block(ui, size.width, 44.);
    let p = ui.painter();
    p.text(
        header.left_center(),
        Align2::LEFT_CENTER,
        if matches.is_empty() || size.width < 330. {
            tr("Vos favoris")
        } else {
            tr("Dans vos favoris")
        },
        theme::strong(16.),
        colors.text,
    );
    let all = Rect::from_min_size(
        header.right_top() - egui::vec2(119., 0.),
        egui::vec2(119., 44.),
    );
    if quick_link(
        ui,
        all,
        tr("Tout afficher"),
        Icon::ChevronRight,
        true,
        colors,
    ) {
        *action = Some(HomeAction::ShowFavorites);
    }
    ui.add_space(6.);
    let count = if matches.is_empty() {
        favorites.len().min(MAX_FAVORITES)
    } else {
        matches.len()
    };
    let cell = (size.width + GAP) / size.columns.min(count + 1) as f32;
    for start in (0..=count).step_by(size.columns) {
        if start > 0 {
            ui.add_space(GAP);
        }
        let row = block(ui, size.width, size.tile);
        for index in start..(start + size.columns).min(count + 1) {
            let at = row.left_top() + egui::vec2((index - start) as f32 * cell, 0.);
            let rect = Rect::from_min_size(at, egui::vec2(cell - GAP, size.tile));
            if index == count {
                if add_tile(ui, rect, colors) {
                    *action = Some(HomeAction::AddFavorite);
                }
            } else {
                let key = matches.get(index).copied().unwrap_or(index);
                if let Some(item) = favorites.get(key) {
                    if favorite_tile(ui, rect, item, key, icons, colors) {
                        *action = Some(HomeAction::Navigate(item.url.clone()));
                    }
                }
            }
        }
    }
}

fn tile(ui: &egui::Ui, response: &egui::Response, colors: Palette, add: bool) {
    let rect = response.rect;
    let hover = response.hovered() || response.has_focus();
    let fill = if response.is_pointer_button_down_on() {
        colors.pressed
    } else if hover {
        colors.hover
    } else if add {
        colors.panel.gamma_multiply(0.55)
    } else {
        colors.panel.lerp_to_gamma(colors.card, 0.30)
    };
    ui.painter().rect_filled(rect, 16., fill);
    ui.painter().rect_stroke(
        rect,
        16.,
        Stroke::new(
            1.0_f32,
            if hover {
                colors.accent
            } else if add {
                colors.border
            } else {
                colors.border_subtle
            },
        ),
        egui::StrokeKind::Inside,
    );
    if response.has_focus() {
        widgets::focus_ring(ui, rect, 16., accent(colors));
    }
}

fn add_tile(ui: &egui::Ui, rect: Rect, colors: Palette) -> bool {
    let label = tr("Ajouter un favori");
    let response = button(ui, rect, label, "home_add_favorite");
    tile(ui, &response, colors, true);
    let ink = if response.hovered() {
        colors.text
    } else {
        colors.muted
    };
    let text = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::body(13.), ink);
    let left = rect.center().x - (text.size().x + 28.) * 0.5;
    widgets::paint_icon(
        ui,
        egui::pos2(left + 8., rect.center().y),
        Icon::Plus,
        ink,
        8.,
    );
    ui.painter().galley(
        egui::pos2(left + 28., rect.center().y - text.size().y * 0.5),
        text,
        ink,
    );
    response.clicked()
}

fn favorite_tile(
    ui: &egui::Ui,
    rect: Rect,
    favorite: &HomeFavorite,
    index: usize,
    icons: &SiteIcons,
    colors: Palette,
) -> bool {
    let title = match favorite.title.trim() {
        "" => tr("Favori"),
        title => title,
    };
    let response = button(ui, rect, title, ("home_favorite", index));
    tile(ui, &response, colors, false);
    let center = rect.left_center() + egui::vec2(34., 0.);
    let address = favorite
        .url
        .split_once("://")
        .map_or(favorite.url.as_str(), |(_, tail)| tail);
    let domain = address.split(['/', '?', '#']).next().unwrap_or(address);
    let domain = domain.strip_prefix("www.").unwrap_or(domain);
    let p = ui.painter();
    let symbol = Rect::from_center_size(center, Vec2::splat(40.));
    p.rect_filled(symbol, 12., colors.input);
    if !icons.paint(ui, symbol.shrink(8.), favorite.favicon.as_ref()) {
        let initial: String = title.chars().next().unwrap_or('F').to_uppercase().collect();
        let tint = if theme::relative_luminance(colors.input) > 0.18 {
            colors.accent
        } else {
            const TINTS: [Color32; 5] = [
                Color32::from_rgb(119, 231, 210),
                Color32::from_rgb(157, 181, 255),
                Color32::from_rgb(237, 191, 131),
                Color32::from_rgb(202, 166, 255),
                Color32::from_rgb(151, 219, 255),
            ];
            let tone = domain
                .bytes()
                .fold(0usize, |n, b| n.wrapping_mul(31).wrapping_add(b as usize));
            TINTS[tone % TINTS.len()]
        };
        p.rect_filled(symbol, 12., tint.gamma_multiply(0.13));
        p.text(
            center,
            Align2::CENTER_CENTER,
            initial,
            theme::strong(18.),
            tint,
        );
    }
    let text = |dy, s: &str, font, ink| {
        let top = egui::pos2(rect.left() + 66., rect.center().y + dy - 10.);
        let area = Rect::from_min_size(top, egui::vec2(rect.width() - 80., 20.));
        widgets::paint_elided_text(ui, area, s, font, ink);
    };
    text(-10., title, theme::strong(14.), colors.text);
    text(10., domain, theme::body(12.), colors.muted);
    response.on_hover_text(&favorite.url).clicked()
}

fn quick_link(
    ui: &egui::Ui,
    rect: Rect,
    name: &str,
    icon: Icon,
    trailing: bool,
    colors: Palette,
) -> bool {
    let response = button(ui, rect, name, ("home_link", name));
    let ink = if response.hovered() || response.has_focus() {
        colors.text
    } else {
        colors.muted
    };
    let p = ui.painter();
    if response.hovered() || response.has_focus() {
        p.rect_filled(rect.shrink2(egui::vec2(0., 3.)), 12., colors.hover);
    }
    if response.has_focus() {
        widgets::focus_ring(ui, rect, 12., accent(colors));
    }
    let text = p.layout_no_wrap(name.into(), theme::body(13.), ink);
    let x = rect.center().x - (text.size().x + 26.) * 0.5;
    let center = rect.center().y;
    widgets::paint_icon(
        ui,
        egui::pos2(
            if trailing {
                x + text.size().x + 18.
            } else {
                x + 8.
            },
            center,
        ),
        icon,
        ink,
        8.,
    );
    p.galley(
        egui::pos2(
            if trailing { x } else { x + 26. },
            center - text.size().y * 0.5,
        ),
        text,
        ink,
    );
    response.clicked()
}

fn tools(ui: &mut egui::Ui, width: f32, colors: Palette, action: &mut Option<HomeAction>) {
    let links = [
        (
            tr("Historique"),
            Icon::History,
            122.,
            HomeAction::ShowHistory,
        ),
        (
            tr("Téléchargements"),
            Icon::Download,
            163.,
            HomeAction::ShowDownloads,
        ),
        (
            tr("Confidentialité"),
            Icon::Shield,
            146.,
            HomeAction::ShowSecurity,
        ),
    ];
    let gap = 10.;
    let total = links.iter().map(|(_, _, w, _)| w).sum::<f32>() + 2. * gap;
    let stacked = width < total;
    let row = block(ui, width, if stacked { 132. } else { 44. });
    let mut left = row.center().x - total * 0.5;
    for (index, (name, icon, w, intent)) in links.into_iter().enumerate() {
        let rect = if stacked {
            Rect::from_center_size(
                egui::pos2(row.center().x, row.top() + 22. + 44. * index as f32),
                egui::vec2(w, 44.),
            )
        } else {
            Rect::from_min_size(egui::pos2(left, row.top()), egui::vec2(w, 44.))
        };
        if quick_link(ui, rect, name, icon, false, colors) {
            *action = Some(intent);
        }
        left += w + gap;
    }
}
