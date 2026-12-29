use crate::i18n::tr;
use eframe::egui::{self, Color32, FontFamily, FontId, Stroke, TextStyle};

#[path = "appearance.rs"]
mod appearance;
#[path = "appearance_store.rs"]
mod appearance_store;
pub use appearance::Palette;
pub(crate) use appearance::{hex, language_settings, parse_hex, settings as appearance_settings};
pub(super) fn clear_profile_data(ctx: &egui::Context) {
    appearance::clear_profile_data(ctx);
}

/// Context-local palette: cheap, immutable values with no filesystem access.
pub fn colors(ctx: &egui::Context) -> Palette {
    appearance::colors(ctx)
}
pub fn set_colors(ctx: &egui::Context, palette: Palette) -> Result<(), String> {
    appearance::set_colors(ctx, palette)
}
/// Normal startup shares the profiles' installation vault. Test-only explicit
/// initialization keeps its key under the supplied temporary parent.
pub fn initialize_appearance_with_vault(
    ctx: &egui::Context,
    path: std::path::PathBuf,
    vault: genez_infrastructure::AppDataVault,
) -> Result<(), String> {
    appearance::initialize_with_vault(ctx, path, vault)
}
pub fn discover_appearance_path() -> Result<std::path::PathBuf, String> {
    appearance_store::discover_path()
}
pub fn flush_appearance(ctx: &egui::Context, timeout: std::time::Duration) -> Result<(), String> {
    appearance::flush(ctx, timeout)
}

// UIX Graphite native foundations, independent of site security.
// Browser-owned colours stay independent of web styles and security policy.
pub const BG: Color32 = Color32::from_rgb(0x03, 0x06, 0x09);
pub const TOOLBAR: Color32 = Color32::from_rgb(0x0C, 0x11, 0x17);
pub const PANEL: Color32 = Color32::from_rgb(0x15, 0x1B, 0x22);
pub const CARD: Color32 = Color32::from_rgb(0x1B, 0x23, 0x2B);
pub const TEXT: Color32 = Color32::from_rgb(0xED, 0xF4, 0xF2);
pub const MUTED: Color32 = Color32::from_rgb(0xA0, 0xB2, 0xB1);
pub const DISABLED: Color32 = Color32::from_rgb(0x79, 0x8F, 0x8F);
pub const ACCENT: Color32 = Color32::from_rgb(0xB8, 0xCF, 0xD4);
// Opaque equivalents keep these quiet surfaces consistent across desktop and
// CPU exports, without stacking translucent colours over the page.
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(0x21, 0x2B, 0x30);
pub const SELECTION: Color32 = Color32::from_rgb(0x32, 0x45, 0x4C);
pub const BORDER: Color32 = Color32::from_rgb(0x35, 0x3B, 0x41);
pub const CYAN: Color32 = ACCENT;
pub const HOVER: Color32 = Color32::from_rgb(0x29, 0x31, 0x38);
pub const ACTIVE: Color32 = Color32::from_rgb(0x32, 0x3D, 0x45);
pub const ICON_SIZE: f32 = 20.0;
pub const ICON_STROKE: f32 = 1.8;
pub const CONTROL_SIZE: f32 = ICON_TARGET;
pub const ANIMATION_TIME: f32 = MOTION_FAST;
// Keep the original semantic names for the settings and analysis adapters.
pub const MINT: Color32 = LIVE;
pub const MINT_DARK: Color32 = ACCENT_SOFT;
pub const AMBER: Color32 = Color32::from_rgb(0xE7, 0xC5, 0x86);
pub const RED: Color32 = Color32::from_rgb(0xFF, 0xAB, 0x9E);

pub const INPUT: Color32 = Color32::from_rgb(0x08, 0x0D, 0x12);
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(0x24, 0x2A, 0x30);
pub const LIVE: Color32 = Color32::from_rgb(0x7E, 0xE6, 0xAA);
pub const DANGER_BG: Color32 = Color32::from_rgb(0x30, 0x20, 0x1F);
pub const DANGER: Color32 = Color32::from_rgb(0xE9, 0x50, 0x59);
pub const ERROR_BG: Color32 = DANGER_BG;
pub const ERROR_BORDER: Color32 = Color32::from_rgb(0x6B, 0x3B, 0x35);
pub const RADIUS_CONTROL: u8 = 14;
pub const RADIUS_FIELD: u8 = RADIUS_CONTROL;
pub const RADIUS_PANEL: u8 = 24;
pub const RADIUS_DIALOG: u8 = 28;
pub const ICON_TARGET: f32 = 44.0;
pub const MOTION_FAST: f32 = 0.160;
pub const MOTION_BASE: f32 = 0.260;
pub const MOTION_COMPOSITION: f32 = 0.380;
pub const MOTION_SHEET_ENTER: f32 = 0.360;
pub const MOTION_SHEET_EXIT: f32 = 0.220;
pub const FORM_WIDTH: f32 = 680.0;

#[derive(Clone, Copy, Default)]
struct Presentation {
    language: crate::i18n::Language,
    reduced_motion: bool,
    performance: bool,
}
fn preferences(ctx: &egui::Context) -> Presentation {
    ctx.data(|data| data.get_temp(egui::Id::new("genez_presentation")))
        .unwrap_or_default()
}
pub fn body(size: f32) -> FontId {
    FontId::proportional(size)
}
pub fn strong(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("genez-body-strong".into()))
}
pub fn heading(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("genez-display".into()))
}
fn fonts() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    for (name, bytes) in [
        (
            "dm-latin",
            include_bytes!("../assets/design-system/fonts/dm-sans-latin-400.ttf").as_slice(),
        ),
        (
            "dm-ext",
            include_bytes!("../assets/design-system/fonts/dm-sans-latin-ext-400.ttf").as_slice(),
        ),
        (
            "dm-strong",
            include_bytes!("../assets/design-system/fonts/dm-sans-latin-600.ttf").as_slice(),
        ),
        (
            "dm-ext-strong",
            include_bytes!("../assets/design-system/fonts/dm-sans-latin-ext-600.ttf").as_slice(),
        ),
        (
            "manrope",
            include_bytes!("../assets/design-system/fonts/manrope-latin-600.ttf").as_slice(),
        ),
        (
            "manrope-ext",
            include_bytes!("../assets/design-system/fonts/manrope-latin-ext-600.ttf").as_slice(),
        ),
    ] {
        fonts
            .font_data
            .insert(name.into(), egui::FontData::from_static(bytes).into());
    }
    let family = |names: &[&str]| -> Vec<String> {
        names
            .iter()
            .map(|name| (*name).into())
            .chain(fallback.iter().cloned())
            .collect()
    };
    fonts
        .families
        .insert(FontFamily::Proportional, family(&["dm-latin", "dm-ext"]));
    fonts.families.insert(
        FontFamily::Name("genez-body-strong".into()),
        family(&["dm-strong", "dm-ext-strong", "dm-latin", "dm-ext"]),
    );
    fonts.families.insert(
        FontFamily::Name("genez-display".into()),
        family(&["manrope", "manrope-ext", "dm-latin", "dm-ext"]),
    );
    fonts
}

pub fn install(ctx: &egui::Context) {
    let initialized = ctx
        .data(|data| data.get_temp::<bool>(egui::Id::new("genez_fonts_installed")))
        .unwrap_or(false);
    if !initialized {
        ctx.set_fonts(fonts());
        let enabled =
            |name| std::env::var(name).is_ok_and(|value| matches!(value.as_str(), "1" | "true"));
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("genez_fonts_installed"), true);
            // A caller may set a preference before fonts are installed.
            // Environment values supply defaults, never replace that state.
            let presentation_id = egui::Id::new("genez_presentation");
            if data.get_temp::<Presentation>(presentation_id).is_none() {
                data.insert_temp(
                    presentation_id,
                    Presentation {
                        reduced_motion: enabled("GENEZ_REDUCED_MOTION"),
                        performance: enabled("GENEZ_UI_PERFORMANCE"),
                        language: Default::default(),
                    },
                );
            }
        });
    }
    let prefs = preferences(ctx);
    let palette = colors(ctx);
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = palette.toolbar;
    visuals.window_fill = palette.panel;
    visuals.extreme_bg_color = palette.input;
    visuals.faint_bg_color = palette.card;
    visuals.code_bg_color = palette.input;
    visuals.warn_fg_color = palette.warning;
    visuals.error_fg_color = palette.error;
    visuals.override_text_color = Some(palette.text);
    visuals.selection.bg_fill = palette.selection;
    visuals.selection.stroke = Stroke::new(1.0_f32, palette.text);
    visuals.text_cursor.stroke = Stroke::new(1.5_f32, palette.accent);
    visuals.hyperlink_color = palette.accent;
    visuals.window_corner_radius = RADIUS_DIALOG.into();
    visuals.menu_corner_radius = RADIUS_PANEL.into();
    visuals.window_shadow = if prefs.performance {
        egui::epaint::Shadow::NONE
    } else {
        egui::epaint::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(56),
        }
    };
    visuals.popup_shadow = visuals.window_shadow;
    visuals.window_stroke = Stroke::new(1.0_f32, palette.border);
    visuals.widgets.noninteractive.bg_fill = palette.panel;
    visuals.widgets.noninteractive.weak_bg_fill = palette.panel;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, palette.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, palette.muted);
    visuals.widgets.noninteractive.corner_radius = 255.into();
    visuals.widgets.inactive.bg_fill = palette.card;
    visuals.widgets.inactive.weak_bg_fill = palette.card;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, palette.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, palette.text);
    visuals.widgets.inactive.corner_radius = 255.into();
    visuals.widgets.hovered.bg_fill = palette.hover;
    visuals.widgets.hovered.weak_bg_fill = palette.hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, palette.border);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, palette.text);
    visuals.widgets.hovered.corner_radius = 255.into();
    visuals.widgets.active.bg_fill = palette.pressed;
    visuals.widgets.active.weak_bg_fill = palette.pressed;
    visuals.widgets.active.bg_stroke = Stroke::new(2.0_f32, palette.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, palette.text);
    visuals.widgets.active.corner_radius = 255.into();
    visuals.widgets.open.bg_fill = palette.pressed;
    visuals.widgets.open.weak_bg_fill = palette.pressed;
    visuals.widgets.open.bg_stroke = Stroke::new(2.0_f32, palette.accent);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, palette.text);
    visuals.widgets.open.corner_radius = 255.into();
    ctx.set_visuals(visuals);
    let mut style = (*ctx.style()).clone();
    style.animation_time = ANIMATION_TIME;
    style.scroll_animation = egui::style::ScrollAnimation::duration(ANIMATION_TIME);
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(16.0, 10.0);
    style.spacing.interact_size.y = CONTROL_SIZE;
    style.spacing.window_margin = egui::Margin::same(24);
    style.spacing.menu_margin = egui::Margin::same(12);
    style.spacing.scroll.bar_width = 8.0;
    style.spacing.scroll.floating_width = 4.0;
    for (kind, size) in [
        (TextStyle::Heading, 25.0),
        (TextStyle::Body, 14.0),
        (TextStyle::Button, 13.0),
        (TextStyle::Small, 12.0),
        (TextStyle::Monospace, 12.0),
    ] {
        let font = match &kind {
            TextStyle::Heading => heading(size),
            TextStyle::Monospace => FontId::monospace(size),
            _ => body(size),
        };
        style.text_styles.insert(kind, font);
    }
    ctx.set_style(style);
    set_reduced_motion(ctx, prefs.reduced_motion);
}

/// All browser-owned state transitions use the same preference. This changes
/// presentation only; the visited page retains its own animation preferences.
pub fn motion_time(ctx: &egui::Context) -> f32 {
    ctx.style().animation_time
}

/// The application supplies the preference because egui 0.31 does not expose
/// the desktop's reduced-motion setting. No desktop process is polled here.
pub fn set_reduced_motion(ctx: &egui::Context, reduced: bool) {
    let mut prefs = preferences(ctx);
    prefs.reduced_motion = reduced;
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("genez_presentation"), prefs));
    let duration = if reduced { 0.0 } else { ANIMATION_TIME };
    ctx.style_mut(|style| {
        style.animation_time = duration;
        style.scroll_animation = if reduced {
            egui::style::ScrollAnimation::none()
        } else {
            egui::style::ScrollAnimation::duration(MOTION_BASE)
        };
    });
    ctx.request_repaint();
}

pub fn card() -> egui::Frame {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(RADIUS_PANEL)
        .inner_margin(20)
}

pub(crate) fn relative_luminance(color: Color32) -> f32 {
    let rgb = egui::Rgba::from(color);
    0.2126 * rgb.r() + 0.7152 * rgb.g() + 0.0722 * rgb.b()
}

/// A custom light panel may still have the dark palette's pale error text.
pub(crate) fn error_ink(preferred: Color32, surface: Color32) -> Color32 {
    let background = relative_luminance(surface) + 0.05;
    for ink in [preferred, Color32::from_rgb(162, 34, 45), Color32::WHITE] {
        let text = relative_luminance(ink) + 0.05;
        if text.max(background) / text.min(background) >= 4.5 {
            return ink;
        }
    }
    Color32::BLACK
}

pub fn card_for(ctx: &egui::Context) -> egui::Frame {
    let palette = colors(ctx);
    card()
        .fill(palette.panel)
        .stroke(Stroke::new(1.0_f32, palette.border_subtle))
}

pub fn description(ui: &mut egui::Ui, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .size(13.0)
            .line_height(Some(19.5))
            .color(colors(ui.ctx()).muted),
    );
}

pub fn bytes(value: u64) -> String {
    if value < 1024 {
        tr_format!("{value} o", "{value} B")
    } else if value < 1024 * 1024 {
        tr_format!("{:.1} Ko", "{:.1} KiB", value as f64 / 1024.0)
    } else {
        tr_format!("{:.1} Mo", "{:.1} MiB", value as f64 / (1024.0 * 1024.0))
    }
}

pub(crate) fn language(ctx: &egui::Context) -> crate::i18n::Language {
    preferences(ctx).language
}

pub(super) fn set_language(ctx: &egui::Context, language: crate::i18n::Language) {
    let mut prefs = preferences(ctx);
    prefs.language = language;
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("genez_presentation"), prefs));
    ctx.request_repaint();
}

pub fn reduced_motion(ctx: &egui::Context) -> bool {
    preferences(ctx).reduced_motion
}
pub fn performance_mode(ctx: &egui::Context) -> bool {
    preferences(ctx).performance
}
pub fn set_performance_mode(ctx: &egui::Context, performance: bool) {
    let mut prefs = preferences(ctx);
    prefs.performance = performance;
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("genez_presentation"), prefs));
    install(ctx);
}
pub fn presentation_settings(ui: &mut egui::Ui) {
    ui.label(egui::RichText::new(tr("Affichage")).font(heading(16.0)));
    description(
        ui,
        if colors(ui.ctx()) == Palette::default() {
            tr("Graphite · DM Sans et Manrope · préférences propres à cette fenêtre.")
        } else {
            tr("Couleurs personnalisées · DM Sans et Manrope · préférences propres à cette fenêtre.")
        },
    );
    let mut reduced = reduced_motion(ui.ctx());
    let mut performance = performance_mode(ui.ctx());
    if crate::widgets::settings_switch(ui, &mut reduced, tr("Réduire les animations")).changed() {
        set_reduced_motion(ui.ctx(), reduced);
    }
    if crate::widgets::settings_switch(ui, &mut performance, tr("Mode performance")).changed() {
        set_performance_mode(ui.ctx(), performance);
    }
    description(ui, tr("Le mode performance retire ombres et décor. L’affichage ne change pas la protection des sites."));
}

#[cfg(test)]
mod tests {
    use super::*;
    fn luminance(color: Color32) -> f64 {
        let linear = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
    }
    #[test]
    fn explicit_presentation_preferences_survive_the_first_font_installation() {
        let ctx = egui::Context::default();
        set_performance_mode(&ctx, true);
        assert!(performance_mode(&ctx));
        assert_eq!(
            ctx.style().visuals.window_shadow,
            egui::epaint::Shadow::NONE
        );
        install(&ctx);
        assert!(performance_mode(&ctx));

        let ctx = egui::Context::default();
        set_reduced_motion(&ctx, true);
        install(&ctx);
        assert!(reduced_motion(&ctx));
        assert_eq!(motion_time(&ctx), 0.0);
    }
    #[test]
    fn menu_warnings_stay_legible_with_custom_and_mixed_palettes() {
        for surface in (0..=255)
            .map(Color32::from_gray)
            .chain([PANEL, ERROR_BG, HOVER])
        {
            let ink = error_ink(RED, surface);
            let fg = luminance(ink) + 0.05;
            let bg = luminance(surface) + 0.05;
            assert!(fg.max(bg) / fg.min(bg) >= 4.5);
        }
    }
    #[test]
    fn reading_and_semantic_text_remain_legible_on_native_surfaces() {
        for background in [BG, TOOLBAR, PANEL, CARD, INPUT, HOVER, ACTIVE, ACCENT_SOFT] {
            for ink in [TEXT, MUTED, ACCENT, LIVE, AMBER, RED] {
                let contrast = (luminance(ink) + 0.05) / (luminance(background) + 0.05);
                assert!(contrast >= 4.5, "{ink:?} on {background:?}: {contrast}");
            }
        }
    }
    #[test]
    fn display_preferences_and_font_roles_survive_reinstallation() {
        let ctx = egui::Context::default();
        install(&ctx);
        set_reduced_motion(&ctx, true);
        set_performance_mode(&ctx, true);
        install(&ctx);
        assert!(reduced_motion(&ctx));
        assert!(performance_mode(&ctx));
        assert_eq!(motion_time(&ctx), 0.0);
        assert_eq!(
            ctx.style().visuals.window_shadow,
            egui::epaint::Shadow::NONE
        );
        assert_eq!(
            ctx.style().text_styles[&TextStyle::Monospace].family,
            FontFamily::Monospace
        );
        assert_eq!(ctx.style().text_styles[&TextStyle::Heading], heading(25.0));
        set_reduced_motion(&ctx, false);
        assert_eq!(motion_time(&ctx), MOTION_FAST);
    }
}
