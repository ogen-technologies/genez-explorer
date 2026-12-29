//! Contextual site facts. Global policy settings are not transport evidence,
//! tracker measurements or per-origin permission grants.
use crate::i18n::tr;
use eframe::egui::{self, Align2, RichText, Sense};

use crate::{
    app::{GenezApp, View},
    theme,
    widgets::{self, Icon},
};

/// The shell owns the popover's title, frame, placement and dismissal.
pub(super) fn show(app: &mut GenezApp, ui: &mut egui::Ui) {
    let colors = theme::colors(ui.ctx());
    let tab = app.browser.active();
    let address = tab
        .map(|tab| tab.committed_address().unwrap_or(&tab.address))
        .unwrap_or_default();
    // normalize_address can also build search URLs. Only pass explicit web
    // addresses so a local or opaque page never acquires a search origin.
    let explicit_web_address = address
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
        || address
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"));
    let url = explicit_web_address
        .then(|| genez_application::normalize_address(address).ok())
        .flatten();
    let origin = url.as_ref().map(|url| url.origin().ascii_serialization());
    let confirmed = tab.is_some_and(|t| t.committed_address().is_some() && t.live_page);
    let origin_label = if tab.is_some_and(|t| t.committed_address().is_some() && t.loading) {
        tr("Dernière origine confirmée")
    } else if tab.is_some_and(|tab| tab.loading) {
        tr("Origine demandée")
    } else if tab.is_some_and(|tab| tab.error.is_some()) {
        tr("Origine de l’adresse")
    } else if origin.is_some() {
        tr("Origine consultée")
    } else {
        tr("Aucune origine réseau évaluée")
    };
    let origin_text = origin.as_deref().unwrap_or(if address.is_empty() {
        tr("Nouvel onglet")
    } else {
        tr("Origine non disponible")
    });
    ui.add(
        egui::Label::new(
            RichText::new(origin_text)
                .font(theme::heading(16.0))
                .color(colors.text),
        )
        .truncate(),
    )
    .on_hover_text(origin_text);
    ui.label(RichText::new(origin_label).size(12.0).color(colors.muted));
    let settings = &app.browser.settings;
    let live = app.browser.uses_live_engine();
    let active = crate::security_view::profile_label(settings.profile, live);
    ui.label(tr_format!(
        "Profil de protection · {}",
        "Protection mode · {}",
        active
    ));
    if live {
        if !settings.profile.native_network() {
            theme::description(ui, tr("Ce mode bloque les cookies et les formulaires POST. Pour vous connecter à un site, choisissez Équilibré ou Standard dans les paramètres de confidentialité."));
        } else if let Some(limit) = crate::security_view::interaction_limit(settings) {
            ui.colored_label(colors.warning, limit);
        }
    }
    ui.add_space(16.0);

    let (connection, connection_icon, connection_details) = match url.as_ref().map(|url| url.scheme()) {
        Some("https") => (
            "HTTPS",
            Icon::Lock,
            tr("L’adresse utilise le schéma HTTPS. Le moteur n’expose ni état TLS ni détails du certificat à cette interface."),
        ),
        Some("http") => (
            "HTTP",
            Icon::Globe,
            tr("L’adresse utilise le schéma HTTP. Aucun état TLS ni certificat n’est exposé à cette interface."),
        ),
        _ => (
            tr("Connexion"),
            Icon::Globe,
            tr("Cette adresse ne fournit aucune information de connexion réseau évaluable."),
        ),
    };
    status_row(
        ui,
        connection_icon,
        connection,
        tr("TLS : Non évalué"),
        connection_details,
    );
    status_row(
        ui,
        Icon::Shield,
        tr("Protection du pistage"),
        tr("Non évalué"),
        tr("Le moteur n’expose aucun classement des traceurs ni compteur vérifié de leurs blocages. Les réglages globaux ne mesurent pas le pistage de ce site."),
    );
    status_row(
        ui,
        Icon::Cube,
        tr("Connexion Web3"),
        tr("Non connectée"),
        tr("Aucun fournisseur Web3 n’est intégré. Les connexions dApps et les autorisations par origine ne sont pas disponibles."),
    );
    ui.add_space(12.0);
    egui::CollapsingHeader::new(tr("Comprendre ces états"))
        .id_salt("site_privacy_details")
        .show(ui, |ui| {
            theme::description(ui, connection_details);
            ui.add_space(8.0);
            theme::description(ui, tr("Les règles globales ne mesurent pas le pistage du site. Les autorisations sensibles demandées par une page restent refusées."));
        });
    ui.add_space(12.0);
    if widgets::navigation_item(
        ui,
        Icon::Settings,
        tr("Paramètres de confidentialité"),
        false,
    )
    .clicked()
    {
        app.open_view(ui.ctx(), View::Security);
    }
    if let Some(origin) = origin.filter(|_| confirmed) {
        ui.collapsing(tr("Restrictions du site pour cette session"), |ui| {
            let mut rules = app.site_rules.get(&origin).copied().unwrap_or_default();
            let previous = rules;
            ui.checkbox(&mut rules.block_copy, tr("Bloquer la copie depuis la page"));
            ui.checkbox(&mut rules.block_auth, tr("Refuser l’authentification HTTP"));
            ui.checkbox(&mut rules.block_save, tr("Masquer Enregistrer sous…"));
            if ui.button(tr("Réinitialiser pour ce site")).clicked() {
                rules = Default::default();
            }
            if rules != previous {
                if rules == Default::default() {
                    app.site_rules.remove(&origin);
                } else if app.site_rules.len() < 256 || app.site_rules.contains_key(&origin) {
                    app.site_rules.insert(origin, rules);
                } else {
                    app.notice = Some((tr("Limite de règles locales atteinte.").into(), true));
                }
            }
        });
    }
}

fn status_row(ui: &mut egui::Ui, icon: Icon, label: &str, value: &str, details: &str) {
    let colors = theme::colors(ui.ctx());
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 60.0), Sense::hover());
    widgets::paint_icon(
        ui,
        egui::pos2(rect.left() + 14.0, rect.center().y),
        icon,
        colors.muted,
        9.0,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 40.0, rect.top() + 18.0),
        Align2::LEFT_CENTER,
        label,
        theme::body(14.0),
        colors.text,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 40.0, rect.top() + 40.0),
        Align2::LEFT_CENTER,
        value,
        theme::body(12.0),
        colors.muted,
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Label,
            ui.is_enabled(),
            format!("{label} : {value}"),
        )
    });
    response.on_hover_text(details);
}
