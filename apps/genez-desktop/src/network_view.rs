//! The profile owns immutable saved routes. Tab menus only select IDs.
use crate::i18n::tr;
use crate::{theme, widgets};
use eframe::egui::{self, RichText};
use genez_domain::network::{NetworkConfig, Route, RouteKind, Secret};

pub struct RouteEditor {
    kind: RouteKind,
    name: String,
    host: String,
    port: u16,
    user: Secret,
    password: Secret,
    error: Option<String>,
}
impl Default for RouteEditor {
    fn default() -> Self {
        Self {
            kind: RouteKind::HttpConnect,
            name: String::new(),
            host: String::new(),
            port: 8080,
            user: Secret::default(),
            password: Secret::default(),
            error: None,
        }
    }
}
fn kind_label(kind: RouteKind) -> &'static str {
    match kind {
        RouteKind::HttpConnect => "HTTP CONNECT",
        RouteKind::Socks5 => "SOCKS5",
        RouteKind::Vpn => tr("VPN Linux"),
    }
}
impl RouteEditor {
    pub fn sensitive(&self) -> bool {
        !self.user.0.is_empty() || !self.password.0.is_empty()
    }
    fn add(&mut self, network: &mut NetworkConfig) -> Result<(), String> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| tr("Identifiant de route indisponible."))?;
        let vpn = self.kind == RouteKind::Vpn;
        let route = Route {
            id: format!("{:032x}", u128::from_be_bytes(bytes)),
            name: self.name.trim().to_owned(),
            kind: self.kind,
            host: self.host.trim().to_owned(),
            port: if vpn { 0 } else { self.port },
            user: if vpn {
                Secret::default()
            } else {
                self.user.clone()
            },
            password: if vpn {
                Secret::default()
            } else {
                self.password.clone()
            },
        };
        network.routes.push(route);
        if let Err(error) = network.validate() {
            network.routes.pop();
            return Err(error);
        }
        *self = Self::default();
        Ok(())
    }
    pub fn show(&mut self, ui: &mut egui::Ui, config: &mut NetworkConfig) {
        egui::CollapsingHeader::new(
            RichText::new(tr("Réseau · proxy et VPN")).font(theme::heading(15.0)),
        )
        .id_salt("network_config")
        .show(ui, |ui| self.contents(ui, config));
    }
    fn contents(&mut self, ui: &mut egui::Ui, config: &mut NetworkConfig) {
        ui.label(RichText::new(tr("Accès par défaut")).strong());
        ui.radio_value(&mut config.default_route, None, tr("Connexion directe"));
        let mut remove = None;
        for (i, route) in config.routes.iter().enumerate() {
            ui.radio_value(
                &mut config.default_route,
                Some(route.id.clone()),
                &route.name,
            );
            ui.horizontal_wrapped(|ui| {
                ui.weak(kind_label(route.kind));
                if config.default_route.as_ref() != Some(&route.id)
                    && ui.small_button(tr("Retirer")).clicked()
                {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            config.routes.remove(i);
        }
        theme::description(ui, tr("Enregistrez puis ouvrez le profil. Un clic droit sur un onglet permet de choisir une autre route. Une route indisponible bloque la connexion."));
        ui.separator();
        ui.label(RichText::new(tr("Ajouter une route")).strong());
        ui.horizontal_wrapped(|ui| {
            for kind in [RouteKind::HttpConnect, RouteKind::Socks5, RouteKind::Vpn] {
                if ui
                    .selectable_value(&mut self.kind, kind, kind_label(kind))
                    .changed()
                {
                    self.port = if kind == RouteKind::Socks5 {
                        1080
                    } else {
                        8080
                    };
                    self.host.clear();
                    self.user = Secret::default();
                    self.password = Secret::default();
                }
            }
        });
        field(ui, &mut self.name, tr("Nom de la route"), false);
        if self.kind == RouteKind::Vpn {
            field(
                ui,
                &mut self.host,
                tr("Interface active · wg0 ou tun0"),
                false,
            );
            theme::description(ui, tr("Connectez le VPN dans Linux. Genez lie les connexions et le DNS à cette interface. Un DNS associé via systemd-resolved est requis."));
        } else {
            field(ui, &mut self.host, tr("Hôte ou adresse IP"), false);
            ui.horizontal(|ui| {
                ui.label("Port");
                ui.add(egui::DragValue::new(&mut self.port).range(1..=65535));
            });
            field(ui, &mut self.user.0, tr("Identifiant facultatif"), false);
            field(
                ui,
                &mut self.password.0,
                tr("Mot de passe facultatif"),
                true,
            );
            theme::description(ui, tr("Le proxy résout les noms des sites. Les identifiants sont chiffrés sur disque. HTTP et SOCKS5 transmettent l’authentification au proxy sans chiffrement. Utilisez un réseau de confiance."));
        }
        if widgets::secondary(ui, tr("Ajouter au profil")).clicked() {
            self.error = self.add(config).err();
        }
        if let Some(error) = &self.error {
            ui.colored_label(theme::colors(ui.ctx()).error, tr(error));
        }
    }
}
fn field(ui: &mut egui::Ui, value: &mut String, label: &str, secret: bool) {
    widgets::text_field(
        ui,
        egui::TextEdit::singleline(value)
            .password(secret)
            .hint_text(label)
            .char_limit(255)
            .desired_width(f32::INFINITY)
            .min_size(egui::vec2(0., 44.)),
    );
}
