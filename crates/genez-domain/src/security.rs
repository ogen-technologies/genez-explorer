use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use url::Url;

/// A preset. LockedDown additionally disables all network navigations.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecurityProfile {
    #[default]
    Standard,
    /// Legacy read-only profile. Keep the serialized name for saved profiles.
    Balanced,
    /// Explicit opt-in to native site interaction with volatile storage.
    BalancedInteractive,
    Strict,
    LockedDown,
}

impl SecurityProfile {
    pub fn native_network(self) -> bool {
        matches!(self, Self::Standard | Self::BalancedInteractive)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CookiePolicy {
    #[default]
    RejectAll,
    /// Only first-party cookies, kept in memory for the current session.
    SessionFirstParty,
    /// Native cookies for all origins, retained in memory rather than on disk.
    Session,
    /// Keep only cookies with a server-specified lifetime across launches.
    Persistent,
}

/// JavaScript reads are independently controlled from script execution.
/// The transport enforces GET/HEAD and native CORS/preflight semantics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum JavascriptNetworkPolicy {
    #[default]
    DenyAll,
    SameOriginRead,
    CorsRead,
}

/// Volatile WebStorage owned by the page runtime. Standard keeps that runtime
/// across navigations within one tab; protected profiles recreate it per page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StoragePolicy {
    #[default]
    RejectAll,
    PageMemory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestKind {
    Document,
    Script,
    Stylesheet,
    Image,
    Frame,
    Media,
    Fetch,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyDecision {
    pub allowed: bool,
    pub reason: String,
}

impl PolicyDecision {
    fn allow(reason: &str) -> Self {
        Self {
            allowed: true,
            reason: reason.to_owned(),
        }
    }

    fn deny(reason: &str) -> Self {
        Self {
            allowed: false,
            reason: reason.to_owned(),
        }
    }
}

/// Persisted browser identity. These values configure native getters and HTTP
/// defaults together; changing them requires a new page-runtime session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IdentitySettings {
    /// Ordered language tags; the first controls native navigator.language.
    pub languages: Vec<String>,
    pub platform: String,
    /// None keeps Servo's actual CPU count. An override changes the native
    /// advertised value, not the hardware or the JavaScript execution budget.
    pub hardware_concurrency: Option<u16>,
}

impl Default for IdentitySettings {
    fn default() -> Self {
        Self {
            // Use Servo's system-locale provider. POSIX C/malformed environment
            // locales cannot form an HTTP language preference; retain its fallback.
            languages: vec![sys_locale::get_locale()
                .filter(|language| valid_language_tag(language))
                .unwrap_or_else(|| "en-US".into())],
            platform: Self::default_platform().into(),
            hardware_concurrency: None,
        }
    }
}

impl IdentitySettings {
    pub fn default_platform() -> &'static str {
        if cfg!(target_os = "windows") {
            "Win32"
        } else if cfg!(target_os = "macos") {
            "Mac"
        } else if cfg!(target_os = "ios") {
            "iOS"
        } else {
            "Linux"
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.languages.is_empty() || self.languages.len() > 8 {
            return Err("L’identité doit contenir entre 1 et 8 langues.".into());
        }
        let mut unique = BTreeSet::new();
        for language in &self.languages {
            if !valid_language_tag(language) || !unique.insert(language.to_ascii_lowercase()) {
                return Err("Langue invalide ou dupliquée : utilisez des tags comme fr-FR ou en-US, sans poids HTTP ni caractères de contrôle.".into());
            }
        }
        if self.platform.is_empty()
            || self.platform.len() > 64
            || self.platform.trim() != self.platform
            || !self.platform.is_ascii()
            || self.platform.bytes().any(|byte| byte.is_ascii_control())
        {
            return Err("La plateforme doit contenir entre 1 et 64 caractères ASCII sans caractères de contrôle.".into());
        }
        if self
            .hardware_concurrency
            .is_some_and(|value| !(1..=256).contains(&value))
        {
            return Err("Le nombre de processeurs annoncé doit être compris entre 1 et 256, ou rester automatique.".into());
        }
        Ok(())
    }

    /// A single language retains Servo's current wire value exactly. Additional
    /// languages have deterministic descending weights from the same list.
    pub fn accept_language(&self) -> String {
        self.languages
            .iter()
            .enumerate()
            .map(|(index, language)| {
                if index == 0 {
                    language.clone()
                } else {
                    format!("{language};q=0.{}", 10usize.saturating_sub(index))
                }
            })
            .collect::<Vec<_>>()
            .join(",")
    }
}

fn valid_language_tag(language: &str) -> bool {
    let mut parts = language.split('-');
    let first = parts.next().unwrap_or("");
    language.len() <= 32
        && (2..=8).contains(&first.len())
        && first.bytes().all(|byte| byte.is_ascii_alphabetic())
        && parts.all(|part| {
            !part.is_empty()
                && part.len() <= 8
                && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecuritySettings {
    pub profile: SecurityProfile,
    pub https_only: bool,
    pub block_third_party: bool,
    /// Enable JavaScript in the configured page runtime.
    pub javascript: bool,
    #[serde(default)]
    pub javascript_network: JavascriptNetworkPolicy,
    #[serde(default)]
    pub storage: StoragePolicy,
    pub send_dnt: bool,
    pub send_gpc: bool,
    pub user_agent: String,
    #[serde(default)]
    pub identity: IdentitySettings,
    pub blocked_domains: BTreeSet<String>,
    /// Retain the user's filter list while Standard is selected. Never
    /// applied to requests or passed to a page process.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub inactive_blocked_domains: BTreeSet<String>,
    pub cookies: CookiePolicy,
    /// Parent-only runtime selection. Never serialize proxy credentials to a worker.
    #[serde(skip)]
    pub route: Option<std::sync::Arc<crate::network::Route>>,
    #[serde(default)]
    pub history_disabled: bool,
}

/// Validated, immutable policy snapshot for a request batch or document.
///
/// Blocked hosts are canonicalized once. Evaluation performs lookups for the
/// target host and its parent suffixes rather than scanning the blocklist.
#[derive(Debug, Clone)]
pub struct CompiledSecurityPolicy {
    profile: SecurityProfile,
    https_only: bool,
    block_third_party: bool,
    javascript: bool,
    javascript_network: JavascriptNetworkPolicy,
    blocked_domains: BTreeSet<String>,
}

impl Default for SecuritySettings {
    fn default() -> Self {
        Self::for_profile(SecurityProfile::Standard)
    }
}

impl SecuritySettings {
    /// Keep the compatibility tokens of the bundled Servo default (0.7.0),
    /// including its rv/Firefox version, while identifying our own browser.
    /// Match engines/genez-servo/vendor/servo-config/prefs.rs when upgrading it.
    pub fn default_user_agent() -> String {
        let platform = if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            "Windows NT 10.0; Win64; x86_64".to_owned()
        } else if cfg!(target_os = "macos") {
            "Macintosh; Intel Mac OS X 10.15".to_owned()
        } else {
            format!("X11; Linux {}", std::env::consts::ARCH)
        };
        format!(
            "Mozilla/5.0 ({platform}; rv:153.0) Servo/0.7.0 Firefox/153.0 Genez/{}",
            env!("CARGO_PKG_VERSION")
        )
    }

    /// Servo cannot enforce first-party-only cookies. Legacy filtered
    /// profiles have always rejected every cookie in the desktop browser.
    pub fn for_servo(profile: SecurityProfile) -> Self {
        let mut settings = Self::for_profile(profile);
        if !profile.native_network() {
            settings.cookies = CookiePolicy::RejectAll;
        }
        settings
    }

    pub fn for_profile(profile: SecurityProfile) -> Self {
        let standard = profile == SecurityProfile::Standard;
        let restricted = matches!(
            profile,
            SecurityProfile::Strict | SecurityProfile::LockedDown
        );
        Self {
            profile,
            https_only: restricted,
            block_third_party: restricted,
            javascript: profile != SecurityProfile::LockedDown,
            javascript_network: match profile {
                SecurityProfile::Strict => JavascriptNetworkPolicy::SameOriginRead,
                SecurityProfile::Standard
                | SecurityProfile::Balanced
                | SecurityProfile::BalancedInteractive => JavascriptNetworkPolicy::CorsRead,
                SecurityProfile::LockedDown => JavascriptNetworkPolicy::DenyAll,
            },
            storage: if profile.native_network() {
                StoragePolicy::PageMemory
            } else {
                StoragePolicy::RejectAll
            },
            send_dnt: !standard,
            send_gpc: !standard,
            user_agent: Self::default_user_agent(),
            identity: IdentitySettings::default(),
            blocked_domains: BTreeSet::new(),
            inactive_blocked_domains: BTreeSet::new(),
            route: None,
            history_disabled: false,
            cookies: if standard {
                CookiePolicy::Persistent
            } else if profile == SecurityProfile::BalancedInteractive {
                CookiePolicy::Session
            } else if restricted {
                CookiePolicy::RejectAll
            } else {
                CookiePolicy::SessionFirstParty
            },
        }
    }

    /// Validate untrusted settings before constructing outbound HTTP headers.
    pub fn validate(&self) -> Result<(), String> {
        self.compile().map(|_| ())
    }

    /// Validate and canonicalize settings once for repeated policy decisions.
    pub fn compile(&self) -> Result<CompiledSecurityPolicy, String> {
        if self.profile == SecurityProfile::Standard
            && (self.https_only
                || self.block_third_party
                || !self.blocked_domains.is_empty()
                || self.javascript_network != JavascriptNetworkPolicy::CorsRead)
        {
            return Err("Le mode Standard utilise le réseau natif sans filtres Genez. Choisissez un profil Équilibré ou Strict pour appliquer ces règles.".into());
        }
        if self.profile == SecurityProfile::BalancedInteractive
            && (self.block_third_party
                || self.javascript_network != JavascriptNetworkPolicy::CorsRead
                || self.cookies == CookiePolicy::SessionFirstParty)
        {
            return Err("Ces restrictions nécessitent le mode Lecture filtrée ou Strict.".into());
        }
        if self.profile != SecurityProfile::Standard && !self.inactive_blocked_domains.is_empty() {
            return Err("Seul le mode Standard peut suspendre le blocage de domaines.".into());
        }
        if let Some(route) = &self.route {
            route.validate()?;
        }
        if self.cookies == CookiePolicy::Persistent && self.profile != SecurityProfile::Standard {
            return Err("La conservation des cookies nécessite le mode Standard.".into());
        }
        self.identity.validate()?;
        if self.user_agent.is_empty()
            || self.user_agent.len() > 256
            || !self.user_agent.is_ascii()
            || self.user_agent.bytes().any(|byte| byte.is_ascii_control())
        {
            return Err(
                "Le User-Agent doit contenir entre 1 et 256 caractères ASCII sans caractères de contrôle."
                    .to_owned(),
            );
        }
        if self.blocked_domains.len() + self.inactive_blocked_domains.len() > 1_024 {
            return Err("La liste de blocage est limitée à 1 024 domaines.".to_owned());
        }
        for domain in &self.inactive_blocked_domains {
            canonical_blocked_host(domain)?;
        }
        let blocked_domains = self
            .blocked_domains
            .iter()
            .map(|domain| canonical_blocked_host(domain))
            .collect::<Result<BTreeSet<_>, _>>()?;
        Ok(CompiledSecurityPolicy {
            profile: self.profile,
            https_only: self.https_only,
            block_third_party: self.block_third_party,
            javascript: self.javascript,
            javascript_network: self.javascript_network,
            blocked_domains,
        })
    }

    /// Convenience for isolated requests. Reuse `compile()` for request batches.
    pub fn evaluate(&self, top_level: &Url, target: &Url, kind: RequestKind) -> PolicyDecision {
        match self.compile() {
            Ok(policy) => policy.evaluate(top_level, target, kind),
            Err(_) => PolicyDecision::deny("Configuration de sécurité invalide."),
        }
    }
}

impl CompiledSecurityPolicy {
    /// Evaluate the actual target, including targets obtained from redirects.
    ///
    /// Third-party checks compare exact normalized hosts conservatively; a
    /// sibling subdomain is a third party. Documents represent top-level
    /// navigations and can change host. Scripts additionally require JavaScript
    /// to be enabled. Other resources may remain discovery-only in the engine.
    pub fn evaluate(&self, top_level: &Url, target: &Url, kind: RequestKind) -> PolicyDecision {
        if self.profile == SecurityProfile::LockedDown {
            return PolicyDecision::deny(
                "Le profil verrouillé est hors ligne : aucune navigation réseau n’est autorisée.",
            );
        }
        if !matches!(target.scheme(), "http" | "https") {
            return PolicyDecision::deny("Seules les URL HTTP et HTTPS sont autorisées.");
        }
        if !target.username().is_empty() || target.password().is_some() {
            return PolicyDecision::deny("Les identifiants intégrés aux URL sont interdits.");
        }
        let Some(target_host) = normalized_url_host(target) else {
            return PolicyDecision::deny("L’URL ne contient pas de domaine valide.");
        };
        if target
            .host_str()
            .is_some_and(crate::network::explicit_local)
            && top_level
                .host_str()
                .is_some_and(|host| !crate::network::explicit_local(host))
        {
            return PolicyDecision::deny("Une page publique ne peut pas accéder au réseau local.");
        }
        if self.https_only && target.scheme() != "https" {
            return PolicyDecision::deny("La politique impose une connexion HTTPS.");
        }
        if self.is_blocked(&target_host) {
            return PolicyDecision::deny("Ce domaine figure dans la liste de blocage.");
        }
        if matches!(kind, RequestKind::Script | RequestKind::Fetch) && !self.javascript {
            return PolicyDecision::deny(
                "JavaScript est désactivé dans les paramètres de sécurité.",
            );
        }
        if kind == RequestKind::Fetch {
            match self.javascript_network {
                JavascriptNetworkPolicy::DenyAll => {
                    return PolicyDecision::deny(
                        "Les lectures réseau JavaScript sont désactivées.",
                    );
                }
                JavascriptNetworkPolicy::SameOriginRead
                    if top_level.origin() != target.origin() =>
                {
                    return PolicyDecision::deny(
                        "La lecture JavaScript doit conserver le protocole, l’hôte et le port de la page.",
                    );
                }
                JavascriptNetworkPolicy::SameOriginRead | JavascriptNetworkPolicy::CorsRead => {}
            }
        }
        if kind == RequestKind::Media && !self.profile.native_network() {
            return PolicyDecision::deny(
                "Les médias actifs sont désactivés dans ce profil de protection.",
            );
        }
        if kind == RequestKind::Frame && !self.profile.native_network() {
            return PolicyDecision::deny(
                "Les cadres sont désactivés dans ce profil de protection.",
            );
        }
        if self.block_third_party
            && kind != RequestKind::Document
            && (!matches!(top_level.scheme(), "http" | "https")
                || normalized_url_host(top_level).as_ref() != Some(&target_host))
        {
            return PolicyDecision::deny(
                "Les ressources provenant d’un autre domaine sont bloquées.",
            );
        }
        PolicyDecision::allow(if kind == RequestKind::Document {
            "Navigation autorisée par la politique de sécurité."
        } else if kind == RequestKind::Script {
            "Script autorisé par la politique de sécurité."
        } else if kind == RequestKind::Fetch {
            "Lecture réseau JavaScript autorisée, sous réserve du contrôle CORS natif."
        } else {
            "Ressource autorisée par la politique de sécurité."
        })
    }

    /// Recheck the hostname before the parent opens a native socket, including
    /// connections through a profile route. Protocol checks belong to Fetch.
    pub fn permits_host(&self, host: &str) -> bool {
        if !self.profile.native_network() {
            return false;
        }
        if let Ok(ip) = host.parse::<std::net::Ipv6Addr>() {
            return !self.is_blocked(&format!("[{ip}]"));
        }
        canonical_blocked_host(host).is_ok_and(|normalized| !self.is_blocked(&normalized))
    }

    fn is_blocked(&self, host: &str) -> bool {
        let mut suffix = host;
        loop {
            if self.blocked_domains.contains(suffix) {
                return true;
            }
            let Some((_, parent)) = suffix.split_once('.') else {
                return false;
            };
            suffix = parent;
        }
    }
}

fn normalized_url_host(url: &Url) -> Option<String> {
    url.host_str()
        .map(|host| host.trim_end_matches('.').to_ascii_lowercase())
        .filter(|host| !host.is_empty())
}

fn canonical_blocked_host(input: &str) -> Result<String, String> {
    let invalid = || {
        "Un domaine bloqué doit être un hôte seul, sans chemin, port ni identifiants.".to_owned()
    };
    if input.is_empty()
        || input.len() > 253
        || input.starts_with('.')
        || input
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
        || input.contains(['/', '\\', '?', '#', '@'])
    {
        return Err(invalid());
    }
    let url = Url::parse(&format!("https://{input}/")).map_err(|_| invalid())?;
    if url.port().is_some() || !url.username().is_empty() || url.password().is_some() {
        return Err(invalid());
    }
    // URL parsing hides the default port, so disallow an explicit port too.
    if input.contains(':') && !(input.starts_with('[') && input.ends_with(']')) {
        return Err(invalid());
    }
    normalized_url_host(&url).ok_or_else(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(value: &str) -> Url {
        Url::parse(value).unwrap()
    }

    #[test]
    fn old_balanced_profiles_remain_filtered_and_interaction_requires_opt_in() {
        let legacy = SecuritySettings::for_servo(SecurityProfile::Balanced);
        let encoded = serde_json::to_value(&legacy).unwrap();
        assert_eq!(encoded["profile"], "Balanced");
        assert!(encoded.get("inactive_blocked_domains").is_none());
        let restored: SecuritySettings = serde_json::from_value(encoded).unwrap();
        assert_eq!(restored, legacy);
        assert!(!restored.profile.native_network());
        assert_eq!(restored.cookies, CookiePolicy::RejectAll);
        assert_eq!(restored.storage, StoragePolicy::RejectAll);
        let mut settings = SecuritySettings::for_servo(SecurityProfile::BalancedInteractive);
        let page = Url::parse("https://www.example.org").unwrap();
        assert!(settings.send_dnt && settings.send_gpc);
        assert_eq!(settings.cookies, CookiePolicy::Session);
        assert_eq!(settings.storage, StoragePolicy::PageMemory);
        assert!(settings.profile.native_network());
        for kind in [RequestKind::Frame, RequestKind::Media] {
            assert!(settings.evaluate(&page, &page, kind).allowed);
            assert!(!legacy.evaluate(&page, &page, kind).allowed);
        }
        settings.blocked_domains.insert("example.org".into());
        settings.blocked_domains.insert("[::1]".into());
        let policy = settings.compile().unwrap();
        for host in [
            "example.org",
            "CDN.Example.org.",
            "::1",
            "[::1]",
            "invalid/path",
        ] {
            assert!(!policy.permits_host(host), "{host}");
        }
        assert!(policy.permits_host("notexample.org"));
        assert!(!policy.evaluate(&page, &page, RequestKind::Document).allowed);
        settings.cookies = CookiePolicy::Persistent;
        assert!(settings.validate().is_err());
        settings.cookies = CookiePolicy::Session;
        settings.block_third_party = true;
        assert!(settings.validate().is_err());
        settings.block_third_party = false;
        settings.javascript_network = JavascriptNetworkPolicy::SameOriginRead;
        assert!(settings.validate().is_err());
    }

    #[test]
    fn standard_is_the_startup_profile_and_strict_remains_an_explicit_choice() {
        let settings = SecuritySettings::default();
        assert_eq!(SecurityProfile::default(), SecurityProfile::Standard);
        assert_eq!(settings.profile, SecurityProfile::Standard);
        assert_eq!(settings.cookies, CookiePolicy::Persistent);
        assert_eq!(settings.storage, StoragePolicy::PageMemory);
        assert_eq!(
            settings.javascript_network,
            JavascriptNetworkPolicy::CorsRead
        );
        assert!(!settings.https_only && !settings.block_third_party);
        assert!(!settings.send_dnt && !settings.send_gpc);
        assert!(settings.blocked_domains.is_empty());
        assert!(settings.javascript);
        assert!(settings.user_agent.contains("Mozilla/5.0"));
        assert!(settings.user_agent.contains("Servo/0.7.0"));
        let strict = SecuritySettings::for_profile(SecurityProfile::Strict);
        assert_eq!(strict.cookies, CookiePolicy::RejectAll);
        assert!(strict.https_only && strict.block_third_party);
        assert!(
            !strict
                .evaluate(
                    &url("https://example.com"),
                    &url("http://example.com"),
                    RequestKind::Document
                )
                .allowed
        );
        assert!(
            settings
                .evaluate(
                    &url("https://example.com"),
                    &url("http://example.com"),
                    RequestKind::Document
                )
                .allowed
        );
    }

    #[test]
    fn default_user_agent_retains_servo_compatibility_and_our_identity_in_all_profiles() {
        let user_agent = SecuritySettings::default_user_agent();
        assert!(user_agent.starts_with("Mozilla/5.0 ("));
        assert!(user_agent.contains("; rv:153.0) Servo/0.7.0 Firefox/153.0"));
        assert!(user_agent.ends_with(concat!(" Genez/", env!("CARGO_PKG_VERSION"))));
        #[cfg(target_os = "linux")]
        assert!(user_agent.contains(&format!("X11; Linux {};", std::env::consts::ARCH)));
        for profile in [
            SecurityProfile::Standard,
            SecurityProfile::Balanced,
            SecurityProfile::Strict,
            SecurityProfile::LockedDown,
        ] {
            let mut settings = SecuritySettings::for_profile(profile);
            assert_eq!(settings.user_agent, user_agent);
            assert!(settings.validate().is_ok());
            // The compatibility default must not become a whitelist for
            // explicitly customized identities.
            settings.user_agent = "Genez custom identity".into();
            assert!(settings.validate().is_ok());
        }
    }

    #[test]
    fn network_and_storage_defaults_distinguish_presets_from_missing_fields() {
        assert_eq!(
            JavascriptNetworkPolicy::default(),
            JavascriptNetworkPolicy::DenyAll
        );
        assert_eq!(StoragePolicy::default(), StoragePolicy::RejectAll);
        assert_eq!(CookiePolicy::default(), CookiePolicy::RejectAll);
        for (profile, expected) in [
            (
                SecurityProfile::Strict,
                JavascriptNetworkPolicy::SameOriginRead,
            ),
            (SecurityProfile::Balanced, JavascriptNetworkPolicy::CorsRead),
            (
                SecurityProfile::LockedDown,
                JavascriptNetworkPolicy::DenyAll,
            ),
        ] {
            let settings = SecuritySettings::for_profile(profile);
            assert_eq!(settings.javascript_network, expected);
            assert_eq!(settings.storage, StoragePolicy::RejectAll);
        }
        let standard = SecuritySettings::for_profile(SecurityProfile::Standard);
        assert_eq!(
            standard.javascript_network,
            JavascriptNetworkPolicy::CorsRead
        );
        assert_eq!(standard.storage, StoragePolicy::PageMemory);
    }

    #[test]
    fn standard_allows_frames_and_media_while_protected_profiles_keep_their_limits() {
        let top = url("https://example.com/");
        let settings = SecuritySettings::default();
        for kind in [
            RequestKind::Script,
            RequestKind::Stylesheet,
            RequestKind::Image,
            RequestKind::Frame,
            RequestKind::Fetch,
            RequestKind::Media,
        ] {
            assert!(
                settings
                    .evaluate(&top, &url("https://external.test/resource"), kind)
                    .allowed
            );
        }
        assert!(settings.evaluate(&top, &top, RequestKind::Media).allowed);
        let strict = SecuritySettings::for_profile(SecurityProfile::Strict);
        assert!(!strict.evaluate(&top, &top, RequestKind::Media).allowed);
        assert!(settings.evaluate(&top, &top, RequestKind::Frame).allowed);
    }

    #[test]
    fn standard_rejects_unsupported_filter_settings_instead_of_silently_ignoring_them() {
        let base = SecuritySettings::default();
        for field in 0..4 {
            let mut settings = base.clone();
            match field {
                0 => settings.https_only = true,
                1 => settings.block_third_party = true,
                2 => {
                    settings.blocked_domains.insert("blocked.test".into());
                }
                _ => settings.javascript_network = JavascriptNetworkPolicy::DenyAll,
            }
            let error = settings.validate().unwrap_err();
            assert!(error.contains("Équilibré ou Strict"));
            assert!(
                !settings
                    .evaluate(
                        &url("https://example.com"),
                        &url("https://example.com"),
                        RequestKind::Document
                    )
                    .allowed
            );
        }
        let mut settings = base;
        settings.javascript = false;
        settings.cookies = CookiePolicy::RejectAll;
        settings.storage = StoragePolicy::RejectAll;
        settings.user_agent = "Genez native runtime".into();
        settings.send_dnt = true;
        settings.send_gpc = true;
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn identity_defaults_migrate_old_profiles_without_changing_other_fields() {
        let original = SecuritySettings::default();
        let mut json = serde_json::to_value(&original).unwrap();
        json.as_object_mut().unwrap().remove("identity");
        let migrated: SecuritySettings = serde_json::from_value(json).unwrap();
        assert_eq!(migrated, original);
        assert!(migrated.validate().is_ok());
        assert_eq!(
            migrated.identity.platform,
            IdentitySettings::default_platform()
        );
        assert_eq!(migrated.identity.hardware_concurrency, None);

        let partial: IdentitySettings = serde_json::from_str(r#"{"languages":["fr-FR"]}"#).unwrap();
        assert_eq!(partial.languages, ["fr-FR"]);
        assert_eq!(partial.platform, original.identity.platform);
        assert_eq!(partial.hardware_concurrency, None);
    }

    #[test]
    fn identity_languages_produce_ordered_bounded_http_preferences() {
        let mut identity = IdentitySettings {
            languages: ["fr-FR", "en-US", "zh-Hans-CN", "es-419"]
                .map(String::from)
                .into(),
            ..Default::default()
        };
        assert!(identity.validate().is_ok());
        assert_eq!(
            identity.accept_language(),
            "fr-FR,en-US;q=0.9,zh-Hans-CN;q=0.8,es-419;q=0.7"
        );
        identity.languages = vec!["en-US".into()];
        assert_eq!(identity.accept_language(), "en-US");
        for hardware in [None, Some(1), Some(256)] {
            identity.hardware_concurrency = hardware;
            assert!(identity.validate().is_ok());
        }
    }

    #[test]
    fn identity_rejects_header_injection_invalid_tags_and_unbounded_overrides() {
        let baseline = IdentitySettings::default();
        let invalid_languages = [
            vec![],
            vec!["en-US\r\nCookie: x=1".into()],
            vec!["en_US".into()],
            vec!["en;q=0.5".into()],
            vec!["en-".into()],
            vec!["a-US".into()],
            vec!["éé".into()],
            vec!["en-US".into(), "EN-us".into()],
            vec!["en-US".into(); 9],
            vec!["en-123456789".into()],
            vec!["en-12345678-12345678-12345678-12345678".into()],
        ];
        for languages in invalid_languages {
            let identity = IdentitySettings {
                languages,
                ..baseline.clone()
            };
            assert!(identity.validate().is_err(), "{identity:?}");
        }
        for platform in [
            "",
            " Linux",
            "Linux ",
            "Linux\r\nX-Test: x",
            "Linux\0",
            "Français",
        ] {
            let identity = IdentitySettings {
                platform: platform.into(),
                ..baseline.clone()
            };
            assert!(identity.validate().is_err(), "{identity:?}");
        }
        let identity = IdentitySettings {
            platform: "a".repeat(65),
            ..baseline.clone()
        };
        assert!(identity.validate().is_err());
        for hardware in [0, 257, u16::MAX] {
            let identity = IdentitySettings {
                hardware_concurrency: Some(hardware),
                ..baseline.clone()
            };
            assert!(identity.validate().is_err());
        }
        let mut settings = SecuritySettings::default();
        settings.identity.languages.clear();
        assert!(settings.validate().is_err());
        let top = url("https://example.com/");
        assert!(!settings.evaluate(&top, &top, RequestKind::Document).allowed);
    }

    #[test]
    fn javascript_reads_require_exact_origin_and_explicit_permission() {
        let top = url("https://example.com/path");
        let mut settings = SecuritySettings::for_profile(SecurityProfile::Strict);
        for target in ["https://example.com/other?x=1", "https://EXAMPLE.com:443/"] {
            assert!(
                settings
                    .evaluate(&top, &url(target), RequestKind::Fetch)
                    .allowed
            );
        }
        for target in [
            "https://example.com:8443/",
            "http://example.com/",
            "https://cdn.example.com/",
            "https://other.test/",
        ] {
            assert!(
                !settings
                    .evaluate(&top, &url(target), RequestKind::Fetch)
                    .allowed,
                "{target}"
            );
        }
        settings.javascript_network = JavascriptNetworkPolicy::DenyAll;
        assert!(!settings.evaluate(&top, &top, RequestKind::Fetch).allowed);
        assert!(settings.evaluate(&top, &top, RequestKind::Script).allowed);
    }

    #[test]
    fn cors_read_permission_keeps_https_domains_and_third_party_restrictions() {
        let top = url("https://example.com/");
        let mut settings = SecuritySettings {
            javascript_network: JavascriptNetworkPolicy::CorsRead,
            ..SecuritySettings::for_profile(SecurityProfile::Strict)
        };
        assert!(
            settings
                .evaluate(&top, &url("https://example.com:8443/"), RequestKind::Fetch)
                .allowed
        );
        assert!(
            !settings
                .evaluate(&top, &url("https://other.test/"), RequestKind::Fetch)
                .allowed
        );
        settings.block_third_party = false;
        assert!(
            settings
                .evaluate(&top, &url("https://other.test/"), RequestKind::Fetch)
                .allowed
        );
        assert!(
            !settings
                .evaluate(&top, &url("http://other.test/"), RequestKind::Fetch)
                .allowed
        );
        settings.blocked_domains.insert("other.test".into());
        assert!(
            !settings
                .evaluate(&top, &url("https://other.test/"), RequestKind::Fetch)
                .allowed
        );
        settings.blocked_domains.clear();
        settings.javascript = false;
        assert!(!settings.evaluate(&top, &top, RequestKind::Fetch).allowed);
        let mut locked = SecuritySettings::for_profile(SecurityProfile::LockedDown);
        locked.javascript = true;
        locked.https_only = false;
        locked.block_third_party = false;
        locked.javascript_network = JavascriptNetworkPolicy::CorsRead;
        assert!(!locked.evaluate(&top, &top, RequestKind::Fetch).allowed);
    }

    #[test]
    fn locked_down_blocks_all_network_documents_even_with_relaxed_toggles() {
        let mut settings = SecuritySettings::for_profile(SecurityProfile::LockedDown);
        assert!(!settings.javascript);
        settings.https_only = false;
        settings.block_third_party = false;
        settings.javascript = true;
        let top = url("https://example.com");
        for target in [
            "https://example.com",
            "http://example.com",
            "https://another.test",
        ] {
            let decision = settings.evaluate(&top, &url(target), RequestKind::Document);
            assert!(!decision.allowed);
            assert!(decision.reason.contains("hors ligne"));
            assert!(
                !settings
                    .evaluate(&top, &url(target), RequestKind::Script)
                    .allowed
            );
            for kind in [
                RequestKind::Stylesheet,
                RequestKind::Image,
                RequestKind::Other,
            ] {
                assert!(!settings.evaluate(&top, &url(target), kind).allowed);
            }
        }
    }

    #[test]
    fn rejects_protocols_credentials_and_header_injection() {
        let top = url("https://example.com");
        let mut settings = SecuritySettings::default();
        for target in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,hello",
            "https://name:password@example.com",
        ] {
            assert!(
                !settings
                    .evaluate(&top, &url(target), RequestKind::Document)
                    .allowed,
                "{target}"
            );
        }
        for agent in [
            "Genez\r\nCookie: secret=1",
            "Genez\0",
            "Navigateur français",
            "",
        ] {
            settings.user_agent = agent.to_owned();
            assert!(settings.validate().is_err());
            assert!(!settings.evaluate(&top, &top, RequestKind::Document).allowed);
        }
        settings.user_agent = "a".repeat(257);
        assert!(settings.validate().is_err());
    }

    #[test]
    fn blocklist_checks_domain_boundaries_and_canonical_hosts() {
        let top = url("https://example.com");
        let mut settings = SecuritySettings::for_profile(SecurityProfile::Strict);
        settings.blocked_domains.insert("EXAMPLE.com.".to_owned());
        for target in [
            "https://example.com",
            "https://sub.example.com",
            "https://EXAMPLE.com./",
            "https://a.b.example.com",
        ] {
            assert!(
                !settings
                    .evaluate(&top, &url(target), RequestKind::Document)
                    .allowed,
                "{target}"
            );
        }
        for target in ["https://notexample.com", "https://example.com.evil.test"] {
            assert!(
                settings
                    .evaluate(&top, &url(target), RequestKind::Document)
                    .allowed,
                "{target}"
            );
        }
    }

    #[test]
    fn policy_is_reusable_for_redirect_targets() {
        let top = url("https://example.com");
        let mut settings = SecuritySettings::for_profile(SecurityProfile::Strict);
        settings.blocked_domains.insert("tracker.test".to_owned());
        assert!(settings.evaluate(&top, &top, RequestKind::Document).allowed);
        for redirect in [
            "http://example.com/redirect",
            "https://tracker.test/redirect",
            "https://user:pass@example.com/redirect",
        ] {
            assert!(
                !settings
                    .evaluate(&top, &url(redirect), RequestKind::Document)
                    .allowed
            );
        }
    }

    #[test]
    fn conservative_third_party_checks_preserve_top_level_navigation() {
        let settings = SecuritySettings::for_profile(SecurityProfile::Strict);
        let top = url("https://example.com");
        assert!(
            settings
                .evaluate(
                    &top,
                    &url("https://example.com.:443/image"),
                    RequestKind::Image
                )
                .allowed
        );
        assert!(
            !settings
                .evaluate(
                    &top,
                    &url("https://cdn.example.com/image"),
                    RequestKind::Image
                )
                .allowed
        );
        assert!(
            !settings
                .evaluate(
                    &top,
                    &url("https://example.com.evil.test/image"),
                    RequestKind::Image
                )
                .allowed
        );
        assert!(
            settings
                .evaluate(&top, &url("https://other.test"), RequestKind::Document)
                .allowed
        );
        for profile in [
            SecurityProfile::Balanced,
            SecurityProfile::Strict,
            SecurityProfile::LockedDown,
        ] {
            for kind in [RequestKind::Frame, RequestKind::Media] {
                assert!(
                    !SecuritySettings::for_profile(profile)
                        .evaluate(&top, &top, kind)
                        .allowed
                );
            }
        }
    }

    #[test]
    fn javascript_obeys_profile_third_party_rules_and_explicit_toggle() {
        let top = url("https://example.com");
        let same_host = url("https://example.com/script.js");
        let third_party = url("https://cdn.example.com/script.js");
        let strict = SecuritySettings::for_profile(SecurityProfile::Strict);
        assert!(strict.javascript);
        assert!(
            strict
                .evaluate(&top, &same_host, RequestKind::Script)
                .allowed
        );
        assert!(
            !strict
                .evaluate(&top, &third_party, RequestKind::Script)
                .allowed
        );
        let balanced = SecuritySettings::for_profile(SecurityProfile::Balanced);
        assert!(balanced.javascript);
        assert!(
            balanced
                .evaluate(&top, &third_party, RequestKind::Script)
                .allowed
        );
        for profile in [
            SecurityProfile::Standard,
            SecurityProfile::Balanced,
            SecurityProfile::Strict,
            SecurityProfile::LockedDown,
        ] {
            let mut settings = SecuritySettings::for_profile(profile);
            settings.javascript = false;
            for target in [&same_host, &third_party] {
                assert!(!settings.evaluate(&top, target, RequestKind::Script).allowed);
            }
        }
    }

    #[test]
    fn compiled_policy_matches_settings_for_profiles_and_request_kinds() {
        let top = url("https://safe.test");
        for profile in [
            SecurityProfile::Standard,
            SecurityProfile::Balanced,
            SecurityProfile::Strict,
            SecurityProfile::LockedDown,
        ] {
            for javascript in [false, true] {
                let mut settings = SecuritySettings::for_profile(profile);
                settings.javascript = javascript;
                if profile != SecurityProfile::Standard {
                    settings.blocked_domains.insert("EXAMPLE.COM.".to_owned());
                }
                let compiled = settings.compile().unwrap();
                for target in [
                    "https://safe.test/resource",
                    "https://cdn.safe.test/resource",
                    "http://safe.test/resource",
                    "https://a.example.com/resource",
                    "https://example.com.evil.test/resource",
                    "https://user:secret@safe.test/resource",
                    "data:text/plain,secret",
                ] {
                    let target = url(target);
                    for kind in [
                        RequestKind::Document,
                        RequestKind::Script,
                        RequestKind::Stylesheet,
                        RequestKind::Image,
                        RequestKind::Frame,
                        RequestKind::Media,
                        RequestKind::Fetch,
                        RequestKind::Other,
                    ] {
                        assert_eq!(
                            compiled.evaluate(&top, &target, kind),
                            settings.evaluate(&top, &target, kind),
                            "profile={profile:?}, javascript={javascript}, kind={kind:?}, target={target}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn compiled_blocklist_normalizes_hosts_and_checks_only_complete_suffixes() {
        let top = url("https://safe.test");
        let mut settings = SecuritySettings::for_profile(SecurityProfile::Balanced);
        settings.blocked_domains.insert("EXAMPLE.COM.".to_owned());
        settings
            .blocked_domains
            .insert("BÜCHER.example.".to_owned());
        let compiled = settings.compile().unwrap();
        // A compiled policy owns its snapshot and cannot be changed by editing
        // the UI's settings while a navigation batch is being evaluated.
        settings.blocked_domains.clear();
        for target in [
            "https://example.com./",
            "https://a.b.EXAMPLE.com/",
            "https://xn--bcher-kva.example/",
            "https://sub.bücher.example./",
        ] {
            assert!(
                !compiled
                    .evaluate(&top, &url(target), RequestKind::Document)
                    .allowed,
                "{target}"
            );
        }
        for target in [
            "https://notexample.com/",
            "https://example.com.evil.test/",
            "https://notbücher.example/",
        ] {
            assert!(
                compiled
                    .evaluate(&top, &url(target), RequestKind::Document)
                    .allowed,
                "{target}"
            );
        }
    }

    #[test]
    fn blocklist_validation_disallows_authority_confusion() {
        for blocked in [
            "",
            "example.com/path",
            "example.com:443",
            "user@example.com",
            ".example.com",
            "example.com\\evil",
            " example.com",
            "example.com?query",
        ] {
            let mut settings = SecuritySettings::for_profile(SecurityProfile::Strict);
            settings.blocked_domains.insert(blocked.to_owned());
            assert!(settings.validate().is_err(), "{blocked}");
        }
        let mut settings = SecuritySettings::for_profile(SecurityProfile::Strict);
        settings.blocked_domains.insert("bücher.example".to_owned());
        assert!(settings.validate().is_ok());
        assert!(
            !settings
                .evaluate(
                    &url("https://safe.test"),
                    &url("https://xn--bcher-kva.example"),
                    RequestKind::Document
                )
                .allowed
        );
    }
}

#[test]
fn public_pages_require_explicit_navigation_to_local_addresses() {
    let settings = SecuritySettings::default();
    let page = Url::parse("https://site.test/").unwrap();
    for host in [
        "localhost.",
        "127.1",
        "[::ffff:127.0.0.1]",
        "169.254.1.1",
        "10.0.0.5",
        "[::1]",
        "[fe80::1]",
    ] {
        let target = Url::parse(&format!("https://{host}/")).unwrap();
        assert!(
            !settings
                .evaluate(&page, &target, RequestKind::Image)
                .allowed,
            "{host}"
        );
        assert!(
            !settings
                .evaluate(&page, &target, RequestKind::Document)
                .allowed,
            "{host}"
        );
        assert!(
            settings
                .evaluate(&target, &target, RequestKind::Document)
                .allowed
        );
    }
}
