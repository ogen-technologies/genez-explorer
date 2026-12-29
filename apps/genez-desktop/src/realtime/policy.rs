//! Decide what a separate call window may inherit. Never copy a network
//! route, cookies, or any profile storage into the companion.
use crate::i18n::tr;
use genez_domain::security::{
    CookiePolicy, IdentitySettings, SecurityProfile, SecuritySettings, StoragePolicy,
};
use zeroize::Zeroizing;

pub(super) const ROUTE: &str =
    "Cet onglet utilise un proxy ou un VPN. Les appels exigent une connexion directe. Vérifiez l’accès réseau dans le menu de l’onglet.";
pub(super) const MISSING_ROUTE: &str =
    "La route de cet onglet est indisponible. Vérifiez la connexion directe dans le menu de l’onglet.";
pub(super) const SITE_RULES: &str =
    "Des restrictions sont actives pour ce site. Consultez « Restrictions du site pour cette session » dans le menu du cadenas.";
const PROFILE: &str =
    "Les appels sont disponibles en profil Standard. Vérifiez le profil appliqué dans Sécurité et confidentialité.";
const INVALID: &str = "Les réglages de sécurité appliqués sont invalides.";

/// Snapshot the values authorising a single document. Compare without
/// rebuilding a locale-dependent identity on every UI frame.
#[derive(PartialEq, Eq)]
pub(super) struct CallPolicy {
    identity: IdentitySettings,
    agent: String,
    dnt: bool,
    gpc: bool,
    javascript: bool,
    storage: StoragePolicy,
    cookies: CookiePolicy,
}

impl CallPolicy {
    pub fn from_settings(s: &SecuritySettings, genspeak: bool) -> Result<Self, &'static str> {
        if s.profile != SecurityProfile::Standard {
            return Err(PROFILE);
        }
        if s.route.is_some() {
            return Err(ROUTE);
        }
        s.validate().map_err(|_| INVALID)?;
        let policy = Self {
            identity: s.identity.clone(),
            agent: s.user_agent.clone(),
            dnt: s.send_dnt,
            gpc: s.send_gpc,
            javascript: s.javascript,
            storage: s.storage,
            cookies: s.cookies,
        };
        // Only the dedicated GenSpeak screen offers a one-window exception.
        if !genspeak {
            if !policy.javascript {
                return Err(tr("JavaScript est désactivé dans Connexions et suivi."));
            }
            if !policy.allows_cookies() {
                return Err(tr("La politique de cookies ne permet pas les cookies temporaires de la fenêtre d’appel."));
            }
            if policy.storage != StoragePolicy::PageMemory {
                return Err(tr(
                    "Le stockage Web temporaire est désactivé dans Cookies et stockage.",
                ));
            }
            if policy.custom_device() {
                return Err(tr("La fenêtre d’appel ne peut pas reprendre la plateforme ou le nombre de processeurs personnalisé."));
            }
        }
        Ok(policy)
    }

    pub fn matches(&self, s: &SecuritySettings) -> bool {
        s.profile == SecurityProfile::Standard
            && s.route.is_none()
            && self.identity == s.identity
            && self.agent == s.user_agent
            && self.dnt == s.send_dnt
            && self.gpc == s.send_gpc
            && self.javascript == s.javascript
            && self.storage == s.storage
            && self.cookies == s.cookies
    }

    fn allows_cookies(&self) -> bool {
        matches!(
            self.cookies,
            CookiePolicy::Session | CookiePolicy::Persistent
        )
    }

    fn custom_device(&self) -> bool {
        self.identity.platform != IdentitySettings::default_platform()
            || self.identity.hardware_concurrency.is_some()
    }

    /// What the user must approve before launch. The HTTP preferences can
    /// be honoured, but Qt cannot reproduce every Servo navigator getter.
    pub fn consent(&self) -> Option<String> {
        let mut changes = Vec::new();
        if !self.javascript {
            changes.push("JavaScript");
        }
        if !self.allows_cookies() {
            changes.push(tr("les cookies temporaires"));
        }
        if self.storage != StoragePolicy::PageMemory {
            changes.push(tr("le stockage Web temporaire"));
        }
        let mut details = Vec::new();
        if !changes.is_empty() {
            details.push(tr_format!(
                "Cette fenêtre utilisera {}.",
                "This window will use {}.",
                changes.join(", ")
            ));
        }
        if self.custom_device() {
            details.push(tr("Le site pourra voir la plateforme et le nombre de processeurs réels de cet appareil.").into());
        }
        if self.dnt || self.gpc {
            let signals = match (self.dnt, self.gpc) {
                (true, true) => tr("DNT et Sec-GPC"),
                (true, false) => "DNT",
                _ => "Sec-GPC",
            };
            details.push(tr_format!("Envoi de {signals} en HTTP. Les scripts du site peuvent lire des valeurs différentes.", "Sending {signals} over HTTP. Site scripts may see different values."));
        }
        (!details.is_empty()).then(|| details.join(" "))
    }

    pub fn launch_frame(&self, url: &str) -> Result<Zeroizing<Vec<u8>>, &'static str> {
        // Keep the native Chromium UA for unmodified profiles. Explicit
        // identifiers, including older saved ones, travel only on the pipe.
        let custom_agent =
            (self.agent != SecuritySettings::default_user_agent()).then_some(&self.agent);
        let prefs = serde_json::json!({
            "version": 1, "languages": self.identity.languages, "user_agent": custom_agent,
            "dnt": self.dnt, "gpc": self.gpc
        });
        let mut frame = Zeroizing::new(serde_json::to_vec(&(url, prefs)).map_err(|_| INVALID)?);
        if frame.len() > 12_288 {
            return Err(INVALID);
        }
        frame.push(b'\n');
        Ok(frame)
    }
}
