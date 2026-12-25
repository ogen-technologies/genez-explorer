//! Browser-owned colors and their editable draft. No profile or site state.
use crate::i18n::tr;
use eframe::egui::{self, Color32, RichText, Stroke};
use std::{
    path::PathBuf,
    sync::{mpsc, Arc, Condvar, Mutex},
    time::Duration,
};

use super::appearance_store::{Appearance, AppearanceStore};
use crate::i18n::Language;

macro_rules! palette {
    ($( $field:ident: $variant:ident = $default:expr => ($group:literal, $label:literal) ),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct Palette { $(pub $field: Color32,)+ }
        impl Default for Palette { fn default() -> Self { Self { $($field: $default,)+ } } }
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(super) enum ColorRole { $($variant,)+ }
        impl ColorRole {
            pub(super) const ALL: &'static [Self] = &[$(Self::$variant,)+];
            pub(super) fn key(self) -> &'static str { match self { $(Self::$variant => stringify!($field),)+ } }
            fn group(self) -> &'static str { match self { $(Self::$variant => $group,)+ } }
            fn label(self) -> &'static str { tr(match self { $(Self::$variant => $label,)+ }) }
            pub(super) fn get(self, palette: Palette) -> Color32 { match self { $(Self::$variant => palette.$field,)+ } }
            pub(super) fn set(self, palette: &mut Palette, value: Color32) { match self { $(Self::$variant => palette.$field = value,)+ } }
        }
    }
}

palette! {
    background: Background = super::BG => ("Surfaces", "Fond de l’application"),
    toolbar: Toolbar = super::TOOLBAR => ("Surfaces", "Barre de navigation"),
    panel: Panel = super::PANEL => ("Surfaces", "Panneaux et dialogues"),
    card: Card = super::CARD => ("Surfaces", "Cartes et contrôles"),
    input: Input = super::INPUT => ("Surfaces", "Champs de saisie"),
    text: Text = super::TEXT => ("Texte et interactions", "Texte principal"),
    muted: Muted = super::MUTED => ("Texte et interactions", "Texte secondaire"),
    disabled: Disabled = super::DISABLED => ("Texte et interactions", "Éléments indisponibles"),
    accent: Accent = super::CYAN => ("Texte et interactions", "Accent et focus"),
    accent_text: AccentText = super::BG => ("Texte et interactions", "Texte sur l’accent"),
    rail_selected: RailSelected = super::MINT_DARK => ("Texte et interactions", "Navigation sélectionnée"),
    rail_selected_text: RailSelectedText = super::TEXT => ("Texte et interactions", "Texte de la navigation sélectionnée"),
    hover: Hover = super::HOVER => ("Texte et interactions", "Survol"),
    pressed: Pressed = super::ACTIVE => ("Texte et interactions", "Contrôle pressé"),
    border: Border = super::BORDER => ("Texte et interactions", "Bordures"),
    border_subtle: BorderSubtle = super::BORDER_SUBTLE => ("Texte et interactions", "Bordures discrètes"),
    selection: Selection = super::SELECTION => ("Texte et interactions", "Sélection de texte"),
    activity: Activity = super::MINT => ("États", "Activité réelle"),
    activity_text: ActivityText = super::BG => ("États", "Curseur des contrôles actifs"),
    activity_background: ActivityBackground = Color32::from_rgb(0x18, 0x35, 0x28) => ("États", "Fond d’activité"),
    warning: Warning = super::AMBER => ("États", "Avertissement"),
    error: Error = super::RED => ("États", "Texte d’erreur"),
    error_background: ErrorBackground = super::ERROR_BG => ("États", "Fond d’erreur"),
    error_border: ErrorBorder = super::ERROR_BORDER => ("États", "Bordure d’erreur"),
    danger: Danger = super::DANGER => ("États", "Action destructive"),
    danger_text: DangerText = super::BG => ("États", "Texte de l’action destructive"),
}

impl Palette {
    pub(super) fn validate(self) -> Result<(), String> {
        for role in ColorRole::ALL {
            if role.get(self).a() != 255 {
                return Err(tr_format!(
                    "{} doit être une couleur RGB opaque.",
                    "{} must be an opaque RGB color.",
                    role.label()
                ));
            }
        }
        Ok(())
    }
}

pub(crate) fn hex(color: Color32) -> String {
    format!("#{:02X}{:02X}{:02X}", color.r(), color.g(), color.b())
}

pub(crate) fn parse_hex(value: &str) -> Result<Color32, String> {
    let value = value.trim().strip_prefix('#').unwrap_or(value.trim());
    if value.len() != 6 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(tr("Utilisez six chiffres HEX, par exemple #B8CFD4.").into());
    }
    let channel = |offset| {
        u8::from_str_radix(&value[offset..offset + 2], 16)
            .map_err(|_| tr("Couleur HEX invalide.").to_owned())
    };
    Ok(Color32::from_rgb(channel(0)?, channel(2)?, channel(4)?))
}

/// Drop private editor state and retained panel snapshots on a profile boundary.
/// Appearance settings and their writer are shared by the installation.
pub(super) fn clear_profile_data(ctx: &egui::Context) {
    let initialized = egui::Id::new("genez_appearance_initialized");
    let prefs = super::preferences(ctx);
    ctx.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
        let data = &mut m.data;
        let worker = data.get_temp::<Arc<SaveWorker>>(worker_id());
        let palette = data.get_temp::<Palette>(palette_id());
        let loaded = data.get_temp::<bool>(initialized);
        data.clear();
        if let Some(worker) = worker {
            data.insert_temp(worker_id(), worker);
        }
        if let Some(palette) = palette {
            data.insert_temp(palette_id(), palette);
        }
        if let Some(loaded) = loaded {
            data.insert_temp(initialized, loaded);
        }
        data.insert_temp(egui::Id::new("genez_presentation"), prefs);
    });
}

fn palette_id() -> egui::Id {
    egui::Id::new("genez_palette")
}
fn worker_id() -> egui::Id {
    egui::Id::new("genez_appearance_worker")
}
fn editor_id() -> egui::Id {
    egui::Id::new("genez_appearance_editor")
}

pub(super) fn colors(ctx: &egui::Context) -> Palette {
    ctx.data(|data| data.get_temp(palette_id()))
        .unwrap_or_default()
}

pub(super) fn set_colors(ctx: &egui::Context, palette: Palette) -> Result<(), String> {
    palette.validate()?;
    crate::branding::update_window_icon(ctx, colors(ctx).background, palette.background);
    ctx.data_mut(|data| data.insert_temp(palette_id(), palette));
    super::install(ctx);
    ctx.request_repaint();
    Ok(())
}

#[derive(Clone, Default)]
enum SaveStatus {
    #[default]
    Idle,
    Pending,
    LoadFailed(String),
    Complete(Result<(), String>),
}
struct SaveRequest {
    settings: Appearance,
    repaint: egui::Context,
}
struct SaveWorker {
    requests: mpsc::SyncSender<SaveRequest>,
    status: Arc<Mutex<SaveStatus>>,
    completed: Arc<Condvar>,
}
impl SaveWorker {
    fn new(store: AppearanceStore) -> Result<Arc<Self>, String> {
        let (requests, receiver) = mpsc::sync_channel::<SaveRequest>(1);
        let status = Arc::new(Mutex::new(SaveStatus::Idle));
        let completed = status.clone();
        let changed = Arc::new(Condvar::new());
        let acknowledged = changed.clone();
        std::thread::Builder::new()
            .name("genez-appearance".into())
            .spawn(move || {
                // The idle worker owns no Context. Dropping its sender therefore
                // releases the thread even in headless tests, without a cycle.
                while let Ok(request) = receiver.recv() {
                    let result = store.save(request.settings);
                    if let Ok(mut status) = completed.lock() {
                        *status = SaveStatus::Complete(result);
                    }
                    acknowledged.notify_all();
                    request.repaint.request_repaint();
                }
            })
            .map_err(|_| tr("Impossible de démarrer la sauvegarde de l’apparence.").to_owned())?;
        Ok(Arc::new(Self {
            requests,
            status,
            completed: changed,
        }))
    }
    fn status(&self) -> SaveStatus {
        self.status
            .lock()
            .map(|value| value.clone())
            .unwrap_or_else(|_| {
                SaveStatus::Complete(Err(tr("État de sauvegarde indisponible.").into()))
            })
    }
    fn save(&self, ctx: &egui::Context, settings: Appearance) -> Result<(), String> {
        let mut status = self
            .status
            .lock()
            .map_err(|_| tr("État de sauvegarde indisponible."))?;
        if matches!(*status, SaveStatus::Pending) {
            return Err(tr("Une sauvegarde est déjà en cours.").into());
        }
        *status = SaveStatus::Pending;
        if self
            .requests
            .try_send(SaveRequest {
                settings,
                repaint: ctx.clone(),
            })
            .is_err()
        {
            let error = tr("Le service de sauvegarde est indisponible.").to_owned();
            *status = SaveStatus::Complete(Err(error.clone()));
            self.completed.notify_all();
            return Err(error);
        }
        Ok(())
    }
    fn flush(&self, timeout: Duration) -> Result<(), String> {
        let status = self
            .status
            .lock()
            .map_err(|_| tr("État de sauvegarde indisponible."))?;
        let (status, _) = self
            .completed
            .wait_timeout_while(status, timeout.min(Duration::from_secs(2)), |status| {
                matches!(status, SaveStatus::Pending)
            })
            .map_err(|_| tr("État de sauvegarde indisponible."))?;
        match &*status {
            SaveStatus::Pending => Err(tr(
                "La sauvegarde de l’apparence n’a pas confirmé son écriture avant la fermeture.",
            )
            .into()),
            SaveStatus::Complete(result) => result.clone(),
            SaveStatus::Idle | SaveStatus::LoadFailed(_) => Ok(()),
        }
    }
}

/// Exit-only bounded wait for a real durable-write acknowledgement. No join
/// and no polling: a stalled filesystem cannot keep the window alive forever.
pub(super) fn flush(ctx: &egui::Context, timeout: Duration) -> Result<(), String> {
    ctx.data(|data| data.get_temp::<Arc<SaveWorker>>(worker_id()))
        .map_or(Ok(()), |worker| worker.flush(timeout))
}

/// Only the normal application startup calls this explicit I/O boundary.
/// `None` installs a memory-only appearance; ordinary `install` never reads HOME.
#[cfg(test)]
pub(super) fn initialize(ctx: &egui::Context, path: Option<PathBuf>) -> Result<(), String> {
    initialize_store(ctx, path.map(AppearanceStore::at).transpose()?)
}

pub(super) fn initialize_with_vault(
    ctx: &egui::Context,
    path: PathBuf,
    vault: genez_infrastructure::AppDataVault,
) -> Result<(), String> {
    initialize_store(ctx, Some(AppearanceStore::with_vault(path, vault)?))
}

fn initialize_store(ctx: &egui::Context, store: Option<AppearanceStore>) -> Result<(), String> {
    let initialized = egui::Id::new("genez_appearance_initialized");
    if ctx
        .data(|data| data.get_temp::<bool>(initialized))
        .unwrap_or(false)
    {
        return Ok(());
    }
    let mut load_error = None;
    let (settings, worker) = match store {
        Some(store) => {
            let settings = match store.load() {
                Ok(settings) => settings.unwrap_or_default(),
                Err(error) => {
                    load_error = Some(error);
                    Appearance::default()
                }
            };
            let worker = SaveWorker::new(store)?;
            if let Some(error) = &load_error {
                if let Ok(mut status) = worker.status.lock() {
                    *status = SaveStatus::LoadFailed(error.clone());
                }
            }
            (settings, Some(worker))
        }
        None => (Appearance::default(), None),
    };
    set_colors(ctx, settings.palette)?;
    super::set_language(ctx, settings.language);
    ctx.data_mut(|data| {
        if let Some(worker) = worker {
            data.insert_temp(worker_id(), worker);
        }
        data.insert_temp(initialized, true);
    });
    load_error.map_or(Ok(()), Err)
}

#[derive(Clone)]
struct PaletteEditor {
    palette: Palette,
    fields: Vec<String>,
    message: Option<String>,
}
impl Default for PaletteEditor {
    fn default() -> Self {
        Self::new(Palette::default())
    }
}
impl PaletteEditor {
    fn new(palette: Palette) -> Self {
        Self {
            palette,
            fields: ColorRole::ALL
                .iter()
                .map(|role| hex(role.get(palette)))
                .collect(),
            message: None,
        }
    }
    fn replace(&mut self, palette: Palette) {
        *self = Self::new(palette);
    }
    fn draft(&self) -> Result<Palette, String> {
        let mut palette = self.palette;
        for (role, value) in ColorRole::ALL.iter().zip(&self.fields) {
            role.set(
                &mut palette,
                parse_hex(value).map_err(|error| format!("{} : {error}", role.label()))?,
            );
        }
        palette.validate()?;
        Ok(palette)
    }
}

fn preview(ui: &mut egui::Ui, palette: Palette) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 132.0),
        egui::Sense::hover(),
    );
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 14.0, palette.background);
    painter.rect_filled(
        egui::Rect::from_min_max(rect.min, egui::pos2(rect.right(), rect.top() + 28.0)),
        14.0,
        palette.toolbar,
    );
    let card = egui::Rect::from_min_max(
        rect.min + egui::vec2(12.0, 40.0),
        rect.max - egui::vec2(12.0, 12.0),
    );
    painter.rect_filled(card, 14.0, palette.card);
    painter.text(
        card.min + egui::vec2(12.0, 12.0),
        egui::Align2::LEFT_TOP,
        tr("Texte principal"),
        super::strong(14.0),
        palette.text,
    );
    painter.text(
        card.min + egui::vec2(12.0, 36.0),
        egui::Align2::LEFT_TOP,
        tr("Texte secondaire"),
        super::body(12.0),
        palette.muted,
    );
    let sample = egui::Rect::from_min_size(
        egui::pos2(card.right() - 84.0, card.center().y - 18.0),
        egui::vec2(72.0, 36.0),
    );
    if card.width() >= 280.0 {
        painter.rect_filled(sample, 18.0, palette.accent);
        painter.text(
            sample.center(),
            egui::Align2::CENTER_CENTER,
            "Accent",
            super::strong(12.0),
            palette.accent_text,
        );
    }
    painter.rect_stroke(
        rect,
        14.0,
        Stroke::new(1.0_f32, palette.border),
        egui::StrokeKind::Inside,
    );
}

/// Save the selected language with the *applied* colors. An unfinished HEX
/// edit remains private to the palette editor until its own Apply action.
pub(crate) fn language_settings(ui: &mut egui::Ui, compact: bool) {
    let help = tr("Pour tous les profils. Les langues envoyées aux sites restent inchangées.");
    let ctx = ui.ctx().clone();
    let worker = ctx.data(|d| d.get_temp::<Arc<SaveWorker>>(worker_id()));
    let status = worker.as_ref().map_or(SaveStatus::Idle, |w| w.status());
    let selected = super::language(&ctx);
    let colors = colors(&ctx);
    ui.label(RichText::new(tr("Langue de l’interface")).font(super::heading(16.)))
        .on_hover_text(help);
    ui.add_space(4.);
    let width = ((ui.available_width() - 8.) / 2.).clamp(94., 164.);
    ui.add_enabled_ui(!matches!(status, SaveStatus::Pending), |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.;
            for (language, name) in [
                (Language::French, "Français"),
                (Language::English, "English"),
            ] {
                let active = selected == language;
                let ink = if active {
                    colors.accent_text
                } else {
                    colors.text
                };
                let fill = if active { colors.accent } else { colors.card };
                let response = ui.add(
                    egui::Button::new(RichText::new(name).color(ink).font(super::strong(14.)))
                        .selected(active)
                        .corner_radius(22)
                        .fill(fill)
                        .min_size(egui::vec2(width, 44.))
                        .stroke(Stroke::new(
                            1.0_f32,
                            if active { colors.accent } else { colors.border },
                        )),
                );
                if response.has_focus() || response.hovered() {
                    crate::widgets::focus_ring(ui, response.rect.expand(2.), 24., colors.accent);
                }
                if response.clicked() && !active {
                    super::set_language(&ctx, language);
                    if let Some(worker) = &worker {
                        // The worker reports both scheduling and disk failures.
                        let _ = worker.save(
                            &ctx,
                            Appearance {
                                palette: colors,
                                language,
                            },
                        );
                    }
                }
            }
        });
    });
    if !compact {
        super::description(ui, help);
    }
    if matches!(
        status,
        SaveStatus::Complete(Err(_)) | SaveStatus::LoadFailed(_)
    ) {
        ui.colored_label(
            colors.error,
            tr("Impossible d’enregistrer les préférences."),
        );
        if crate::widgets::secondary(ui, tr("Réessayer")).clicked() {
            if let Some(worker) = worker {
                let _ = worker.save(
                    &ctx,
                    Appearance {
                        palette: colors,
                        language: selected,
                    },
                );
            }
        }
    }
}

pub(crate) fn settings(ui: &mut egui::Ui, navigation: impl FnOnce(&mut egui::Ui)) {
    let ctx = ui.ctx().clone();
    let applied = colors(&ctx);
    let worker = ctx.data(|data| data.get_temp::<Arc<SaveWorker>>(worker_id()));
    let status = worker
        .as_ref()
        .map_or(SaveStatus::Idle, |worker| worker.status());
    let pending = matches!(status, SaveStatus::Pending);
    let mut editor = ctx
        .data_mut(|data| data.remove_temp::<PaletteEditor>(editor_id()))
        .unwrap_or_else(|| PaletteEditor::new(applied));
    let compact = ui.available_height() < 480.;
    let help =
        tr("Couleurs communes à tous les profils. Les sites et leur sécurité restent inchangés.");
    ui.label(RichText::new(tr("Couleurs de l’application")).font(super::heading(19.0)))
        .on_hover_text(help);
    if !compact {
        super::description(ui, help);
    }
    ui.add_space(12.0);
    ui.horizontal_wrapped(|ui| {
        if crate::widgets::secondary(ui, tr("Réinitialiser")).clicked() { editor.replace(Palette::default()); }
        if crate::widgets::secondary(ui, tr("Annuler")).clicked() { editor.replace(applied); }
        let draft = editor.draft();
        let retry = matches!(status, SaveStatus::Complete(Err(_)) | SaveStatus::LoadFailed(_));
        ui.add_enabled_ui(!pending && draft.as_ref().is_ok_and(|palette| *palette != applied || retry), |ui| {
            if crate::widgets::primary(ui, tr("Appliquer")).clicked() {
                if let Ok(palette) = draft {
                    match super::set_colors(&ctx, palette) {
                        Ok(()) => {
                            editor.replace(palette);
                            if let Some(worker) = &worker {
                                if let Err(error) = worker.save(&ctx, Appearance {palette, language:super::language(&ctx)}) { editor.message = Some(error); }
                            } else { editor.message = Some(tr("Thème appliqué pour cette exécution ; stockage non initialisé.").into()); }
                        }
                        Err(error) => editor.message = Some(error),
                    }
                }
            }
        });
    });
    let mut details = Vec::new();
    match status {
        SaveStatus::Pending => {
            ui.label(tr("Enregistrement en cours…"));
        }
        SaveStatus::Complete(Ok(())) => {
            ui.label(RichText::new(tr("Préférences enregistrées.")).color(applied.activity));
        }
        SaveStatus::Complete(Err(error)) => {
            let error = tr(&error);
            ui.label(RichText::new(tr("Sauvegarde impossible.")).color(applied.error));
            details.push(tr_format!(
                "Préférences appliquées pour cette session seulement. {error}",
                "Preferences apply to this session only. {error}"
            ));
        }
        SaveStatus::LoadFailed(error) => {
            let error = tr(&error);
            ui.label(RichText::new(tr("Apparence locale non chargée.")).color(applied.error));
            details.push(tr_format!("Apparence locale non chargée : {error} Les couleurs par défaut sont utilisées ; Appliquer permet de les enregistrer.", "Local appearance settings could not be loaded. {error} Default colors are in use. Choose Apply to save them."));
        }
        SaveStatus::Idle => {}
    }
    if let Some(message) = &editor.message {
        details.push(message.clone());
    }
    if let Err(error) = editor.draft() {
        ui.label(RichText::new(tr("Une couleur HEX est invalide.")).color(applied.error));
        details.push(error);
    }
    ui.add_space(12.0);
    // The module supplies finite bounds. Commands stay outside this single
    // scroll owner, including when all color groups or errors are expanded.
    egui::ScrollArea::vertical()
        .id_salt("appearance_editor_body")
        .auto_shrink([false, false])
        .min_scrolled_height(0.0)
        .max_height(ui.available_height().max(0.0))
        .show(ui, |ui| {
            language_settings(ui, compact);
            ui.add_space(10.);
            navigation(ui);
            super::presentation_settings(ui);
            ui.add_space(12.0);
            for detail in &details {
                super::description(ui, detail);
            }
            super::description(ui, tr("Aperçu du brouillon · HEX exact ou sélecteur RGB."));
            preview(ui, editor.palette);
            for group in ["Surfaces", "Texte et interactions", "États"] {
                ui.add_space(12.0);
                egui::CollapsingHeader::new(RichText::new(tr(group)).font(super::heading(16.0)))
                    .id_salt(("appearance_group", group))
                    .default_open(group == "Surfaces")
                    .show(ui, |ui| {
                        for (index, role) in ColorRole::ALL
                            .iter()
                            .enumerate()
                            .filter(|(_, role)| role.group() == group)
                        {
                            ui.push_id(role.key(), |ui| {
                                let label = ui.label(role.label());
                                ui.horizontal(|ui| {
                                    let color = role.get(editor.palette);
                                    let mut rgb = [color.r(), color.g(), color.b()];
                                    if ui
                                        .color_edit_button_srgb(&mut rgb)
                                        .labelled_by(label.id)
                                        .on_hover_text(role.label())
                                        .changed()
                                    {
                                        let color = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                                        role.set(&mut editor.palette, color);
                                        editor.fields[index] = hex(color);
                                    }
                                    let response = crate::widgets::text_field(
                                        ui,
                                        egui::TextEdit::singleline(&mut editor.fields[index])
                                            .id(egui::Id::new(("appearance_hex", role.key())))
                                            .font(egui::FontId::monospace(13.0))
                                            .desired_width(144.0)
                                            .min_size(egui::vec2(0.0, 44.0))
                                            .char_limit(9),
                                    )
                                    .labelled_by(label.id);
                                    if response.changed() {
                                        if let Ok(color) = parse_hex(&editor.fields[index]) {
                                            role.set(&mut editor.palette, color);
                                        }
                                    }
                                });
                                ui.add_space(8.0);
                            });
                        }
                    });
            }
        });
    ctx.data_mut(|data| data.insert_temp(editor_id(), editor));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        render_size(ctx, egui::vec2(800.0, 1100.0), events)
    }
    fn render_size(
        ctx: &egui::Context,
        size: egui::Vec2,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| settings(ui, |_| {}));
            },
        )
    }

    #[test]
    fn short_editor_keeps_all_commands_visible_while_its_color_fields_scroll() {
        let ctx = egui::Context::default();
        super::super::install(&ctx);
        super::super::set_reduced_motion(&ctx, true);
        initialize(&ctx, None).unwrap();
        let size = egui::vec2(384.0, 360.0);
        render_size(&ctx, size, vec![]);
        ctx.data_mut(|data| {
            let editor = data.get_temp_mut_or_default::<PaletteEditor>(editor_id());
            editor.fields[0] = "#112233".into();
            editor.palette.background = Color32::from_rgb(0x11, 0x22, 0x33);
        });
        let before = render_size(&ctx, size, vec![]);
        let labels = ["Réinitialiser", "Annuler", "Appliquer"];
        let targets =
            labels.map(|label| crate::profiles_ui_tests::button_surface_rect(&before, label));
        let field_id = egui::Id::new(("appearance_hex", "background"));
        let field_before = ctx.read_response(field_id).unwrap().rect.top();
        let mut after = render_size(
            &ctx,
            size,
            vec![
                egui::Event::PointerMoved(egui::pos2(180.0, 330.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -1200.0),
                    modifiers: Default::default(),
                },
            ],
        );
        for _ in 0..4 {
            after = render_size(&ctx, size, vec![]);
        }
        assert!(
            ctx.read_response(field_id).unwrap().rect.top() < field_before - 1.0,
            "The body must actually scroll"
        );
        for (index, label) in labels.iter().enumerate() {
            let target = crate::profiles_ui_tests::button_surface_rect(&after, label);
            assert_eq!(
                target, targets[index],
                "Commands must not scroll with the fields"
            );
            assert!(ctx.screen_rect().shrink(7.0).contains_rect(target));
            assert!(target.height() >= 43.5);
            for previous in &targets[..index] {
                assert!(!target.intersects(*previous));
            }
        }
    }
    fn click(ctx: &egui::Context, label: &str) {
        let output = render(ctx, vec![]);
        let center = crate::profiles_ui_tests::button_surface_rect(&output, label).center();
        let output = render(
            ctx,
            vec![
                egui::Event::PointerMoved(center),
                egui::Event::PointerButton {
                    pos: center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
                egui::Event::PointerButton {
                    pos: center,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ],
        );
        assert!(crate::profiles_ui_tests::clicked(&output, label), "{label}");
    }
    fn edit_background(ctx: &egui::Context, value: &str) {
        let id = egui::Id::new(("appearance_hex", "background"));
        assert!(ctx.read_response(id).is_some());
        ctx.memory_mut(|memory| memory.request_focus(id));
        render(
            ctx,
            vec![
                egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers {
                        ctrl: true,
                        command: true,
                        ..Default::default()
                    },
                },
                egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: egui::Modifiers {
                        ctrl: true,
                        command: true,
                        ..Default::default()
                    },
                },
                egui::Event::Text(value.to_owned()),
            ],
        );
        assert_eq!(
            ctx.data(|data| data.get_temp::<PaletteEditor>(editor_id()))
                .unwrap()
                .fields[0],
            value,
            "Native Ctrl+A uses egui's logical command modifier and replaces the whole HEX field"
        );
    }

    #[test]
    fn real_editor_applies_only_explicitly_and_cancel_reset_preserve_the_running_theme() {
        let ctx = egui::Context::default();
        super::super::install(&ctx);
        super::super::set_reduced_motion(&ctx, true);
        initialize(&ctx, None).unwrap();
        render(&ctx, vec![]);
        render(&ctx, vec![]);
        edit_background(&ctx, "#112233");
        assert_eq!(colors(&ctx), Palette::default());
        let draft = ctx
            .data(|data| data.get_temp::<PaletteEditor>(editor_id()))
            .unwrap()
            .draft()
            .unwrap();
        assert_eq!(draft.background, Color32::from_rgb(0x11, 0x22, 0x33));
        click(&ctx, "Annuler");
        assert_eq!(
            ctx.data(|data| data.get_temp::<PaletteEditor>(editor_id()))
                .unwrap()
                .draft()
                .unwrap(),
            Palette::default()
        );
        edit_background(&ctx, "#112233");
        click(&ctx, "Appliquer");
        let custom = colors(&ctx);
        assert_eq!(custom.background, Color32::from_rgb(0x11, 0x22, 0x33));
        click(&ctx, "Réinitialiser");
        assert_eq!(colors(&ctx), custom);
        assert_eq!(
            ctx.data(|data| data.get_temp::<PaletteEditor>(editor_id()))
                .unwrap()
                .draft()
                .unwrap(),
            Palette::default()
        );
        click(&ctx, "Annuler");
        assert_eq!(
            ctx.data(|data| data.get_temp::<PaletteEditor>(editor_id()))
                .unwrap()
                .draft()
                .unwrap(),
            custom
        );
    }

    #[cfg(unix)]
    #[test]
    fn explicit_worker_saves_palette_with_real_ack_and_does_not_keep_context_alive() {
        use std::os::unix::fs::DirBuilderExt;
        use std::{
            sync::atomic::{AtomicU64, Ordering},
            time::{Duration, Instant},
        };
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "genez-appearance-worker-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        let path = root.join("private/appearance.json");
        let ctx = egui::Context::default();
        initialize(&ctx, Some(path.clone())).unwrap();
        assert!(!path.exists());
        let worker = ctx
            .data(|data| data.get_temp::<Arc<SaveWorker>>(worker_id()))
            .unwrap();
        let weak = Arc::downgrade(&worker);
        let mut palette = colors(&ctx);
        palette.text = Color32::from_rgb(210, 220, 230);
        set_colors(&ctx, palette).unwrap();
        worker
            .save(
                &ctx,
                Appearance {
                    palette,
                    language: crate::theme::language(&ctx),
                },
            )
            .unwrap();
        worker.flush(Duration::from_secs(1)).unwrap();
        assert!(matches!(worker.status(), SaveStatus::Complete(Ok(()))));
        assert_eq!(
            AppearanceStore::at(path).unwrap().load().unwrap(),
            Some(Appearance {
                palette,
                ..Default::default()
            })
        );
        drop(worker);
        drop(ctx);
        let deadline = Instant::now() + Duration::from_secs(1);
        while weak.upgrade().is_some() {
            assert!(Instant::now() < deadline, "idle worker retained Context");
            std::thread::sleep(Duration::from_millis(2));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn exit_flush_is_bounded_without_joining_a_stalled_worker() {
        let (requests, _receiver) = mpsc::sync_channel(1);
        let worker = SaveWorker {
            requests,
            status: Arc::new(Mutex::new(SaveStatus::Pending)),
            completed: Arc::new(Condvar::new()),
        };
        let start = std::time::Instant::now();
        assert!(worker.flush(Duration::ZERO).is_err());
        assert!(start.elapsed() < Duration::from_millis(100));
        *worker.status.lock().unwrap() = SaveStatus::Complete(Ok(()));
        assert!(worker.flush(Duration::ZERO).is_ok());
    }
    #[test]
    fn palette_draft_reset_cancel_and_exact_rgb_are_separate_from_applied_theme() {
        let mut editor = PaletteEditor::default();
        let original = Palette::default();
        editor.fields[0] = "#12aBcD".into();
        assert_eq!(
            editor.draft().unwrap().background,
            Color32::from_rgb(0x12, 0xab, 0xcd)
        );
        assert_eq!(original, Palette::default());
        editor.replace(original);
        assert_eq!(editor.draft().unwrap(), original);
        editor.fields[1] = "#GG0000".into();
        assert!(editor.draft().is_err());
        editor.replace(Palette::default());
        assert_eq!(editor.draft().unwrap(), original);
        for value in ["#12345", "#12345678", "rgb(0,0,0)", "#é1234", ""] {
            assert!(parse_hex(value).is_err());
        }
    }
    #[test]
    fn language_switch_persists_without_applying_a_color_draft() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("private/appearance.xgen");
        let ctx = egui::Context::default();
        super::super::install(&ctx);
        initialize(&ctx, Some(path.clone())).unwrap();
        let palette = Palette {
            background: Color32::from_rgb(25, 21, 30),
            ..Default::default()
        };
        set_colors(&ctx, palette).unwrap();
        render(&ctx, vec![]);
        edit_background(&ctx, "#FFFFFF");
        click(&ctx, "English");
        flush(&ctx, Duration::from_secs(2)).unwrap();
        assert_eq!(super::super::language(&ctx), Language::English);
        assert_eq!(colors(&ctx), palette);
        assert_eq!(
            ctx.data(|d| d.get_temp::<PaletteEditor>(editor_id()))
                .unwrap()
                .draft()
                .unwrap()
                .background,
            Color32::WHITE
        );
        super::super::clear_profile_data(&ctx);
        assert_eq!(super::super::language(&ctx), Language::English);
        let fresh = egui::Context::default();
        initialize(&fresh, Some(path.clone())).unwrap();
        assert_eq!(super::super::language(&fresh), Language::English);
        assert_eq!(colors(&fresh), palette);
        click(&fresh, "Français");
        flush(&fresh, Duration::from_secs(2)).unwrap();
        assert_eq!(
            AppearanceStore::at(path).unwrap().load().unwrap(),
            Some(Appearance {
                palette,
                language: Language::French
            })
        );
    }

    #[test]
    fn memory_only_initialization_and_reinstallation_keep_contextual_colors() {
        let ctx = egui::Context::default();
        super::super::install(&ctx);
        initialize(&ctx, None).unwrap();
        let mut palette = colors(&ctx);
        palette.toolbar = Color32::from_rgb(0x19, 0x27, 0x31);
        palette.accent = Color32::from_rgb(0xd0, 0xc0, 0x70);
        set_colors(&ctx, palette).unwrap();
        super::super::install(&ctx);
        initialize(&ctx, None).unwrap();
        assert_eq!(colors(&ctx), palette);
        assert_eq!(ctx.style().visuals.panel_fill, palette.toolbar);
        assert_eq!(ctx.style().visuals.hyperlink_color, palette.accent);
        assert_eq!(palette.activity, super::super::LIVE);
    }
}
