//! Route a user-entered GenSpeak form to the call window. Treat a full
//! invitation as a separate user decision, even if the site rewrites its URL.
use super::{policy, site, GenSpeakRequest, Invitation, HTTPS};
use crate::i18n::tr;
use crate::{
    app::{GenezApp, Panel, View},
    theme, widgets,
};
use eframe::egui;
use genez_application::SessionKey;
use genez_domain::security::SecurityProfile;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

// Match the entire canonical HTTPS authority, including its terminating slash.
const GENSPEAK: &str = "https://genspeak.ogen-technologies.com/";

pub(super) fn is_site(url: &str) -> bool {
    url.starts_with(GENSPEAK)
}

fn explicit_home(input: &str) -> bool {
    let input = input.trim();
    let input = input
        .strip_suffix("/canal")
        .or_else(|| input.strip_suffix('/'))
        .unwrap_or(input);
    let home = GENSPEAK.trim_end_matches('/');
    input.eq_ignore_ascii_case(home)
        || input.eq_ignore_ascii_case(home.trim_start_matches("https://"))
}

// GenSpeak replaces the public root with /canal during startup. This may
// happen before or after Servo reports the end of the load.
pub(super) fn public_form(url: &str) -> bool {
    matches!(url.strip_prefix(GENSPEAK), Some("" | "canal"))
}

impl GenezApp {
    // Only native controls can create a request. Never send a pasted room
    // secret to the hidden renderer: the site replaces the URL on startup,
    // and Servo's history could otherwise retain the original fragment.
    pub(crate) fn navigate_from_controls(&mut self, input: &str) -> Result<(), String> {
        let mut destination = input;
        let mut invitation = None;
        if let Some((base, _)) = input.trim().split_once(['?', '#']) {
            if explicit_home(base)
                && self.browser.uses_live_engine()
                && self.browser.settings.profile == SecurityProfile::Standard
            {
                let url = self.browser.navigation_url(input)?;
                if !is_site(url.as_str()) || site(url.as_str()).is_none() {
                    return Err(HTTPS.into());
                }
                if self.realtime.running.is_some() {
                    return Err(
                        tr("Fermez la fenêtre multimédia avant d’ouvrir une invitation.").into(),
                    );
                }
                invitation = Some(Zeroizing::new(url.into()));
                destination = GENSPEAK;
            }
        }
        self.browser.navigate(destination)?;
        self.realtime.browse_only = None;
        if self
            .realtime
            .invitation
            .as_ref()
            .is_some_and(|i| i.owner.key.tab == self.browser.active_tab)
        {
            self.realtime.invitation = None;
        }
        self.realtime.request = self
            .browser
            .current_session_key()
            .filter(|_| self.realtime.running.is_none() && explicit_home(destination))
            .map(|key| GenSpeakRequest {
                key,
                started: Instant::now(),
                invitation,
            });
        Ok(())
    }

    pub(crate) fn take_genspeak_home(&mut self) -> bool {
        let Some(request) = self.realtime.request.take() else {
            return false;
        };
        let Some(tab) = self.browser.active() else {
            return false;
        };
        if self.view != View::Browser
            || tab.session_key() != request.key
            || request.started.elapsed() > Duration::from_secs(30)
            || self.panel.is_some()
            || self.confirm_clear
            || self.tools.blocks()
            || self.address_has_focus
            || self.focus_address
            || self.realtime.running.is_some()
            || self.realtime.pending.is_some()
            || !tab.live_page
            || tab.error.is_some()
            || !public_form(&tab.address)
        {
            return false;
        }
        if tab.loading {
            self.realtime.request = Some(request);
            return false;
        }
        if !tab.page_complete || !tab.committed_address().is_some_and(public_form) {
            return false;
        }
        if let Some(link) = request.invitation {
            self.realtime.invitation = self
                .multimedia_target()
                .ok()
                .map(|owner| Invitation { owner, link });
            return false;
        }
        true
    }

    pub(crate) fn shows_genspeak(&self) -> bool {
        self.view == View::Browser
            && self.browser.uses_live_engine()
            && self.browser.active().is_some_and(|tab| {
                tab.live_page
                    && tab.error.is_none()
                    && self.realtime.browse_only != Some((tab.session_key(), tab.document_epoch))
                    && if tab.loading {
                        is_site(&tab.address)
                    } else {
                        tab.committed_address().is_some_and(is_site)
                    }
            })
    }

    pub(crate) fn genspeak_view(&mut self, ui: &mut egui::Ui) {
        let Some(tab) = self.browser.active() else {
            return;
        };
        let document = (tab.session_key(), tab.document_epoch);
        let loading = tab.loading;
        // A release over the next document must not confirm an earlier press.
        let id = egui::Id::new(("genspeak", document, tab.committed_address()));
        let top = ((ui.available_height() - 260.) * 0.4).max(16.);
        egui::ScrollArea::vertical().id_salt(id).show(ui, |ui| {
            ui.add_space(top);
            ui.vertical_centered(|ui| {
                ui.set_max_width((ui.available_width() - 24.).clamp(100., 480.));
                theme::card_for(ui.ctx()).show(ui, |ui| {
                    ui.label(egui::RichText::new("GenSpeak").font(theme::heading(24.)));
                    theme::description(ui, GENSPEAK.trim_end_matches('/'));
                    ui.add_space(16.);
                    if loading {
                        ui.spinner();
                        ui.label(tr("Chargement de GenSpeak…"));
                    } else {
                        ui.push_id(id, |ui| self.genspeak_actions(ui, document));
                    }
                });
            });
        });
    }

    fn genspeak_actions(&mut self, ui: &mut egui::Ui, document: (SessionKey, u64)) {
        if let Some(session) = &self.realtime.running {
            if session.owner.key == document.0 {
                ui.label(tr(
                    "Rejoignez votre salon dans la fenêtre d’appel de Genez.",
                ));
                theme::description(
                    ui,
                    tr("Gardez cet onglet ouvert pendant l’appel. Vous pouvez changer d’onglet."),
                );
                ui.add_space(12.);
                if widgets::primary(ui, tr("Gérer les autorisations")).clicked() {
                    let _ = session.show_permissions.try_send(());
                }
                ui.add_space(6.);
                if widgets::secondary(ui, tr("Couper et fermer")).clicked() {
                    self.realtime.close();
                }
                return;
            }
            ui.label(tr(
                "Une autre fenêtre multimédia est active. Fermez-la pour démarrer un nouvel appel.",
            ));
        } else {
            match self.multimedia_target() {
                Err(reason) => {
                    ui.label(tr(reason));
                    if reason == policy::SITE_RULES
                        && widgets::secondary(ui, tr("Confidentialité du site")).clicked()
                    {
                        self.toggle_panel(ui.ctx(), Panel::Security);
                    }
                }
                Ok(target) => {
                    let consent = target.policy.consent();
                    let invitation = self.pending_invitation().is_some();
                    if invitation {
                        ui.label(tr(
                            "Ouvrir votre invitation privée dans la fenêtre d’appel de Genez ?",
                        ));
                    } else if consent.is_some() {
                        ui.strong(tr("Autorisation pour cette fenêtre uniquement"));
                    } else {
                        ui.label(tr(
                            "Ouvrez ce lien complet dans la fenêtre d’appel de Genez.",
                        ));
                    }
                    let label = if let Some(details) = &consent {
                        ui.add_space(6.);
                        ui.label(details);
                        theme::description(ui, tr("Votre profil Standard reste inchangé. La connexion est directe et le micro demandera votre accord."));
                        tr("Autoriser cette session")
                    } else {
                        theme::description(ui, tr("Cette fenêtre temporaire utilise une connexion directe et ses propres cookies. Le micro nécessite votre accord."));
                        tr("Ouvrir GenSpeak")
                    };
                    ui.add_space(14.);
                    if ui
                        .push_id((&consent, invitation), |ui| widgets::primary(ui, label))
                        .inner
                        .clicked()
                    {
                        self.open_multimedia(ui.ctx(), Some(target));
                        return;
                    }
                }
            }
        }
        ui.add_space(8.);
        if widgets::secondary(ui, tr("Consulter sans appels")).clicked() {
            if self.pending_invitation().is_some() {
                self.realtime.invitation = None;
            }
            self.realtime.browse_only = Some(document);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn genspeak_only_public_forms_can_open_directly() {
        assert!(explicit_home("GenSpeak.ogen-technologies.com"));
        assert!(explicit_home(GENSPEAK));
        assert!(explicit_home(
            "https://genspeak.ogen-technologies.com/canal"
        ));
        for url in [
            "http://genspeak.ogen-technologies.com/",
            "https://genspeak.ogen-technologies.com.evil.test/",
            "https://genspeak.ogen-technologies.com:8443/",
            "https://genspeak.ogen-technologies.com@evil.test/",
            "https://me@genspeak.ogen-technologies.com/",
            "https://genspeak.ogen-technologies.com//",
            "https://genspeak.ogen-technologies.com/canal#invitation",
            "https://genspeak.ogen-technologies.com/?canal=test",
            "https://genspeak.ogen-technologies.com/other",
            "https://genspeak.ogen-technologies.com/search/../canal",
        ] {
            assert!(!explicit_home(url), "{url}");
            assert!(!public_form(url), "{url}");
        }
    }
}
