use crate::i18n::tr;
use eframe::egui::{self, RichText};
use genez_domain::security::{
    CookiePolicy, IdentitySettings, JavascriptNetworkPolicy, SecurityProfile, SecuritySettings,
    StoragePolicy,
};

use crate::{app::GenezApp, theme, widgets};

/// A local transaction shared by startup and the settings view. Editing never
/// changes the live browser; both callers commit the same validated draft.
pub struct SecurityEditor {
    pub settings: SecuritySettings,
    blocked_domains: String,
    saved_cookies: bool,
    languages: String,
    live: Option<bool>,
}

impl SecurityEditor {
    pub fn new(settings: &SecuritySettings) -> Self {
        Self {
            settings: settings.clone(),
            saved_cookies: settings.cookies == CookiePolicy::Persistent,
            blocked_domains: settings
                .blocked_domains
                .iter()
                .chain(&settings.inactive_blocked_domains)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n"),
            languages: settings.identity.languages.join(", "),
            live: None,
        }
    }

    fn preset(&mut self, profile: SecurityProfile, live: bool) {
        if profile == self.settings.profile {
            return;
        }
        let identity = self.settings.identity.clone();
        let user_agent = self.settings.user_agent.clone();
        let history = self.settings.history_disabled;
        self.settings = if live {
            SecuritySettings::for_servo(profile)
        } else {
            SecuritySettings::for_profile(profile)
        };
        self.settings.history_disabled = history;
        self.settings.identity = identity;
        self.settings.user_agent = user_agent;
        self.live = Some(live);
    }

    pub(super) fn draft(&self) -> Result<SecuritySettings, String> {
        let mut settings = self.settings.clone();
        settings.blocked_domains = self
            .blocked_domains
            .split(|character: char| character.is_whitespace() || matches!(character, ',' | ';'))
            .filter(|domain| !domain.is_empty())
            .map(str::to_lowercase)
            .collect();
        if settings.profile == SecurityProfile::Standard {
            settings.inactive_blocked_domains = std::mem::take(&mut settings.blocked_domains);
        }
        settings.identity.languages = self
            .languages
            .split(|character: char| character.is_whitespace() || character == ',')
            .filter(|language| !language.is_empty())
            .map(str::to_owned)
            .collect();
        settings.validate()?;
        if self.live == Some(true) {
            if settings.cookies == CookiePolicy::SessionFirstParty {
                return Err(tr(
                    "Le filtrage des seuls cookies propriétaires n’est pas disponible avec Servo.",
                )
                .into());
            }
            if !settings.profile.native_network() && settings.cookies == CookiePolicy::Session {
                return Err(tr(
                    "Le partage des cookies entre onglets nécessite le profil Standard ou Équilibré.",
                )
                .into());
            }
        }
        Ok(settings)
    }

    /// Fills the caller's allocated rectangle with a bounded scroll area. The
    /// caller reserves its commit/cancel controls outside this rectangle.
    pub(super) fn ui(&mut self, ui: &mut egui::Ui, live: bool) {
        let colors = theme::colors(ui.ctx());
        self.live = Some(live);
        if let Err(error) = self.draft() {
            ui.label(RichText::new(tr(&error)).size(12.0).color(colors.error));
            ui.add_space(6.0);
        }
        egui::ScrollArea::vertical()
            .id_salt("security_editor_scroll")
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .max_height(ui.available_height())
            .show(ui, |ui| {
                self.contents(ui, live);
            });
    }

    /// Unscrolled content for a parent that already owns its scroll area.
    pub(super) fn contents(&mut self, ui: &mut egui::Ui, live: bool) {
        self.live = Some(live);
        self.profile_controls(ui, live);
        ui.add_space(16.0);
        egui::CollapsingHeader::new(
            RichText::new(tr("Connexions et suivi")).font(theme::heading(15.0)),
        )
        .id_salt("security_connections")
        .show(ui, |ui| {
            ui.add_space(8.0);
            self.connection_controls(ui, live);
        });
        egui::CollapsingHeader::new(
            RichText::new(tr("Cookies et stockage")).font(theme::heading(15.0)),
        )
        .id_salt("security_storage")
        .show(ui, |ui| {
            ui.add_space(8.0);
            self.storage_controls(ui, live);
        });
        egui::CollapsingHeader::new(
            RichText::new(tr("Identité du navigateur")).font(theme::heading(15.0)),
        )
        .id_salt("security_identity")
        .show(ui, |ui| {
            ui.add_space(8.0);
            self.identity_controls(ui);
        });
        egui::CollapsingHeader::new(
            RichText::new(tr("Domaines bloqués")).font(theme::heading(15.0)),
        )
        .id_salt("security_domains")
        .show(ui, |ui| {
            theme::description(
                ui,
                tr("Un domaine par ligne. Ses sous-domaines sont inclus ; maximum 1 024 domaines."),
            );
            ui.add_space(8.0);
            ui.add_enabled_ui(self.settings.profile != SecurityProfile::Standard, |ui| {
                widgets::text_field(
                    ui,
                    egui::TextEdit::multiline(&mut self.blocked_domains)
                        .desired_width(f32::INFINITY)
                        .desired_rows(3)
                        .char_limit(270_000)
                        .font(egui::FontId::monospace(12.0))
                        .hint_text("tracker.example\npublicite.example"),
                )
            });
        });
        ui.add_space(16.0);
    }

    fn profile_controls(&mut self, ui: &mut egui::Ui, live: bool) {
        section(ui, tr("Profil de protection"));
        ui.horizontal_wrapped(|ui| {
            for profile in [
                SecurityProfile::Standard,
                SecurityProfile::BalancedInteractive,
                SecurityProfile::Balanced,
                SecurityProfile::Strict,
                SecurityProfile::LockedDown,
            ] {
                if !live && profile == SecurityProfile::BalancedInteractive {
                    continue;
                }
                if ui
                    .selectable_label(
                        self.settings.profile == profile,
                        profile_label(profile, live),
                    )
                    .on_hover_text(profile_description(profile, live))
                    .clicked()
                {
                    self.preset(profile, live);
                }
            }
        });
        theme::description(ui, profile_description(self.settings.profile, live));
        if self.settings.profile == SecurityProfile::Standard
            && !self.blocked_domains.trim().is_empty()
        {
            ui.colored_label(theme::colors(ui.ctx()).warning,
                tr("Standard suspend vos blocages de domaines. La liste sera réactivée en revenant à un mode avec filtrage."));
        }
        if self.saved_cookies && self.settings.cookies != CookiePolicy::Persistent {
            ui.colored_label(theme::colors(ui.ctx()).warning,
                tr("Enregistrer ce réglage effacera les cookies conservés sur cet appareil pour ce profil. Certains sites vous demanderont de vous reconnecter."));
        }
        if live {
            ui.add_space(6.0);
            theme::description(ui, tr("TLS, CORS et les politiques CSP des sites restent gérés par Servo. L’identité personnalisée est conservée lors d’un changement de profil."));
        }
    }

    fn connection_controls(&mut self, ui: &mut egui::Ui, live: bool) {
        let standard = self.settings.profile == SecurityProfile::Standard;
        ui.add_enabled_ui(!standard, |ui| {
            setting(
                ui,
                &mut self.settings.https_only,
                tr("HTTPS uniquement"),
                tr("Refuser HTTP, y compris après une redirection."),
            );
        });
        ui.add_enabled_ui(!self.settings.profile.native_network(), |ui| {
            setting(
                ui,
                &mut self.settings.block_third_party,
                tr("Bloquer les ressources tierces"),
                tr("Contrôler les ressources provenant d’un autre hôte avant leur téléchargement."),
            );
        });
        setting(
            ui,
            &mut self.settings.javascript,
            tr("Exécuter JavaScript"),
            if live {
                tr("SpiderMonkey dans le contexte du site, sous les règles de ce profil.")
            } else {
                tr("Boa dans un processus dédié, avec limites de durée et de mémoire.")
            },
        );
        ui.label(
            RichText::new(tr("Lectures réseau JavaScript"))
                .size(12.0)
                .strong(),
        );
        ui.add_enabled_ui(
            live && self.settings.javascript && !self.settings.profile.native_network(),
            |ui| {
                ui.radio_value(
                    &mut self.settings.javascript_network,
                    JavascriptNetworkPolicy::DenyAll,
                    tr("Bloquer les lectures réseau"),
                );
                ui.radio_value(
                    &mut self.settings.javascript_network,
                    JavascriptNetworkPolicy::SameOriginRead,
                    tr("Autoriser vers la même origine"),
                );
                ui.radio_value(
                    &mut self.settings.javascript_network,
                    JavascriptNetworkPolicy::CorsRead,
                    tr("Respecter les règles CORS du site"),
                );
            },
        );
        theme::description(
            ui,
            if live && standard {
                tr("Réseau natif Servo : requêtes, cadres et formulaires des sites, sans les filtres de domaines Genez.")
            } else if live && self.settings.profile.native_network() {
                tr("Les requêtes, cadres et formulaires utilisent le réseau natif. Vos domaines bloqués et la règle HTTPS restent appliqués.")
            } else if live {
                tr("GET et HEAD uniquement. La même origine exige le même protocole, hôte et port ; CORS et les prévols restent contrôlés par le moteur.")
            } else {
                tr("Le cœur interne ne fournit pas d’API réseau JavaScript.")
            },
        );
        ui.add_space(12.0);
        setting(
            ui,
            &mut self.settings.send_dnt,
            tr("Envoyer Do Not Track"),
            tr("Envoyer DNT: 1. Le site décide de respecter ce signal."),
        );
        setting(
            ui,
            &mut self.settings.send_gpc,
            tr("Envoyer Global Privacy Control"),
            tr("Envoyer Sec-GPC: 1 avec les requêtes de navigation."),
        );
    }

    fn storage_controls(&mut self, ui: &mut egui::Ui, live: bool) {
        let standard = self.settings.profile == SecurityProfile::Standard;
        ui.label(
            RichText::new(tr("Politique des cookies"))
                .size(12.0)
                .strong(),
        );
        ui.radio_value(
            &mut self.settings.cookies,
            CookiePolicy::RejectAll,
            tr("Refuser tous les cookies"),
        );
        ui.add_enabled_ui(standard, |ui| {
            ui.radio_value(
                &mut self.settings.cookies,
                CookiePolicy::Persistent,
                tr("Selon le site · conservation chiffrée"),
            );
        });
        ui.add_enabled_ui(self.settings.profile.native_network(), |ui| {
            ui.radio_value(
                &mut self.settings.cookies,
                CookiePolicy::Session,
                tr("Pendant la session du profil"),
            );
        });
        ui.add_enabled_ui(!live, |ui| {
            ui.radio_value(
                &mut self.settings.cookies,
                CookiePolicy::SessionFirstParty,
                tr("Cookies propriétaires en session"),
            );
        });
        theme::description(
            ui,
            if self.settings.profile.native_network() {
                tr("Partagés entre onglets du même profil et de la même route. Les cookies tiers sont isolés par site.")
            } else if live {
                tr("Les cookies sont refusés dans ce profil. Standard et Équilibré permettent les cookies.")
            } else {
                tr("Stockage HTTP limité aux cookies propriétaires compatibles ; leurs valeurs sont exclues du journal.")
            },
        );
        ui.add_space(12.0);
        ui.label(RichText::new(tr("Stockage Web")).size(12.0).strong());
        ui.add_enabled_ui(live, |ui| {
            ui.radio_value(
                &mut self.settings.storage,
                StoragePolicy::RejectAll,
                tr("Refuser le stockage Web"),
            );
            ui.radio_value(
                &mut self.settings.storage,
                StoragePolicy::PageMemory,
                tr("Autoriser le stockage temporaire"),
            );
        });
        theme::description(
            ui,
            if live && self.settings.profile.native_network() {
                tr("localStorage et sessionStorage restent en mémoire, isolés par origine et par onglet. Ils sont effacés à la fermeture de l’onglet ou à la purge.")
            } else if live {
                tr("Le stockage reste en mémoire dans la page ; il est perdu à la navigation, au rechargement, à la fermeture ou à la purge.")
            } else {
                tr("Le cœur interne ne fournit pas de stockage Web.")
            },
        );
    }

    fn identity_controls(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("User-Agent").size(12.0).strong());
        widgets::text_field(
            ui,
            egui::TextEdit::singleline(&mut self.settings.user_agent)
                .min_size(egui::vec2(0.0, 44.0))
                .vertical_align(egui::Align::Center)
                .desired_width(f32::INFINITY)
                .char_limit(256),
        );
        theme::description(ui, tr("1 à 256 caractères ASCII. Une personnalisation peut modifier la version du site reçue ; elle ne masque pas votre adresse IP."));
        if widgets::secondary(ui, tr("Rétablir l’identifiant compatible")).clicked() {
            self.settings.user_agent = SecuritySettings::default_user_agent();
        }
        ui.add_space(12.0);
        ui.label(
            RichText::new(tr("Langues, par ordre de préférence"))
                .size(12.0)
                .strong(),
        );
        widgets::text_field(
            ui,
            egui::TextEdit::singleline(&mut self.languages)
                .min_size(egui::vec2(0.0, 44.0))
                .vertical_align(egui::Align::Center)
                .desired_width(f32::INFINITY)
                .char_limit(272)
                .hint_text("fr-FR, en-US"),
        );
        theme::description(ui, tr("1 à 8 tags de langue, séparés par des virgules. La première langue est prioritaire ; les poids HTTP sont calculés automatiquement."));
        theme::description(
            ui,
            tr("La même liste est utilisée pour Accept-Language et les langues annoncées aux sites."),
        );
        ui.add_space(12.0);
        ui.label(RichText::new(tr("Plateforme annoncée")).size(12.0).strong());
        widgets::text_field(
            ui,
            egui::TextEdit::singleline(&mut self.settings.identity.platform)
                .min_size(egui::vec2(0.0, 44.0))
                .vertical_align(egui::Align::Center)
                .desired_width(f32::INFINITY)
                .char_limit(64)
                .hint_text("Linux"),
        );
        theme::description(
            ui,
            tr("Valeur de navigator.platform : 1 à 64 caractères ASCII."),
        );
        if widgets::secondary(ui, tr("Rétablir la plateforme native")).clicked() {
            self.settings.identity.platform = IdentitySettings::default_platform().into();
        }
        ui.add_space(12.0);
        let mut automatic = self.settings.identity.hardware_concurrency.is_none();
        if widgets::settings_switch(
            ui,
            &mut automatic,
            tr("Nombre de processeurs annoncé : automatique"),
        )
        .changed()
        {
            self.settings.identity.hardware_concurrency = if automatic { None } else { Some(8) };
        }
        if let Some(value) = &mut self.settings.identity.hardware_concurrency {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr("Valeur personnalisée"));
                ui.add(egui::DragValue::new(value).range(1..=256));
            });
        }
        theme::description(ui, tr("Cette valeur personnalise navigator.hardwareConcurrency ; elle ne modifie ni votre matériel ni les ressources accordées aux pages."));
    }
}

fn cookie_sites(app: &mut GenezApp, ui: &mut egui::Ui) {
    theme::description(
        ui,
        tr("Supprimer les cookies d’un domaine vous déconnecte sur toutes les routes de ce profil."),
    );
    let sites = app
        .browser
        .site_cookies
        .lock()
        .map(|mut store| store.sites())
        .unwrap_or_default();
    if sites.is_empty() {
        ui.weak(tr("Aucun cookie conservé."));
    } else {
        egui::ScrollArea::vertical()
            .id_salt("cookie_site_list")
            .max_height(120.0)
            .show(ui, |ui| {
                for (site, count) in sites {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!("{site} · {count}"));
                        if ui.small_button(tr("Supprimer")).clicked() {
                            if let Ok(mut store) = app.browser.site_cookies.lock() {
                                store.remove_site(&site);
                            }
                        }
                    });
                }
            });
        if widgets::secondary(ui, tr("Supprimer tous les cookies")).clicked() {
            if let Ok(mut store) = app.browser.site_cookies.lock() {
                store.clear();
            }
        }
    }
}

pub fn show(app: &mut GenezApp, ui: &mut egui::Ui) {
    let colors = theme::colors(ui.ctx());
    ui.heading(tr("Sécurité et confidentialité"));
    theme::description(
        ui,
        tr("Les changements restent locaux jusqu’à leur application."),
    );
    let live = app.browser.uses_live_engine();
    egui::CollapsingHeader::new(tr("Cookies par site"))
        .id_salt("cookie_sites")
        .show(ui, |ui| cookie_sites(app, ui));
    if let Some(capabilities) = app
        .browser
        .active()
        .and_then(|tab| tab.capabilities.as_ref())
    {
        egui::CollapsingHeader::new(tr("Moteur, graphisme et audio")).show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("security_engine_details")
                .min_scrolled_height(0.0)
                .max_height((ui.available_height() * 0.35).clamp(60.0, 200.0))
                .show(ui, |ui| {
                    let graphics = match capabilities.graphics_backend {
                        genez_application::GraphicsBackend::Hardware => tr("Accélération matérielle"),
                        genez_application::GraphicsBackend::Software => tr("Rendu logiciel"),
                        genez_application::GraphicsBackend::Unknown => tr("Pilote non identifié"),
                    };
                    ui.label(format!("{graphics} · {}", capabilities.renderer));
                    if crate::gpu_startup::offload_declined() {
                        ui.label(tr("Partage sur le GPU dédié indisponible au démarrage. Genez conserve le GPU du système."));
                    }
                    if let Some(renderer) = crate::gpu::renderer_name() {
                        ui.label(tr_format!("Fenêtre · {renderer}", "Window · {renderer}"));
                    }
                    if let Some(monitor) = crate::display::summary() {
                        ui.label(monitor);
                    }
                    ui.label(tr_format!("Cadence demandée · {} Hz", "Requested refresh rate · {} Hz",
                        capabilities.refresh_rate_hz
                    ));
                    if let Some(summary) = app
                        .browser
                        .current_session_key()
                        .and_then(crate::gpu::presentation_summary)
                    {
                        ui.label(summary);
                    }
                    ui.label(tr_format!("Présentation : {}", "Presentation · {}",
                        capabilities.presentation_backend
                    ));
                    if let Some(reason) = &capabilities.presentation_fallback {
                        theme::description(ui, &tr_format!("Repli CPU : {reason}", "CPU fallback · {reason}"));
                    }
                    ui.label(tr_format!("Backend audio : {}", "Audio backend · {}",
                        match capabilities.audio_backend.as_str() {
                            "gstreamer" | "gstreamer-native" => "GStreamer",
                            "unavailable" => tr("Indisponible (bibliothèques ou plugins manquants)"),
                            "disabled" => tr("Désactivé dans cet exécutable"),
                            _ => tr("Non identifié"),
                        }
                    ));
                    if let Some(output) = &capabilities.audio_output {
                        ui.label(tr_format!("Sortie audio ouverte : {output}", "Open audio output · {output}"));
                        if output == "fakesink" {
                            theme::description(
                                ui,
                                tr("Sortie de test : aucun son n’est envoyé aux haut-parleurs."),
                            );
                        }
                    } else {
                        theme::description(ui, tr("Aucun périphérique audio confirmé pour le moment."));
                    }
                    if let Some(message) = &capabilities.media_error {
                        ui.colored_label(colors.error, message);
                    }
                    if let Some(message) = &capabilities.media_warning {
                        ui.colored_label(colors.warning, message);
                    }
                    ui.label(tr_format!("Web Animations : {} · WebGL : {} · MSE : {}", "Web Animations · {} / WebGL · {} / MSE · {}",
                        if capabilities.web_animations {
                            "actif"
                        } else {
                            "inactif"
                        },
                        if capabilities.webgl {
                            tr("compilé")
                        } else {
                            tr("non compilé")
                        },
                        if capabilities.media_source {
                            "actif"
                        } else {
                            "indisponible"
                        }
                    ));
                });
        });
    }
    ui.add_space(12.0);
    let draft = app.security.draft();
    let dirty = draft.as_ref() != Ok(&app.browser.settings);
    let stacked = ui.available_width() < 620.0;
    let footer_height = if stacked { 164.0 } else { 112.0 };
    let height = (ui.available_height() - footer_height).max(0.0);
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), height),
        egui::Layout::top_down(egui::Align::Min),
        |ui| app.security.ui(ui, live),
    );
    ui.add_space(12.0);
    ui.label(
        RichText::new(if dirty {
            tr("Modifications en attente")
        } else {
            tr("Configuration appliquée")
        })
        .size(12.0)
        .color(if dirty { colors.warning } else { colors.muted }),
    );
    ui.add_space(8.0);
    let mut apply = false;
    let mut cancel = false;
    let apply_label = if app.profiles.is_some() {
        tr("Enregistrer et relancer")
    } else {
        tr("Appliquer les changements")
    };
    if stacked {
        let width = ui.available_width();
        ui.add_enabled_ui(dirty, |ui| {
            cancel = widgets::secondary_sized(
                ui,
                tr("Annuler les modifications"),
                egui::vec2(width, 44.0),
            )
            .clicked();
        });
        ui.add_enabled_ui(dirty && draft.is_ok(), |ui| {
            apply = widgets::primary_sized(ui, apply_label, egui::vec2(width, 52.0)).clicked();
        });
    } else {
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.add_enabled_ui(dirty, |ui| {
                cancel = widgets::secondary(ui, tr("Annuler les modifications")).clicked();
            });
            ui.add_enabled_ui(dirty && draft.is_ok(), |ui| {
                apply = widgets::primary(ui, apply_label).clicked();
            });
        });
    }
    if cancel {
        app.security = SecurityEditor::new(&app.browser.settings);
    }
    if apply {
        if let Ok(settings) = draft {
            match app.apply_security(settings) {
                Ok(()) => {
                    app.notice = Some((
                        if app.profiles.is_some() {
                            tr("Enregistrement et relance en cours…")
                        } else {
                            tr("La configuration a été appliquée.")
                        }
                        .into(),
                        false,
                    ))
                }
                Err(error) => app.notice = Some((error, true)),
            }
        }
    }
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).font(theme::heading(15.0)));
    ui.add_space(6.0);
}

pub(super) fn profile_label(profile: SecurityProfile, live: bool) -> &'static str {
    match profile {
        SecurityProfile::Standard => "Standard",
        SecurityProfile::Balanced if live => tr("Lecture filtrée"),
        SecurityProfile::Balanced | SecurityProfile::BalancedInteractive => tr("Équilibré"),
        SecurityProfile::Strict => "Strict",
        SecurityProfile::LockedDown => tr("Verrouillé"),
    }
}

/// A restriction of the active Servo session, independent of any pending edits.
pub(super) fn interaction_limit(settings: &SecuritySettings) -> Option<&'static str> {
    if !settings.profile.native_network() {
        return Some(profile_label(settings.profile, true));
    }
    if !settings.javascript {
        return Some(tr("JavaScript désactivé"));
    }
    (settings.cookies == CookiePolicy::RejectAll).then(|| tr("Cookies refusés"))
}

fn profile_description(profile: SecurityProfile, live: bool) -> &'static str {
    match profile {
        SecurityProfile::Standard => tr("Sites HTTPS et HTTP, JavaScript, cadres et cookies selon le site. Aucun filtrage Genez de domaines par défaut."),
        SecurityProfile::BalancedInteractive => tr("Sites interactifs et blocage de domaines. Par défaut, cookies de session, stockage temporaire et signaux DNT et GPC."),
        SecurityProfile::Balanced if live => tr("Ancien mode Équilibré. Seules les lectures GET et HEAD sont autorisées. Les cookies, formulaires POST, cadres et médias sont bloqués. Pour vous connecter à un site, choisissez Équilibré ou Standard."),
        SecurityProfile::Balanced => tr("HTTP autorisé. Cookies propriétaires conservés pendant la session."),
        SecurityProfile::Strict => tr("HTTPS requis, ressources tierces bloquées et tous les cookies refusés."),
        SecurityProfile::LockedDown => tr("Hors ligne : toutes les navigations réseau sont refusées. La démonstration locale reste accessible."),
    }
}

fn setting(ui: &mut egui::Ui, value: &mut bool, label: &str, description: &str) {
    let colors = theme::colors(ui.ctx());
    widgets::settings_switch(ui, value, label);
    ui.label(RichText::new(description).size(12.0).color(colors.muted));
    ui.add_space(8.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_modes_retains_filters_and_reselecting_does_not_reset_customizations() {
        let mut original = SecuritySettings::for_servo(SecurityProfile::Balanced);
        original.blocked_domains.insert("stats.example".into());
        original.https_only = true;
        let mut editor = SecurityEditor::new(&original);
        editor.preset(SecurityProfile::Balanced, true);
        assert_eq!(editor.draft().unwrap(), original);
        editor.preset(SecurityProfile::Standard, true);
        let standard = editor.draft().unwrap();
        assert!(standard.blocked_domains.is_empty());
        assert_eq!(standard.inactive_blocked_domains, original.blocked_domains);
        let mut reopened = SecurityEditor::new(&standard);
        reopened.preset(SecurityProfile::BalancedInteractive, true);
        let interactive = reopened.draft().unwrap();
        assert!(interactive.inactive_blocked_domains.is_empty());
        assert_eq!(interactive.blocked_domains, original.blocked_domains);
        assert_eq!(interactive.cookies, CookiePolicy::Session);
        reopened.preset(SecurityProfile::Strict, true);
        assert_eq!(
            reopened.draft().unwrap().blocked_domains,
            original.blocked_domains
        );
    }

    #[test]
    fn presets_preserve_custom_identity_and_user_agent_while_changing_native_policy() {
        let mut settings = SecuritySettings {
            user_agent: "Genez custom identity".into(),
            ..Default::default()
        };
        settings.identity.languages = vec!["fr-FR".into(), "en-US".into()];
        settings.identity.platform = "Win32".into();
        settings.identity.hardware_concurrency = Some(4);
        let mut editor = SecurityEditor::new(&settings);
        for profile in [
            SecurityProfile::Strict,
            SecurityProfile::Balanced,
            SecurityProfile::Standard,
        ] {
            editor.preset(profile, true);
            let draft = editor.draft().unwrap();
            assert_eq!(draft.identity, settings.identity);
            assert_eq!(draft.user_agent, settings.user_agent);
            assert_eq!(
                draft.cookies,
                if profile == SecurityProfile::Standard {
                    CookiePolicy::Persistent
                } else {
                    CookiePolicy::RejectAll
                }
            );
        }
        editor.preset(SecurityProfile::Balanced, false);
        assert_eq!(
            editor.draft().unwrap().cookies,
            CookiePolicy::SessionFirstParty
        );
    }

    #[test]
    fn editor_draft_validates_identity_ua_and_native_limits_without_mutating_live_settings() {
        let settings = SecuritySettings::default();
        let mut editor = SecurityEditor::new(&settings);
        editor.live = Some(true);
        editor.languages = "fr-FR, en-US".into();
        assert_eq!(
            editor.draft().unwrap().identity.languages,
            ["fr-FR", "en-US"]
        );
        assert_eq!(settings, SecuritySettings::default());
        for invalid in ["", "fr-FR, FR-fr", "fr-FR;q=0.9", "not_a_tag"] {
            editor.languages = invalid.into();
            assert!(editor.draft().is_err(), "{invalid}");
        }
        editor.languages = "fr-FR".into();
        editor.settings.identity.hardware_concurrency = Some(0);
        assert!(editor.draft().is_err());
        editor.settings.identity.hardware_concurrency = None;
        editor.settings.identity.platform = "Linux\n".into();
        assert!(editor.draft().is_err());
        editor.settings.identity.platform = "Linux".into();
        editor.settings.user_agent = "bad\r\nheader".into();
        assert!(editor.draft().is_err());
        editor.settings.user_agent = settings.user_agent;
        editor.settings.cookies = CookiePolicy::SessionFirstParty;
        assert!(editor.draft().is_err());
    }

    #[test]
    fn interaction_limit_uses_effective_settings_and_distinguishes_both_balanced_modes() {
        for profile in [
            SecurityProfile::Standard,
            SecurityProfile::BalancedInteractive,
        ] {
            let mut active = SecuritySettings::for_servo(profile);
            assert_eq!(interaction_limit(&active), None);
            active.cookies = CookiePolicy::RejectAll;
            assert_eq!(interaction_limit(&active), Some(tr("Cookies refusés")));
            active.javascript = false;
            assert_eq!(interaction_limit(&active), Some(tr("JavaScript désactivé")));
        }
        assert_eq!(
            profile_label(SecurityProfile::BalancedInteractive, true),
            tr("Équilibré")
        );
        assert_eq!(
            profile_label(SecurityProfile::Balanced, false),
            tr("Équilibré")
        );
        assert_eq!(
            interaction_limit(&SecuritySettings::for_servo(SecurityProfile::Balanced)),
            Some(tr("Lecture filtrée"))
        );
    }

    #[test]
    fn startup_and_in_app_editor_render_the_same_draft_and_standard_allows_privacy_signals() {
        let mut settings = SecuritySettings {
            send_dnt: true,
            send_gpc: true,
            ..Default::default()
        };
        settings.identity.languages = vec!["fr-FR".into(), "en-US".into()];
        let ctx = egui::Context::default();
        theme::install(&ctx);
        for width in [360.0, 1000.0] {
            let mut editor = SecurityEditor::new(&settings);
            let before = editor.draft().unwrap();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 500.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| editor.ui(ui, true));
                },
            );
            assert_eq!(editor.draft().unwrap(), before);
            assert!(editor.draft().unwrap().send_dnt && editor.draft().unwrap().send_gpc);
        }
    }
}
