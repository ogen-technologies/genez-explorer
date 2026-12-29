use crate::i18n::tr;
mod passphrase;
mod pattern_controls;
use passphrase::PassphraseField;

use crate::{
    pattern_ui::{PatternPad, Validation},
    profile_service::Command,
    security_view::SecurityEditor,
    theme, widgets,
};
use eframe::egui::{self, RichText};
use genez_application::profiles::{
    BrowserProfile, ProfileCatalog, ProfileDeletion, ProfileId, ProfilePatternInput,
    ProfileProtection, ProfileSecret,
};

struct ResetTarget {
    id: ProfileId,
    name: String,
    input: ProfilePatternInput,
    method: ProfileProtection,
}
struct ResetDraft {
    targets: Vec<ResetTarget>,
    proofs: Vec<(ProfileId, ProfileSecret)>,
    remove: bool,
}
#[derive(Default)]
struct ProtectionDraft {
    reset: Option<ResetDraft>,
    editing: bool,
    first: Option<ProfileSecret>,
    pad: PatternPad,
    phrase: PassphraseField,
    use_phrase: bool,
    error: Option<String>,
}
impl ProtectionDraft {
    fn clear(&mut self) {
        self.reset = None;
        self.first = None;
        self.phrase.erase();
        self.use_phrase = false;
        self.pad.set_input_mode(ProfilePatternInput::NormalizedGrid);
        self.pad.clear();
        self.error = None;
        self.editing = false;
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum LauncherPage {
    #[default]
    Select,
    Create,
    Unlock,
    Settings,
}

struct DeleteDraft {
    id: ProfileId,
    name: String,
    successor: Option<String>,
    focus_cancel: bool,
}

struct ProfileNotice {
    message: String,
    warning: bool,
}

/// A draft is distinct from the running engine. Saving metadata does not
/// silently change the identity of an already loaded document.
pub struct ProfileManager {
    pub catalog: Option<ProfileCatalog>,
    pub active: Option<ProfileId>,
    pub busy: bool,
    pub error: Option<String>,
    selected: Option<ProfileId>,
    draft: Option<BrowserProfile>,
    editor: Option<SecurityEditor>,
    make_default: bool,
    new_name: String,
    unlock_pad: PatternPad,
    unlock_phrase: PassphraseField,
    protection: ProtectionDraft,
    network_editor: crate::network_view::RouteEditor,
    launcher_page: LauncherPage,
    pending_status: Option<&'static str>,
    delete_confirmation: Option<DeleteDraft>,
    notice: Option<ProfileNotice>,
    pub action: Option<Command>,
}
impl Default for ProfileManager {
    fn default() -> Self {
        Self {
            catalog: None,
            active: None,
            busy: true,
            error: None,
            selected: None,
            draft: None,
            editor: None,
            make_default: false,
            new_name: String::new(),
            unlock_pad: PatternPad::default(),
            unlock_phrase: PassphraseField::default(),
            protection: ProtectionDraft::default(),
            network_editor: Default::default(),
            launcher_page: LauncherPage::default(),
            pending_status: None,
            delete_confirmation: None,
            notice: None,
            action: None,
        }
    }
}
impl ProfileManager {
    /// Called when the profile module closes, changes selection or submits an
    /// operation. Secret buffers own their erasure; queued commands take ownership.
    pub fn clear_sensitive_input(&mut self) {
        self.network_editor = Default::default();
        self.unlock_pad.clear();
        self.unlock_phrase.erase();
        self.protection.clear();
        if !self.busy {
            self.delete_confirmation = None;
        }
    }
    pub fn has_pending_secret(&self) -> bool {
        self.network_editor.sensitive()
            || self.unlock_phrase.has_input()
            || self.unlock_pad.has_sensitive_input()
            || self.protection.phrase.has_input()
            || self.protection.pad.has_sensitive_input()
            || self.protection.first.is_some()
            || self
                .protection
                .reset
                .as_ref()
                .is_some_and(|r| !r.proofs.is_empty())
    }
    /// Authentication UI must not be retained in a closing snapshot, even
    /// before the first point: one event batch can both enter and submit it.
    /// Sample before and after drawing: submitting can erase the model after
    /// the current frame has already painted its trace.
    pub fn has_sensitive_visual_input(&self) -> bool {
        self.locked() || self.protection.editing || self.has_pending_secret()
    }
    pub fn set_catalog(&mut self, catalog: ProfileCatalog) {
        self.delete_confirmation = None;
        self.notice = None;
        let created = self.catalog.as_ref().and_then(|previous| {
            catalog
                .profiles
                .iter()
                .find(|profile| previous.profile(&profile.id).is_none())
                .map(|profile| profile.id.clone())
        });
        let return_to_selection = created.is_some() || self.launcher_page == LauncherPage::Unlock;
        let selected = created
            .or_else(|| {
                self.selected
                    .clone()
                    .filter(|id| catalog.profile(id).is_some())
            })
            .unwrap_or_else(|| catalog.default_profile.clone());
        self.catalog = Some(catalog);
        self.select(selected);
        if return_to_selection {
            self.launcher_page = LauncherPage::Select;
        }
        self.busy = false;
        self.error = None;
        self.pending_status = None;
    }

    pub fn profile_deleted(&mut self, _id: ProfileId, outcome: ProfileDeletion) {
        self.set_catalog(outcome.catalog);
        self.launcher_page = LauncherPage::Select;
        self.notice = Some(ProfileNotice {
            warning: outcome.warning.is_some(),
            message: outcome
                .warning
                .unwrap_or_else(|| tr("Profil supprimé.").into()),
        });
    }
    fn select(&mut self, id: ProfileId) {
        self.clear_sensitive_input();
        if let Some(catalog) = &self.catalog {
            if let Some(profile) = catalog.profile(&id) {
                self.unlock_pad.set_input_mode(profile.pattern_input);
                self.draft = Some(profile.clone());
                self.editor = (!profile.locked).then(|| SecurityEditor::new(&profile.settings));
                self.make_default = id == catalog.default_profile;
                self.selected = Some(id);
            }
        }
    }
    fn asks_for_phrase(&self) -> bool {
        self.draft
            .as_ref()
            .is_some_and(|p| p.locked && p.protection == ProfileProtection::Passphrase)
    }
    fn locked(&self) -> bool {
        self.draft.as_ref().is_some_and(|profile| profile.locked)
    }
    pub fn restart_with_settings(
        &mut self,
        settings: genez_domain::security::SecuritySettings,
    ) -> Result<(), String> {
        let id = self.active.clone().ok_or(tr("Aucun profil actif."))?;
        if self.busy {
            return Err(tr("Une opération de profil est déjà en cours.").into());
        }
        let mut profile = self
            .catalog
            .as_ref()
            .and_then(|catalog| catalog.profile(&id))
            .ok_or(tr("Profil actif introuvable."))?
            .clone();
        if profile.locked {
            return Err(tr("Déverrouillez d’abord ce profil.").into());
        }
        let history_disabled = profile.settings.history_disabled;
        profile.settings = settings;
        profile.settings.history_disabled = history_disabled;
        profile.cookie_choice_made = true;
        profile.validate()?;
        self.queue(Command::Save {
            profile,
            default: false,
            launch: true,
        });
        Ok(())
    }
    pub fn change_history(&mut self, enabled: bool) -> Result<(), String> {
        if self.busy {
            return Err(tr("Patientez pendant l’enregistrement.").into());
        }
        let mut profile = self
            .active_profile()
            .cloned()
            .ok_or(tr("Profil actif introuvable."))?;
        profile.settings.history_disabled = !enabled;
        self.queue(Command::Save {
            profile,
            default: false,
            launch: false,
        });
        Ok(())
    }
    pub fn active_profile(&self) -> Option<&BrowserProfile> {
        self.catalog.as_ref()?.profile(self.active.as_ref()?)
    }
    fn queue(&mut self, command: Command) {
        self.pending_status = Some(match &command {
            Command::Unlock { .. } => tr("Déverrouillage du profil…"),
            Command::Protect { .. } => tr("Enregistrement de la protection…"),
            Command::ConfigureReset { .. } => tr("Validation des protections…"),
            Command::Save { launch: true, .. } => tr("Ouverture du profil…"),
            Command::Save { .. } => tr("Enregistrement du profil…"),
            Command::Create(_) => tr("Création du profil…"),
            Command::Delete { .. } => tr("Suppression du profil…"),
            _ => tr("Chargement des profils…"),
        });
        self.busy = true;
        self.clear_sensitive_input();
        self.error = None;
        self.notice = None;
        self.action = Some(command);
    }

    fn deletion_unavailable(&self, id: &ProfileId) -> Option<&'static str> {
        let Some(catalog) = &self.catalog else {
            return Some(tr("Les profils ne sont pas encore disponibles."));
        };
        let Some(profile) = catalog.profile(id) else {
            return Some(tr("Ce profil n’est plus disponible."));
        };
        if profile.locked {
            Some(tr("Déverrouillez ce profil avant de le supprimer."))
        } else if self.active.as_ref() == Some(id) {
            Some(tr(
                "Le profil en cours d’utilisation ne peut pas être supprimé.",
            ))
        } else if catalog.profiles.len() <= 1 {
            Some(tr("Le dernier profil ne peut pas être supprimé."))
        } else if catalog.reset_enabled
            && catalog
                .profiles
                .iter()
                .all(|other| &other.id == id || other.protection != ProfileProtection::Pattern)
        {
            Some(tr(
                "Désactivez l’effacement global avant de supprimer le dernier profil protégé.",
            ))
        } else {
            None
        }
    }

    fn begin_delete(&mut self) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        if self.busy {
            return;
        }
        if let Some(reason) = self.deletion_unavailable(&id) {
            self.error = Some(reason.into());
            return;
        }
        let catalog = self.catalog.as_ref().expect("validated catalog");
        let name = catalog
            .profile(&id)
            .expect("validated profile")
            .name
            .clone();
        let successor = (catalog.default_profile == id)
            .then(|| {
                catalog
                    .profiles
                    .iter()
                    .find(|profile| profile.id != id)
                    .map(|profile| profile.name.clone())
            })
            .flatten();
        self.clear_sensitive_input();
        self.error = None;
        self.notice = None;
        self.delete_confirmation = Some(DeleteDraft {
            id,
            name,
            successor,
            focus_cancel: true,
        });
    }

    fn cancel_delete(&mut self) {
        if !self.busy {
            self.delete_confirmation = None;
            self.error = None;
        }
    }

    fn delete_settings(&mut self, ui: &mut egui::Ui) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        ui.add_space(16.0);
        ui.separator();
        ui.add_space(8.0);
        ui.label(RichText::new(tr("Supprimer le profil")).font(theme::heading(15.0)));
        let reason = self.deletion_unavailable(&id);
        let colors = theme::colors(ui.ctx());
        let response = ui
            .add_enabled_ui(reason.is_none(), |ui| {
                ui.add_sized(
                    egui::vec2(ui.available_width(), 44.0),
                    egui::Button::new(
                        RichText::new(tr("Supprimer ce profil…"))
                            .font(theme::body(13.0))
                            .color(colors.error),
                    )
                    .fill(colors.card)
                    .stroke(egui::Stroke::new(1.0_f32, colors.border))
                    .corner_radius(255),
                )
            })
            .inner;
        if response.clicked() {
            self.begin_delete();
        }
        if let Some(reason) = reason {
            response.on_disabled_hover_text(reason);
            theme::description(ui, reason);
        }
    }

    fn delete_contents(&self, ui: &mut egui::Ui) {
        self.launcher_feedback(ui);
        let Some(draft) = &self.delete_confirmation else {
            return;
        };
        ui.add(egui::Label::new(RichText::new(&draft.name).font(theme::heading(16.0))).wrap());
        ui.add_space(12.0);
        theme::description(ui, tr("Les informations de ce profil, ses réglages et ses onglets mémorisés seront supprimés de cet appareil."));
        if let Some(name) = &draft.successor {
            ui.add_space(12.0);
            theme::description(
                ui,
                &tr_format!(
                    "Profil par défaut après suppression : {name}.",
                    "New default profile after deletion · {name}"
                ),
            );
        }
        if let Some(reason) = self.deletion_unavailable(&draft.id) {
            ui.add_space(8.0);
            theme::description(ui, reason);
        }
    }

    fn delete_footer(&mut self, ui: &mut egui::Ui, width: f32) {
        let colors = theme::colors(ui.ctx());
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 44.0), egui::Sense::hover());
        let cancel = ui.interact(
            rect,
            egui::Id::new("profile_delete_cancel"),
            egui::Sense::click(),
        );
        cancel.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), tr("Annuler"))
        });
        let fill = if cancel.is_pointer_button_down_on() {
            colors.pressed
        } else if cancel.hovered() {
            colors.hover
        } else {
            colors.card
        };
        ui.painter().rect(
            rect,
            22.0,
            fill,
            egui::Stroke::new(1.0_f32, colors.border),
            egui::StrokeKind::Inside,
        );
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            tr("Annuler"),
            theme::body(13.0),
            colors.text,
        );
        if let Some(draft) = &mut self.delete_confirmation {
            if draft.focus_cancel && ui.is_enabled() {
                cancel.request_focus();
                draft.focus_cancel = false;
            }
        }
        if cancel.has_focus() {
            widgets::focus_ring(ui, rect.shrink(1.0), 22.0, colors.accent);
        }
        if cancel.clicked() {
            self.cancel_delete();
            return;
        }
        cancel.on_hover_cursor(egui::CursorIcon::PointingHand);
        let target = self
            .delete_confirmation
            .as_ref()
            .map(|draft| draft.id.clone());
        let can_delete = target
            .as_ref()
            .is_some_and(|id| self.deletion_unavailable(id).is_none());
        let response = ui
            .add_enabled_ui(can_delete, |ui| {
                ui.add_sized(
                    egui::vec2(width, 52.0),
                    egui::Button::new(
                        RichText::new(tr("Supprimer définitivement"))
                            .font(theme::strong(14.0))
                            .color(colors.danger_text),
                    )
                    .fill(colors.danger)
                    .stroke(egui::Stroke::NONE)
                    .corner_radius(255),
                )
            })
            .inner;
        if response.clicked() {
            if let Some(id) = target {
                self.queue(Command::Delete { id });
            }
        }
    }

    fn show_delete(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(tr("Supprimer ce profil ?")).font(theme::heading(18.0)));
        theme::description(ui, tr("Cette action est définitive."));
        ui.add_space(12.0);
        let bounds = ui.available_rect_before_wrap();
        let body_height = (bounds.height() - 104.0 - 12.0).max(0.0);
        ui.allocate_ui_with_layout(
            egui::vec2(bounds.width(), body_height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                if self.busy {
                    self.launcher_loading(ui);
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("profile_delete_scroll")
                        .drag_to_scroll(false)
                        .min_scrolled_height(0.0)
                        .max_height(body_height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.delete_contents(ui));
                }
            },
        );
        ui.add_space(8.0);
        ui.add_enabled_ui(!self.busy, |ui| self.delete_footer(ui, bounds.width()));
    }
    fn validated_draft(&self) -> Result<BrowserProfile, String> {
        let mut profile = self.draft.clone().ok_or(tr("Choisissez un profil."))?;
        if profile.locked {
            return Err(tr("Déverrouillez d’abord ce profil.").into());
        }
        profile.name = profile.name.trim().to_owned();
        let history_disabled = profile.settings.history_disabled;
        profile.settings = self
            .editor
            .as_ref()
            .ok_or(tr("Paramètres indisponibles."))?
            .draft()?;
        profile.settings.history_disabled = history_disabled;
        if self
            .draft
            .as_ref()
            .is_some_and(|p| p.settings.cookies != profile.settings.cookies)
        {
            profile.cookie_choice_made = true;
        }
        profile.validate()?;
        Ok(profile)
    }
    fn save(&mut self, launch: bool) {
        match self.validated_draft() {
            Ok(profile) => self.queue(Command::Save {
                profile,
                default: self.make_default,
                launch,
            }),
            Err(error) => self.error = Some(error),
        }
    }
    fn unlock(&mut self) {
        let result = self
            .selected
            .clone()
            .ok_or_else(|| tr("Choisissez un profil.").to_owned())
            .and_then(|id| {
                if !self.locked() {
                    return Err(tr("Ce profil est déjà ouvert.").into());
                }
                let secret = if self.asks_for_phrase() {
                    self.unlock_phrase.take_secret()
                } else {
                    self.unlock_pad.take_secret()
                }?;
                Ok((id, secret))
            });
        match result {
            Ok((id, secret)) => self.queue(Command::Unlock { id, secret }),
            Err(error) => self.error = Some(error),
        }
    }
    fn protect(&mut self, secret: Option<ProfileSecret>) {
        match self.validated_draft() {
            Ok(mut profile) => {
                profile.protection = secret
                    .as_ref()
                    .map_or(ProfileProtection::Device, ProfileSecret::protection);
                if profile.protection == ProfileProtection::Pattern {
                    profile.pattern_input = ProfilePatternInput::NormalizedGrid;
                }
                self.queue(Command::Protect {
                    profile,
                    default: self.make_default,
                    secret,
                });
            }
            Err(error) => self.error = Some(error),
        }
    }
    fn begin_reset_settings(&mut self, remove: bool) {
        let Some(catalog) = &self.catalog else { return };
        let targets: Vec<_> = catalog
            .profiles
            .iter()
            .filter(|p| p.protection.requires_unlock())
            .map(|p| ResetTarget {
                id: p.id.clone(),
                input: p.pattern_input,
                name: p.name.clone(),
                method: p.protection,
            })
            .collect();
        let Some(target) = targets.first() else {
            return;
        };
        self.protection.clear();
        self.protection.editing = true;
        self.protection.pad.set_input_mode(target.input);
        self.protection.use_phrase = target.method == ProfileProtection::Passphrase;
        self.protection.reset = Some(ResetDraft {
            targets,
            proofs: Vec::new(),
            remove,
        });
    }
    fn reset_prompt(&self) -> Option<&str> {
        let reset = self.protection.reset.as_ref()?;
        Some(
            if let Some(target) = reset.targets.get(reset.proofs.len()) {
                &target.name
            } else if self.protection.first.is_some() {
                tr("Confirmez l’effacement global")
            } else {
                tr("Schéma d’effacement global")
            },
        )
    }
    fn confirm_secret(&mut self) {
        self.protection.error = None;
        let secret = if self.protection.use_phrase {
            self.protection.phrase.take_secret()
        } else {
            self.protection.pad.take_secret()
        };
        let secret = match secret {
            Ok(secret) => secret,
            Err(error) => {
                self.protection.error = Some(error);
                return;
            }
        };
        if let Some(reset) = &mut self.protection.reset {
            if let Some(target) = reset.targets.get(reset.proofs.len()) {
                reset.proofs.push((target.id.clone(), secret));
                self.protection.use_phrase = false;
                if let Some(target) = reset.targets.get(reset.proofs.len()) {
                    self.protection.pad.set_input_mode(target.input);
                    self.protection.use_phrase = target.method == ProfileProtection::Passphrase;
                } else if reset.remove {
                    let proofs = std::mem::take(&mut reset.proofs);
                    self.queue(Command::ConfigureReset {
                        proofs,
                        pattern: None,
                    });
                } else {
                    self.protection
                        .pad
                        .set_input_mode(ProfilePatternInput::NormalizedGrid);
                }
                return;
            }
        }
        if let Some(first) = self.protection.first.take() {
            if first.protection() == secret.protection() && first.as_bytes() == secret.as_bytes() {
                if let Some(reset) = self.protection.reset.take() {
                    self.queue(Command::ConfigureReset {
                        proofs: reset.proofs,
                        pattern: Some(secret),
                    });
                } else {
                    self.protect(Some(secret));
                }
            } else {
                // Both entries are erased. A retry starts a fresh two-entry flow.
                self.protection.error = Some(
                    if self.protection.use_phrase {
                        tr("Les phrases diffèrent. Recommencez la première saisie.")
                    } else {
                        tr("Les deux schémas diffèrent. Recommencez la première saisie.")
                    }
                    .into(),
                );
            }
        } else {
            self.protection.first = Some(secret);
            self.protection.error = None;
        }
    }
    fn protection_ui(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new(
            RichText::new(tr("Chiffrement XGEN v7")).font(theme::heading(15.0)),
        )
        .id_salt("profile_protection_details")
        .show(ui, |ui| self.protection_contents(ui));
    }
    fn protection_contents(&mut self, ui: &mut egui::Ui) {
        let method = self
            .draft
            .as_ref()
            .map_or(ProfileProtection::Device, |p| p.protection);
        theme::description(ui, tr("La clé du coffre utilise le trousseau de session. Choisissez une seule protection supplémentaire pour ce profil."));
        ui.label(match method {
            ProfileProtection::Pattern => tr("Protection par schéma activée"),
            ProfileProtection::Passphrase => tr("Protection par phrase secrète activée"),
            ProfileProtection::Device => tr("Protection par clé locale"),
        });
        let patterned = method == ProfileProtection::Pattern;
        let label = if patterned {
            tr("Changer le schéma")
        } else {
            tr("Configurer un schéma")
        };
        if widgets::secondary(ui, label).clicked() {
            self.protection.clear();
            self.protection.editing = true;
        }
        let label = if method == ProfileProtection::Passphrase {
            tr("Changer la phrase secrète")
        } else {
            tr("Choisir une phrase secrète")
        };
        if widgets::secondary(ui, label).clicked() {
            self.protection.clear();
            self.protection.editing = true;
            self.protection.use_phrase = true;
        }
        if method.requires_unlock()
            && widgets::secondary(
                ui,
                if patterned {
                    tr("Retirer le schéma")
                } else {
                    tr("Retirer la phrase secrète")
                },
            )
            .clicked()
        {
            self.protect(None);
        }
        if patterned {
            ui.separator();
            ui.label(RichText::new(tr("Effacement global · facultatif")).strong());
            theme::description(
                ui,
                tr("Validez chaque profil protégé, puis choisissez un second tracé. Le valider au déverrouillage efface définitivement tous les profils, données et réglages de Genez. Au démarrage, relâcher ce tracé suffit, sans autre confirmation."),
            );
            let enabled = self.catalog.as_ref().is_some_and(|c| c.reset_enabled);
            if widgets::secondary(
                ui,
                if enabled {
                    tr("Modifier le schéma global")
                } else {
                    tr("Configurer l’effacement global")
                },
            )
            .clicked()
            {
                self.begin_reset_settings(false);
            }
            if enabled && widgets::secondary(ui, tr("Désactiver l’effacement global")).clicked()
            {
                self.begin_reset_settings(true);
            }
        }
    }
    fn pattern_help(ui: &mut egui::Ui, salt: &str) {
        egui::CollapsingHeader::new(tr("Saisie au clavier"))
            .id_salt((salt, "keyboard_help"))
            .show(ui, |ui| {
                theme::description(ui, tr(pattern_controls::HELP));
            });
    }
    fn reset_instruction(&self) -> &'static str {
        if self.protection.use_phrase {
            tr("Validez la phrase secrète de ce profil.")
        } else if self
            .protection
            .reset
            .as_ref()
            .is_some_and(|s| s.proofs.len() < s.targets.len())
        {
            tr("Validez le schéma principal de ce profil.")
        } else if self.protection.first.is_some() {
            tr("Répétez le tracé pour activer le schéma.")
        } else {
            tr("Choisissez un tracé distinct de 6 à 16 points.")
        }
    }
    fn phrase_entry(&mut self, ui: &mut egui::Ui, unlocking: bool) {
        ui.add_space(12.);
        if unlocking {
            if self
                .unlock_phrase
                .show(ui, "profile_unlock_phrase", tr("Phrase secrète"))
            {
                self.unlock();
            }
            return;
        }
        let prompt = if self.protection.reset.is_some() {
            tr("Phrase secrète du profil")
        } else if self.protection.first.is_some() {
            tr("Répétez la phrase secrète")
        } else {
            tr("Nouvelle phrase secrète")
        };
        let submit = self
            .protection
            .phrase
            .show(ui, "profile_protection_phrase", prompt);
        if self.protection.reset.is_none() {
            theme::description(ui, tr("15 à 256 caractères. Utilisez plusieurs mots imprévisibles. Les espaces comptent. Une phrase oubliée ne peut pas être récupérée."));
        }
        if submit {
            self.confirm_secret();
        }
    }
    fn protection_entry(&mut self, ui: &mut egui::Ui) {
        if self.protection.use_phrase {
            if let Some(label) = self.reset_prompt() {
                ui.label(egui::RichText::new(label).strong());
            }
            if let Some(error) = &self.protection.error {
                ui.colored_label(theme::colors(ui.ctx()).error, tr(error));
            }
            self.phrase_entry(ui, false);
            return;
        }
        let header_top = ui.cursor().top();
        if let Some(label) = self.reset_prompt() {
            ui.label(RichText::new(label).strong());
            theme::description(ui, self.reset_instruction());
            self.protection.pad.ui_with_side_limit(
                ui,
                "profile_protection",
                256.0,
                Validation::Manual,
            );
            if let Some(error) = &self.protection.error {
                ui.colored_label(theme::colors(ui.ctx()).error, tr(error));
            }
            return;
        }
        let confirming = self.protection.first.is_some();
        let colors = theme::colors(ui.ctx());
        ui.label(
            RichText::new(if confirming {
                tr("Étape 2 sur 2 · Confirmation")
            } else {
                tr("Étape 1 sur 2 · Création")
            })
            .size(12.0)
            .color(colors.muted),
        );
        ui.label(
            RichText::new(if confirming {
                tr("Confirmez votre schéma")
            } else {
                tr("Choisissez votre schéma")
            })
            .font(theme::heading(19.0)),
        );
        theme::description(
            ui,
            if confirming {
                tr("Reproduisez le premier schéma pour l’enregistrer.")
            } else {
                tr("Reliez 6 à 16 points distincts. Le tracé reste visible.")
            },
        );
        Self::pattern_help(ui, "profile_protection");
        if let Some(error) = &self.protection.error {
            ui.colored_label(colors.error, tr(error));
        }
        if let Some(error) = &self.error {
            ui.colored_label(colors.error, tr(error));
        }
        ui.add_space(8.0);
        // Keep the pad/status last in the scroll viewport so its complete
        // gesture and all sixteen targets remain reachable on a short window.
        let status_height =
            ui.text_style_height(&egui::TextStyle::Body) + ui.spacing().item_spacing.y;
        let header_height = ui.cursor().top() - header_top;
        let side = (ui.clip_rect().height()
            - 2.0 * ui.visuals().clip_rect_margin
            - header_height
            - status_height
            - 4.0)
            .clamp(176.0, 256.0)
            .min(ui.available_width());
        self.protection
            .pad
            .ui_with_side_limit(ui, "profile_protection", side, Validation::Manual);
    }
    fn protection_footer(&mut self, ui: &mut egui::Ui, width: f32) {
        let phrase = self.protection.use_phrase;
        let secondary_width = (width - ui.spacing().item_spacing.x).max(0.0) * 0.5;
        ui.horizontal(|ui| {
            // Keep the full labels on one line in the compact launcher,
            // without reducing the 44px pointer targets.
            if width < 340.0 {
                ui.spacing_mut().button_padding.x = 10.0;
            }
            if widgets::secondary_sized(
                ui,
                if phrase {
                    tr("Effacer")
                } else {
                    tr("Effacer le tracé")
                },
                egui::vec2(secondary_width, 44.0),
            )
            .clicked()
            {
                self.protection.pad.clear();
                self.protection.phrase.erase();
                self.protection.error = None;
            }
            if widgets::secondary_sized(
                ui,
                if phrase {
                    tr("Annuler")
                } else {
                    tr("Annuler le schéma")
                },
                egui::vec2(secondary_width, 44.0),
            )
            .clicked()
            {
                self.protection.clear();
            }
        });
        let label = if self.protection.first.is_some() {
            if phrase {
                tr("Confirmer la phrase")
            } else {
                tr("Confirmer le schéma")
            }
        } else {
            tr("Continuer")
        };
        let ready = if phrase {
            self.protection.phrase.ready()
        } else {
            self.protection.pad.ready()
        };
        if ui
            .add_enabled_ui(ready, |ui| {
                widgets::primary_sized(ui, label, egui::vec2(width, 52.0))
            })
            .inner
            .clicked()
        {
            self.confirm_secret();
        }
    }
    fn profile_selection(&mut self, ui: &mut egui::Ui) {
        let mut selection = self.selected.clone();
        egui::ComboBox::from_id_salt("profile_selection")
            .truncate()
            .width(ui.available_width().min(560.0))
            .selected_text(
                self.draft
                    .as_ref()
                    .map_or(tr("Profil"), |profile| &profile.name),
            )
            .show_ui(ui, |ui| {
                if let Some(catalog) = &self.catalog {
                    for profile in &catalog.profiles {
                        let mut label = profile.name.clone();
                        if profile.locked {
                            label.push_str(" · verrouillé");
                        }
                        if profile.id == catalog.default_profile {
                            label.push_str(" · par défaut");
                        }
                        ui.selectable_value(&mut selection, Some(profile.id.clone()), label);
                    }
                }
            });
        if selection != self.selected {
            if let Some(id) = selection {
                self.select(id);
            }
        }
    }
    fn create_profile_ui(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new(tr("Créer un profil"))
            .id_salt("profile_create_details")
            .show(ui, |ui| {
                ui.add_space(8.0);
                widgets::text_field(
                    ui,
                    egui::TextEdit::singleline(&mut self.new_name)
                        .min_size(egui::vec2(0.0, 44.0))
                        .vertical_align(egui::Align::Center)
                        .hint_text(tr("Nom du nouveau profil"))
                        .char_limit(64)
                        .desired_width(f32::INFINITY),
                );
                if widgets::secondary(ui, tr("Créer")).clicked() {
                    let name = self.new_name.trim().to_owned();
                    if name.is_empty() {
                        self.error = Some(tr("Saisissez un nom de profil.").into());
                    } else {
                        self.queue(Command::Create(name));
                        self.new_name.clear();
                    }
                }
            });
    }
    fn locked_entry(&mut self, ui: &mut egui::Ui) {
        let header_top = ui.cursor().top();
        ui.horizontal(|ui| {
            if self.asks_for_phrase() {
                self.profile_selection(ui);
                return;
            }
            let width =
                ui.available_width() - ui.spacing().item_spacing.x - pattern_controls::TARGET;
            ui.allocate_ui(egui::vec2(width.max(0.0), pattern_controls::TARGET), |ui| {
                self.profile_selection(ui)
            });
            if pattern_controls::visibility(ui, self.unlock_pad.trace_hidden()) {
                self.unlock_pad.toggle_trace();
            }
        });
        if !self.locked() {
            return;
        }
        if self.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(
                    self.pending_status
                        .unwrap_or(tr("Déverrouillage du profil…")),
                );
            });
        }
        if let Some(error) = &self.error {
            ui.colored_label(theme::colors(ui.ctx()).error, tr(error));
        }
        if self.asks_for_phrase() {
            self.phrase_entry(ui, true);
            self.create_profile_ui(ui);
            return;
        }
        ui.add_space(8.0);
        let status_height =
            ui.text_style_height(&egui::TextStyle::Body) + ui.spacing().item_spacing.y;
        let side = (ui.clip_rect().height()
            - 2.0 * ui.visuals().clip_rect_margin
            - (ui.cursor().top() - header_top)
            - status_height
            - 4.0)
            .clamp(176.0, 256.0)
            .min(ui.available_width());
        self.unlock_pad
            .ui_with_side_limit(ui, "profile_unlock", side, Validation::Manual);
        ui.add_space(8.0);
        // Optional explanations and creation never push the initial gesture
        // below the fold. They remain reachable in the same scroll surface.
        Self::pattern_help(ui, "profile_unlock");
        self.create_profile_ui(ui);
    }
    fn profile_contents(&mut self, ui: &mut egui::Ui, live: bool) {
        if self.locked() {
            self.locked_entry(ui);
            return;
        }
        if self.protection.editing {
            self.protection_entry(ui);
            return;
        }
        let colors = theme::colors(ui.ctx());
        if self.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(self.pending_status.unwrap_or(tr("Traitement du profil…")));
            });
            ui.add_space(12.0);
        }
        self.launcher_feedback(ui);
        if let Some(profile) = self.active_profile().filter(|profile| !profile.locked) {
            ui.label(
                RichText::new(tr_format!(
                    "Profil actif · {}",
                    "Active profile · {}",
                    profile.name
                ))
                .size(13.0)
                .color(colors.accent),
            );
            ui.add_space(12.0);
        }
        ui.label(RichText::new(tr("Votre profil")).font(theme::heading(16.0)));
        ui.add_space(8.0);
        self.profile_selection(ui);
        self.create_profile_ui(ui);
        ui.add_space(16.0);
        self.profile_settings(ui, live);
    }
    fn profile_settings(&mut self, ui: &mut egui::Ui, live: bool) {
        if let Some(profile) = &mut self.draft {
            ui.label(tr("Nom du profil"));
            widgets::text_field(
                ui,
                egui::TextEdit::singleline(&mut profile.name)
                    .id(egui::Id::new("profile_name"))
                    .min_size(egui::vec2(0.0, 44.0))
                    .vertical_align(egui::Align::Center)
                    .desired_width(f32::INFINITY)
                    .char_limit(64),
            );
            ui.add_space(8.0);
            let already_default = self
                .catalog
                .as_ref()
                .is_some_and(|catalog| catalog.default_profile == profile.id);
            ui.add_enabled_ui(!already_default, |ui| {
                widgets::settings_switch(
                    ui,
                    &mut self.make_default,
                    tr("Choisir ce profil au démarrage"),
                )
            })
            .inner
            .on_disabled_hover_text(tr(
                "Choisissez un autre profil pour changer le profil par défaut.",
            ));
            if profile.protection.requires_unlock() {
                ui.label(tr("Verrouillage après inactivité"));
                let label = |m: u16| {
                    if m == 0 {
                        tr("Désactivé").to_owned()
                    } else {
                        format!("{m} min")
                    }
                };
                egui::ComboBox::from_id_salt("profile_lock_delay")
                    .selected_text(label(profile.lock_minutes))
                    .show_ui(ui, |ui| {
                        for minutes in [0, 1, 5, 15, 30, 60] {
                            ui.selectable_value(&mut profile.lock_minutes, minutes, label(minutes));
                        }
                    });
                theme::description(ui,tr("Le verrouillage ferme les pages. Seules les adresses autorisées par les réglages de restauration sont conservées."));
            }
            ui.add_enabled_ui(!profile.settings.history_disabled, |ui| {
                widgets::settings_switch(
                    ui,
                    &mut profile.restore_tabs,
                    tr("Mémoriser et restaurer mes onglets"),
                );
            });
            if profile.settings.history_disabled {
                theme::description(
                    ui,
                    tr("La restauration est suspendue par le panneau Historique."),
                );
            }
            theme::description(
                ui,
                tr("Adresses et routes des onglets. Les cookies ont leur propre réglage."),
            );
        }
        ui.add_space(16.0);
        self.protection_ui(ui);
        if let Some(profile) = &mut self.draft {
            self.network_editor.show(ui, &mut profile.network);
        }
        egui::CollapsingHeader::new(
            RichText::new(tr("Sécurité et identité")).font(theme::heading(15.0)),
        )
        .id_salt("profile_security_details")
        .show(ui, |ui| {
            ui.add_space(12.0);
            if let Some(editor) = &mut self.editor {
                editor.contents(ui, live);
            }
        });
        egui::CollapsingHeader::new(RichText::new(tr("Affichage")).font(theme::heading(15.0)))
            .id_salt("profile_display_details")
            .show(ui, |ui| {
                ui.add_space(8.0);
                theme::language_settings(ui, false);
                ui.add_space(12.);
                theme::presentation_settings(ui);
            });
        egui::CollapsingHeader::new(tr("À propos de la restauration")).id_salt("profile_restore_details").show(ui,|ui| {
            theme::description(ui, tr("Les adresses sont enregistrées sur cet appareil. Elles peuvent contenir des données personnelles. Les formulaires sont exclus. Les cookies ont leur propre politique de conservation."));
        });
        self.delete_settings(ui);
        ui.add_space(8.0);
    }

    /// The native launcher owns a focused journey. The embedded profile
    /// manager keeps its existing editor and does not inherit launcher routes.
    pub fn launcher_is_selecting(&self) -> bool {
        self.launcher_page == LauncherPage::Select
    }

    pub(super) fn launcher_is_unlocking(&self) -> bool {
        self.launcher_page == LauncherPage::Unlock
    }

    fn launcher_return(&mut self) {
        if self.delete_confirmation.is_some() {
            self.cancel_delete();
        } else if self.protection.editing {
            self.protection.clear();
        } else {
            if let Some(id) = self.selected.clone() {
                self.select(id);
            } else {
                self.clear_sensitive_input();
            }
            self.new_name.clear();
            self.launcher_page = LauncherPage::Select;
        }
        self.error = None;
    }

    fn launcher_open(&mut self, page: LauncherPage) {
        self.clear_sensitive_input();
        self.error = None;
        self.launcher_page = page;
    }

    fn launcher_heading(&mut self, ui: &mut egui::Ui) -> bool {
        let colors = theme::colors(ui.ctx());
        if self.launcher_is_selecting() {
            ui.label(
                RichText::new(tr("Bonjour"))
                    .font(theme::heading(22.0))
                    .color(colors.text),
            );
            ui.label(
                RichText::new(if self.busy {
                    tr("Votre espace est en cours de préparation.")
                } else {
                    tr("Choisissez votre profil pour commencer.")
                })
                .font(theme::body(13.0))
                .color(colors.muted),
            );
            return false;
        }
        let (title, detail) = if self.delete_confirmation.is_some() {
            (
                tr("Supprimer ce profil ?"),
                tr("Cette action est définitive."),
            )
        } else {
            match self.launcher_page {
                LauncherPage::Create => (
                    tr("Nouveau profil"),
                    tr("Un espace et des réglages distincts."),
                ),
                LauncherPage::Unlock => (
                    self.draft
                        .as_ref()
                        .map_or(tr("Votre profil"), |profile| profile.name.as_str()),
                    if self.asks_for_phrase() {
                        tr("Déverrouillage par phrase secrète")
                    } else {
                        tr("Glissez ou cliquez · 6 à 16 points")
                    },
                ),
                LauncherPage::Settings if self.protection.editing => {
                    if let Some(prompt) = self.reset_prompt() {
                        (prompt, self.reset_instruction())
                    } else if self.protection.use_phrase {
                        (
                            tr("Phrase secrète"),
                            if self.protection.first.is_some() {
                                tr("Étape 2 sur 2 · Confirmation")
                            } else {
                                tr("Étape 1 sur 2 · Création")
                            },
                        )
                    } else if self.protection.first.is_some() {
                        (
                            tr("Confirmez votre schéma"),
                            tr("Étape 2 sur 2 · Répétez le tracé."),
                        )
                    } else {
                        (
                            tr("Choisissez votre schéma"),
                            tr("Étape 1 sur 2 · Reliez 6 à 16 points."),
                        )
                    }
                }
                _ => (
                    tr("Paramètres du profil"),
                    tr("Nom, confidentialité et protection."),
                ),
            }
        };
        let unlocking =
            self.launcher_page == LauncherPage::Unlock && self.delete_confirmation.is_none();
        let mut toggle_trace = false;
        let back = ui
            .horizontal(|ui| {
                let label = if self.protection.editing || self.delete_confirmation.is_some() {
                    tr("Retour aux paramètres")
                } else {
                    tr("Retour aux profils")
                };
                let response =
                    pattern_controls::header_button(ui, "profile_launcher_back", label, unlocking);
                widgets::paint_icon(
                    ui,
                    response.rect.center(),
                    widgets::Icon::ChevronLeft,
                    colors.text,
                    10.0,
                );
                let heading = |ui: &mut egui::Ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let font = theme::heading(if unlocking { 17.0 } else { 18.0 });
                    ui.add(egui::Label::new(RichText::new(title).font(font)).truncate())
                        .on_hover_text(title);
                    ui.add(
                        egui::Label::new(
                            RichText::new(detail)
                                .font(theme::body(12.0))
                                .color(colors.muted),
                        )
                        .truncate(),
                    )
                    .on_hover_text(detail);
                };
                if unlocking && !self.asks_for_phrase() {
                    let width = ui.available_width()
                        - ui.spacing().item_spacing.x
                        - pattern_controls::TARGET;
                    ui.allocate_ui_with_layout(
                        egui::vec2(width.max(0.0), pattern_controls::TARGET),
                        egui::Layout::top_down(egui::Align::Center),
                        heading,
                    );
                    toggle_trace = pattern_controls::visibility(ui, self.unlock_pad.trace_hidden());
                } else {
                    ui.vertical(heading);
                }
                response.clicked()
            })
            .inner;
        if toggle_trace {
            self.unlock_pad.toggle_trace();
        }
        if back {
            self.launcher_return();
            ui.ctx().request_repaint();
        }
        back
    }

    fn launcher_profiles(&mut self, ui: &mut egui::Ui) {
        let colors = theme::colors(ui.ctx());
        let mut selected = None;
        if let Some(catalog) = &self.catalog {
            for profile in &catalog.profiles {
                let is_selected = self.selected.as_ref() == Some(&profile.id);
                let is_default = profile.id == catalog.default_profile;
                let detail = match (profile.locked, is_default) {
                    (true, true) => tr("Verrouillé · Par défaut"),
                    (true, false) if profile.protection == ProfileProtection::Passphrase => {
                        tr("Verrouillé · Phrase secrète")
                    }
                    (true, false) => tr("Verrouillé · Schéma requis"),
                    (false, true) => tr("Prêt à ouvrir · Par défaut"),
                    (false, false) => tr("Prêt à ouvrir"),
                };
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 68.0),
                    egui::Sense::hover(),
                );
                let response = ui.interact(
                    rect,
                    egui::Id::new(("profile_launcher_select", profile.id.as_str())),
                    egui::Sense::click(),
                );
                response.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::SelectableLabel,
                        ui.is_enabled(),
                        is_selected,
                        format!("{}, {detail}", profile.name),
                    )
                });
                let focused = response.has_focus();
                let stroke = if focused {
                    egui::Stroke::new(2.0_f32, colors.accent)
                } else {
                    egui::Stroke::new(
                        1.0_f32,
                        if is_selected {
                            colors.accent
                        } else {
                            colors.border_subtle
                        },
                    )
                };
                let fill = if is_selected {
                    colors.rail_selected
                } else if response.hovered() {
                    colors.hover
                } else {
                    colors.input
                };
                ui.painter().rect(
                    rect,
                    theme::RADIUS_CONTROL,
                    fill,
                    stroke,
                    egui::StrokeKind::Inside,
                );
                widgets::paint_icon(
                    ui,
                    egui::pos2(rect.left() + 26.0, rect.center().y),
                    if profile.locked {
                        widgets::Icon::Lock
                    } else {
                        widgets::Icon::User
                    },
                    if is_selected {
                        colors.accent
                    } else {
                        colors.muted
                    },
                    10.0,
                );
                if is_selected {
                    widgets::paint_icon(
                        ui,
                        egui::pos2(rect.right() - 22.0, rect.center().y),
                        widgets::Icon::Check,
                        colors.accent,
                        9.0,
                    );
                }
                let text_rect = egui::Rect::from_min_max(
                    egui::pos2(rect.left() + 52.0, rect.top()),
                    egui::pos2(rect.right() - 42.0, rect.bottom()),
                );
                let line = |text: &str, font, color| {
                    let mut job =
                        egui::text::LayoutJob::simple_singleline(text.into(), font, color);
                    job.wrap = egui::text::TextWrapping::truncate_at_width(text_rect.width());
                    ui.fonts(|fonts| fonts.layout_job(job))
                };
                let name = line(&profile.name, theme::strong(15.0), colors.text);
                let detail = line(detail, theme::body(12.0), colors.muted);
                let name_elided = name.elided;
                // A single measured typographic block keeps both baselines
                // stable, independently of the surrounding widget spacing.
                let gap = 3.0;
                let height = name.size().y + gap + detail.size().y;
                let top = rect.center().y - height * 0.5;
                let detail_top = top + name.size().y + gap;
                let painter = ui
                    .painter()
                    .with_clip_rect(text_rect.intersect(ui.clip_rect()));
                painter.galley(egui::pos2(text_rect.left(), top), name, colors.text);
                painter.galley(
                    egui::pos2(text_rect.left(), detail_top),
                    detail,
                    colors.muted,
                );
                let keyboard = focused
                    && ui.input(|input| {
                        input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
                    });
                if ui.is_enabled() && (response.clicked() || keyboard) {
                    selected = Some(profile.id.clone());
                }
                let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                if name_elided {
                    response.on_hover_text(&profile.name);
                }
                ui.add_space(4.0);
            }
        }
        if let Some(id) = selected.filter(|id| self.selected.as_ref() != Some(id)) {
            self.select(id);
            self.error = None;
        }
    }

    fn launcher_feedback(&self, ui: &mut egui::Ui) {
        if let Some(notice) = &self.notice {
            let colors = theme::colors(ui.ctx());
            ui.add(
                egui::Label::new(
                    RichText::new(tr(&notice.message))
                        .font(theme::body(13.0))
                        .color(if notice.warning {
                            colors.warning
                        } else {
                            colors.activity
                        }),
                )
                .wrap(),
            );
            ui.add_space(8.0);
        }
        if let Some(error) = &self.error {
            ui.colored_label(theme::colors(ui.ctx()).error, tr(error));
            ui.add_space(8.0);
        }
    }

    fn launcher_loading(&self, ui: &mut egui::Ui) {
        let colors = theme::colors(ui.ctx());
        let status = self.pending_status.unwrap_or(if self.catalog.is_none() {
            tr("Chargement des profils…")
        } else {
            tr("Traitement du profil…")
        });
        let (bounds, _) = ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
        let text_height = ui
            .fonts(|fonts| {
                fonts.layout(
                    status.into(),
                    theme::body(13.0),
                    colors.muted,
                    bounds.width(),
                )
            })
            .size()
            .y;
        let spinner_size = 28.0;
        let gap = 12.0;
        let group = egui::Rect::from_center_size(
            bounds.center(),
            egui::vec2(bounds.width(), spinner_size + gap + text_height),
        );
        let mut content = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(group)
                .layout(egui::Layout::top_down(egui::Align::Center)),
        );
        content.spacing_mut().item_spacing.y = gap;
        content.add(egui::Spinner::new().size(spinner_size).color(colors.accent));
        content.add(
            egui::Label::new(
                RichText::new(status)
                    .font(theme::body(13.0))
                    .color(colors.muted),
            )
            .wrap(),
        );
    }

    fn launcher_pad(&mut self, ui: &mut egui::Ui) {
        let (pad, salt, validation) = if self.launcher_is_unlocking() {
            (
                &mut self.unlock_pad,
                "profile_unlock",
                Validation::OnDragRelease,
            )
        } else {
            (
                &mut self.protection.pad,
                "profile_protection",
                Validation::Manual,
            )
        };
        let clip_margin = ui.visuals().clip_rect_margin;
        let viewport = ui.clip_rect().shrink(clip_margin);
        let body = egui::Rect::from_min_max(
            ui.cursor().min.max(viewport.min),
            egui::pos2(ui.max_rect().right(), viewport.bottom()),
        );
        let mut content = ui.new_child(
            egui::UiBuilder::new()
                .id_salt((salt, "centered_entry"))
                .max_rect(body)
                .layout(egui::Layout::top_down(egui::Align::Center)),
        );
        let colors = theme::colors(content.ctx());
        let gap = content.spacing().item_spacing.y;
        let header_height = pattern_controls::TARGET;
        let help_id = content.make_persistent_id(egui::Id::new((salt, "keyboard_help")));
        let mut help = egui::collapsing_header::CollapsingState::load_with_default_open(
            content.ctx(),
            help_id,
            false,
        );
        let help_text = tr(pattern_controls::HELP);
        let openness = help.openness(content.ctx());
        let help_body_height = if openness > 0.0 {
            content.fonts(|fonts| {
                let mut job = egui::text::LayoutJob::simple(
                    help_text.into(),
                    theme::body(13.0),
                    colors.muted,
                    body.width().max(1.0),
                );
                job.sections[0].format.line_height = Some(19.5);
                fonts.layout_job(job).size().y
            }) * openness
                + gap * openness
        } else {
            0.0
        };
        let extra = content.text_style_height(&egui::TextStyle::Body)
            + 2.0 * gap
            + header_height
            + help_body_height;
        // The help animation produces fractional heights. Round the available
        // space down before centering so the outer targets stay inside the pad.
        let side = (body.height() - extra)
            .floor()
            .clamp(176.0, 256.0)
            .min(body.width());
        let group = egui::Rect::from_center_size(
            body.center(),
            egui::vec2(body.width(), (side + extra).min(body.height())),
        );
        // Reserve the entire group before painting. Its position and grid
        // size do not depend on the selected count or the current animation.
        content.add_space((group.top() - body.top()).max(0.0));
        let submit = pad.ui_with_side_limit(&mut content, salt, side, validation);
        if pattern_controls::help_button(&mut content, help.is_open()).clicked() {
            help.toggle(&content);
        }
        help.show_body_unindented(&mut content, |ui| theme::description(ui, help_text));
        ui.ctx().data_mut(|data| {
            data.insert_temp(egui::Id::new("profile_launcher_pattern_group"), group);
        });
        ui.advance_cursor_after_rect(body);
        if submit {
            self.unlock();
            ui.ctx().request_repaint();
        }
    }

    fn launcher_contents(&mut self, ui: &mut egui::Ui, live: bool) {
        if self.delete_confirmation.is_some() {
            self.delete_contents(ui);
            return;
        }
        self.launcher_feedback(ui);
        match self.launcher_page {
            LauncherPage::Select => self.launcher_profiles(ui),
            LauncherPage::Create => {
                ui.label(tr("Nom du profil"));
                widgets::text_field(
                    ui,
                    egui::TextEdit::singleline(&mut self.new_name)
                        .id(egui::Id::new("profile_launcher_new_name"))
                        .min_size(egui::vec2(0.0, 44.0))
                        .vertical_align(egui::Align::Center)
                        .hint_text(tr("Nom du nouveau profil"))
                        .char_limit(64)
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(12.0);
                theme::description(
                    ui,
                    tr("Les paramètres du profil permettent de choisir une phrase secrète ou un schéma."),
                );
            }
            LauncherPage::Unlock if self.asks_for_phrase() => self.phrase_entry(ui, true),
            LauncherPage::Unlock => self.launcher_pad(ui),
            LauncherPage::Settings if self.protection.editing => {
                if let Some(error) = &self.protection.error {
                    ui.colored_label(theme::colors(ui.ctx()).error, tr(error));
                    ui.add_space(8.0);
                }
                if self.protection.use_phrase {
                    self.phrase_entry(ui, false);
                } else {
                    self.launcher_pad(ui);
                }
            }
            LauncherPage::Settings => self.profile_settings(ui, live),
        }
    }

    fn unlock_footer(&mut self, ui: &mut egui::Ui, width: f32, stacked: bool) {
        let (layout, height, erase, unlock) = if stacked {
            (
                egui::Layout::top_down(egui::Align::Min),
                104.0,
                egui::vec2(width, 44.0),
                egui::vec2(width, 52.0),
            )
        } else {
            let available = width - ui.spacing().item_spacing.x;
            let erase = available / 3.0;
            (
                egui::Layout::left_to_right(egui::Align::Center),
                52.0,
                egui::vec2(erase, 52.0),
                egui::vec2(available - erase, 52.0),
            )
        };
        ui.allocate_ui_with_layout(egui::vec2(width, height), layout, |ui| {
            if widgets::secondary_sized(ui, tr("Effacer"), erase).clicked() {
                self.unlock_pad.clear();
                self.unlock_phrase.erase();
                self.error = None;
            }
            if ui
                .add_enabled_ui(
                    if self.asks_for_phrase() {
                        self.unlock_phrase.ready()
                    } else {
                        self.unlock_pad.ready()
                    },
                    |ui| widgets::primary_sized(ui, tr("Déverrouiller"), unlock),
                )
                .inner
                .clicked()
            {
                self.unlock();
            }
        });
    }

    fn launcher_footer(&mut self, ui: &mut egui::Ui, width: f32) {
        if self.delete_confirmation.is_some() {
            self.delete_footer(ui, width);
            return;
        }
        match self.launcher_page {
            LauncherPage::Select => {
                let stacked = Self::launcher_secondary_stacked(ui, width);
                let secondary_width = if stacked {
                    width
                } else {
                    (width - ui.spacing().item_spacing.x) * 0.5
                };
                ui.allocate_ui_with_layout(
                    egui::vec2(width, if stacked { 96.0 } else { 44.0 }),
                    if stacked {
                        egui::Layout::top_down(egui::Align::Min)
                    } else {
                        egui::Layout::left_to_right(egui::Align::Center)
                    },
                    |ui| {
                        ui.spacing_mut().button_padding.x = 10.0;
                        if widgets::secondary_sized(
                            ui,
                            tr("Créer un profil"),
                            egui::vec2(secondary_width, 44.0),
                        )
                        .clicked()
                        {
                            self.launcher_open(LauncherPage::Create);
                        }
                        let settings = ui
                            .add_enabled_ui(!self.locked(), |ui| {
                                widgets::secondary_sized(
                                    ui,
                                    tr("Paramètres du profil"),
                                    egui::vec2(secondary_width, 44.0),
                                )
                            })
                            .inner
                            .on_disabled_hover_text(tr(
                                "Déverrouillez ce profil pour accéder à ses paramètres.",
                            ));
                        if settings.clicked() {
                            self.launcher_open(LauncherPage::Settings);
                        }
                    },
                );
                ui.add_space(8.0);
                let locked = self.locked();
                if widgets::primary_sized(
                    ui,
                    if locked {
                        tr("Déverrouiller")
                    } else {
                        tr("Démarrer")
                    },
                    egui::vec2(width, 52.0),
                )
                .clicked()
                {
                    if locked {
                        self.launcher_open(LauncherPage::Unlock);
                    } else {
                        self.save(true);
                    }
                }
            }
            LauncherPage::Create => {
                if widgets::primary_sized(ui, tr("Créer"), egui::vec2(width, 52.0)).clicked() {
                    let name = self.new_name.trim().to_owned();
                    if name.is_empty() {
                        self.error = Some(tr("Saisissez un nom de profil.").into());
                    } else {
                        self.queue(Command::Create(name));
                        self.new_name.clear();
                    }
                }
            }
            LauncherPage::Unlock => self.unlock_footer(ui, width, false),
            LauncherPage::Settings if self.protection.editing => self.protection_footer(ui, width),
            LauncherPage::Settings => {
                if widgets::primary_sized(ui, tr("Enregistrer"), egui::vec2(width, 52.0)).clicked()
                {
                    self.save(false);
                }
            }
        }
    }

    fn launcher_secondary_stacked(ui: &egui::Ui, width: f32) -> bool {
        let available = (width - ui.spacing().item_spacing.x) * 0.5;
        let text_color = theme::colors(ui.ctx()).text;
        [tr("Créer un profil"), tr("Paramètres du profil")]
            .iter()
            .any(|label| {
                ui.fonts(|fonts| {
                    fonts.layout_no_wrap((*label).into(), theme::body(13.0), text_color)
                })
                .size()
                .x + 20.0
                    > available
            })
    }

    pub fn show_launcher(&mut self, ui: &mut egui::Ui, live: bool) {
        if !self.busy
            && (self.protection.use_phrase
                || (self.launcher_is_unlocking() && self.asks_for_phrase()))
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.launcher_return();
        }
        if self.delete_confirmation.is_some()
            && !self.busy
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.cancel_delete();
        }
        if self.catalog.is_none() && !self.busy {
            self.show(ui, live);
            return;
        }
        let deleting = self.delete_confirmation.is_some();
        let returned = ui
            .add_enabled_ui(!self.busy, |ui| self.launcher_heading(ui))
            .inner;
        if returned {
            return;
        }
        ui.add_space(if ui.ctx().screen_rect().height() < 600.0 {
            4.0
        } else {
            12.0
        });
        let bounds = ui.available_rect_before_wrap();
        let footer_height = if self.protection.editing || self.delete_confirmation.is_some() {
            104.0
        } else if self.launcher_is_selecting() {
            if Self::launcher_secondary_stacked(ui, bounds.width()) {
                164.0
            } else {
                112.0
            }
        } else {
            52.0
        };
        let body_height = (bounds.height() - footer_height - 12.0).max(0.0);
        ui.allocate_ui_with_layout(
            egui::vec2(bounds.width(), body_height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.ctx().data_mut(|data| {
                    data.insert_temp(egui::Id::new("profile_launcher_body"), ui.max_rect());
                });
                // Replace the profile list in its existing viewport. The
                // status stays outside disabled controls and never inherits
                // the list's scroll offset or reduces its available height.
                if self.busy {
                    self.launcher_loading(ui);
                    return;
                }
                ui.add_enabled_ui(!self.busy, |ui| {
                    if self.launcher_is_selecting()
                        || (self.launcher_page == LauncherPage::Settings
                            && !self.protection.editing)
                    {
                        // Keep the scrollbar beside cards, fields and
                        // switches, outside their rightmost targets.
                        let scroll = &mut ui.spacing_mut().scroll;
                        scroll.floating_allocated_width =
                            scroll.bar_width + scroll.bar_inner_margin;
                    }
                    egui::ScrollArea::vertical()
                        // Desktop selections and pattern gestures own their
                        // press; scrolling uses the wheel, trackpad or bar.
                        .drag_to_scroll(false)
                        .id_salt((
                            "profile_launcher_scroll",
                            self.launcher_page as u8,
                            self.protection.editing,
                        ))
                        .min_scrolled_height(0.0)
                        .max_height(body_height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.launcher_contents(ui, live));
                });
            },
        );
        // A settings click can enter confirmation while its body is being
        // drawn. Reserve the new footer on the following frame, rather than
        // fitting two confirmation actions into the previous single row.
        if deleting != self.delete_confirmation.is_some() {
            ui.ctx().request_repaint();
            return;
        }
        ui.add_space(8.0);
        ui.add_enabled_ui(!self.busy, |ui| self.launcher_footer(ui, bounds.width()));
    }

    pub fn show(&mut self, ui: &mut egui::Ui, live: bool) {
        if self.delete_confirmation.is_some()
            && !self.busy
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.cancel_delete();
        }
        if self.delete_confirmation.is_some() {
            self.show_delete(ui);
            return;
        }
        let colors = theme::colors(ui.ctx());
        if self.catalog.is_none() {
            if let Some(error) = &self.error {
                ui.colored_label(colors.error, tr(error));
            }
            ui.horizontal(|ui| {
                if self.busy {
                    ui.spinner();
                }
                ui.label(if self.busy {
                    tr("Chargement des profils…")
                } else {
                    tr("Les profils n’ont pas pu être ouverts.")
                });
            });
            if !self.busy && widgets::secondary(ui, tr("Réessayer")).clicked() {
                self.queue(Command::Load);
            }
            return;
        }
        let bounds = ui.available_rect_before_wrap();
        let stacked = bounds.width() < if self.locked() { 320.0 } else { 440.0 };
        let hint = if self.busy {
            self.pending_status.unwrap_or(tr("Traitement du profil…"))
        } else if self.protection.use_phrase || self.asks_for_phrase() {
            tr("Saisissez la phrase secrète puis validez.")
        } else if self.protection.editing {
            tr("Le schéma est enregistré après la seconde saisie.")
        } else if self.locked() {
            tr("Tracez votre schéma pour ouvrir ce profil.")
        } else if self.active.is_some() {
            tr("La relance ferme les pages actives et restaure les onglets mémorisés.")
        } else {
            tr("Vos réglages restent propres à ce profil.")
        };
        let hint_height = ui
            .fonts(|fonts| {
                fonts.layout(hint.into(), theme::body(12.0), colors.muted, bounds.width())
            })
            .size()
            .y;
        let actions_height = if stacked || self.protection.editing {
            104.0
        } else {
            52.0
        };
        // Budget the actual remaining content, including hint and actions.
        // Authentication needs a 176-point grid, its status and short header.
        let compact_entry = (self.locked() || self.protection.editing)
            && bounds.height() - actions_height - hint_height - 48.0 < 360.0;
        let footer_height = actions_height
            + if compact_entry {
                16.0
            } else {
                hint_height + 32.0
            };
        let content_height =
            (bounds.height() - footer_height - if compact_entry { 8.0 } else { 16.0 }).max(0.0);
        ui.add_enabled_ui(!self.busy, |ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(bounds.width(), content_height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("profile_editor_scroll")
                        .min_scrolled_height(0.0)
                        .max_height(content_height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.profile_contents(ui, live));
                },
            );
            if self.delete_confirmation.is_some() {
                ui.ctx().request_repaint();
                return;
            }
            ui.add_space(if compact_entry { 8.0 } else { 16.0 });
            if !compact_entry {
                ui.label(RichText::new(hint).size(12.0).color(colors.muted));
                ui.add_space(12.0);
            }
            if self.protection.editing {
                self.protection_footer(ui, bounds.width());
            } else if self.locked() {
                self.unlock_footer(ui, bounds.width(), stacked);
            } else {
                let label = if self.active.is_some() {
                    tr("Enregistrer et relancer")
                } else {
                    tr("Lancer Genez")
                };
                ui.add_enabled_ui(!self.protection.editing, |ui| {
                    if stacked {
                        if widgets::secondary_sized(
                            ui,
                            tr("Enregistrer"),
                            egui::vec2(bounds.width(), 44.0),
                        )
                        .clicked()
                        {
                            self.save(false);
                        }
                        if widgets::primary_sized(ui, label, egui::vec2(bounds.width(), 52.0))
                            .clicked()
                        {
                            self.save(true);
                        }
                    } else {
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            if widgets::secondary(ui, tr("Enregistrer")).clicked() {
                                self.save(false);
                            }
                            if widgets::primary(ui, label).clicked() {
                                self.save(true);
                            }
                            if self.busy {
                                ui.spinner();
                            }
                        });
                    }
                });
            }
        });
    }
}
