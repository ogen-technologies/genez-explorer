//! Persistent browser choices and bounded address-only restoration. No cookies,
//! page storage, form contents, authentication state or native runtime handles.
use genez_domain::security::SecuritySettings;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fmt, str::FromStr};
use url::Url;
use zeroize::{Zeroize, Zeroizing};

pub const FORMAT_VERSION: u32 = 1;
pub const MAX_PROFILES: usize = 32;
pub const MAX_SESSION_TABS: usize = 24;
pub const MAX_ADDRESS_BYTES: usize = 8192;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProfileId(String);

impl ProfileId {
    pub fn parse(value: &str) -> Result<Self, String> {
        if value.len() != 32
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err("Identifiant de profil invalide.".into());
        }
        Ok(Self(value.into()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl TryFrom<String> for ProfileId {
    type Error = String;
    fn try_from(value: String) -> Result<Self, String> {
        Self::parse(&value)
    }
}
impl From<ProfileId> for String {
    fn from(value: ProfileId) -> Self {
        value.0
    }
}
impl FromStr for ProfileId {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, String> {
        Self::parse(value)
    }
}
impl fmt::Display for ProfileId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, formatter)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileProtection {
    #[default]
    Device,
    Pattern,
    Passphrase,
}
impl ProfileProtection {
    pub fn requires_unlock(self) -> bool {
        !matches!(self, Self::Device)
    }
}

pub const DEFAULT_LOCK_MINUTES: u16 = 5;
pub const MIN_PASSPHRASE_CHARS: usize = 15;
pub const MAX_PASSPHRASE_CHARS: usize = 256;
fn default_lock_minutes() -> u16 {
    DEFAULT_LOCK_MINUTES
}

/// Version of the gesture-to-indices mapping, separate from the key derivation.
/// Missing historical metadata must preserve the original fixed-pixel mapping.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfilePatternInput {
    #[default]
    LegacyPixels,
    NormalizedGrid,
}

/// Only validated gestures and normalized passphrases can enter the worker.
/// No serialization or cloning. Ownership transfers to the persistence worker.
pub struct ProfileSecret {
    method: ProfileProtection,
    bytes: Zeroizing<Vec<u8>>,
}
/// Compatibility for callers constructing gestures via PatternSecret::new.
pub type PatternSecret = ProfileSecret;
impl ProfileSecret {
    pub fn new(mut points: Vec<u8>) -> Result<Self, String> {
        let mut seen = 0u16;
        if !(6..=16).contains(&points.len())
            || points.iter().any(|&point| {
                if point >= 16 || seen & (1 << point) != 0 {
                    return true;
                }
                seen |= 1 << point;
                false
            })
        {
            points.zeroize();
            return Err("Le schéma doit relier 6 à 16 points distincts.".into());
        }
        Ok(Self {
            method: ProfileProtection::Pattern,
            bytes: Zeroizing::new(points),
        })
    }

    pub fn passphrase(input: String) -> Result<Self, String> {
        let input = Zeroizing::new(input);
        let invalid =
            "Utilisez 15 à 256 caractères, sans retour à la ligne ni caractère de contrôle.";
        if input.len() > MAX_PASSPHRASE_CHARS * 4 * 4 || input.chars().any(char::is_control) {
            return Err(invalid.into());
        }
        let mut normalized = Zeroizing::new(String::with_capacity(MAX_PASSPHRASE_CHARS * 4));
        let nfc = icu_normalizer::ComposingNormalizer::new_nfc();
        for (index, ch) in nfc.normalize_iter(input.chars()).enumerate() {
            if index >= MAX_PASSPHRASE_CHARS {
                return Err(invalid.into());
            }
            normalized.push(ch);
        }
        if normalized.chars().count() < MIN_PASSPHRASE_CHARS || normalized.trim().is_empty() {
            return Err(invalid.into());
        }
        Ok(Self {
            method: ProfileProtection::Passphrase,
            bytes: Zeroizing::new(std::mem::take(&mut *normalized).into_bytes()),
        })
    }

    pub fn protection(&self) -> ProfileProtection {
        self.method
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
}
impl fmt::Debug for ProfileSecret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ProfileSecret([redacted])")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserProfile {
    pub id: ProfileId,
    pub name: String,
    #[serde(default)]
    pub settings: SecuritySettings,
    #[serde(default = "restore_by_default")]
    pub restore_tabs: bool,
    #[serde(
        default,
        skip_serializing_if = "crate::TabLayoutPreferences::is_default"
    )]
    pub tab_layout: crate::TabLayoutPreferences,
    #[serde(default = "default_lock_minutes")]
    pub lock_minutes: u16,
    #[serde(default)]
    pub network: genez_domain::network::NetworkConfig,
    #[serde(default)]
    pub cookie_choice_made: bool,
    #[serde(default)]
    pub protection: ProfileProtection,
    #[serde(default)]
    pub pattern_input: ProfilePatternInput,
    /// Presentation state only. A locked placeholder never contains identity.
    #[serde(skip)]
    pub locked: bool,
}
fn restore_by_default() -> bool {
    true
}
impl BrowserProfile {
    pub fn new(id: ProfileId, name: impl Into<String>) -> Result<Self, String> {
        let profile = Self {
            id,
            name: name.into().trim().into(),
            settings: SecuritySettings::default(),
            restore_tabs: true,
            tab_layout: Default::default(),
            lock_minutes: DEFAULT_LOCK_MINUTES,
            network: Default::default(),
            cookie_choice_made: true,
            protection: ProfileProtection::Device,
            pattern_input: ProfilePatternInput::NormalizedGrid,
            locked: false,
        };
        profile.validate()?;
        Ok(profile)
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty()
            || self.name != self.name.trim()
            || self.name.chars().count() > 64
            || self.name.len() > 256
            || self.name.chars().any(char::is_control)
        {
            return Err(
                "Le nom du profil doit contenir de 1 à 64 caractères sans contrôle.".into(),
            );
        }
        if !matches!(self.lock_minutes, 0 | 1 | 5 | 15 | 30 | 60) {
            return Err("Durée de verrouillage invalide.".into());
        }
        self.tab_layout.validate()?;
        self.network.validate()?;
        if self.settings.route.is_some() {
            return Err(
                "Une route active ne doit pas être enregistrée dans les préférences.".into(),
            );
        }
        self.settings.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileCatalog {
    pub version: u32,
    pub default_profile: ProfileId,
    pub profiles: Vec<BrowserProfile>,
    #[serde(skip)]
    pub reset_enabled: bool,
}
impl ProfileCatalog {
    pub fn new(profile: BrowserProfile) -> Result<Self, String> {
        let catalog = Self {
            version: FORMAT_VERSION,
            default_profile: profile.id.clone(),
            profiles: vec![profile],
            reset_enabled: false,
        };
        catalog.validate()?;
        Ok(catalog)
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.version != FORMAT_VERSION {
            return Err("Version du catalogue de profils non prise en charge.".into());
        }
        if self.profiles.is_empty() || self.profiles.len() > MAX_PROFILES {
            return Err("Le catalogue doit contenir de 1 à 32 profils.".into());
        }
        let mut ids = HashSet::new();
        for profile in &self.profiles {
            profile.validate()?;
            if !ids.insert(profile.id.clone()) {
                return Err("Identifiants de profil dupliqués.".into());
            }
        }
        if !ids.contains(&self.default_profile) {
            return Err("Le profil par défaut est absent du catalogue.".into());
        }
        Ok(())
    }
    pub fn profile(&self, id: &ProfileId) -> Option<&BrowserProfile> {
        self.profiles.iter().find(|profile| &profile.id == id)
    }
}

/// A successful removal can still leave retryable cleanup work on disk.
/// The returned catalog is authoritative even when a warning is present.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileDeletion {
    pub catalog: ProfileCatalog,
    pub warning: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "address",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum SessionTab {
    Home,
    Address(String),
    Routed { route: String, url: Option<String> },
}
impl SessionTab {
    /// Unknown schemes and non-restorable internal documents become the home
    /// page. Queries remain useful for searches/pagination; known credentials
    /// are removed. This cannot identify every secret an arbitrary site puts
    /// in a path or query, so sessions remain private local browsing data.
    pub fn from_address(address: &str) -> Self {
        clean_address(address).map_or(Self::Home, Self::Address)
    }
    pub fn address(&self) -> Option<&str> {
        match self {
            Self::Home => None,
            Self::Routed { url, .. } => url.as_deref(),
            Self::Address(address) => Some(address),
        }
    }
}

fn clean_address(address: &str) -> Option<String> {
    if address.len() > MAX_ADDRESS_BYTES || address.chars().any(char::is_control) {
        return None;
    }
    let mut url = Url::parse(address.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || url.host_str() == Some("genez.local")
    {
        return None;
    }
    // Strip userinfo instead of turning authenticated addresses into bookmarks.
    url.set_username("").ok()?;
    url.set_password(None).ok()?;
    url.set_fragment(None);
    let pairs: Vec<_> = url
        .query_pairs()
        .filter(|(key, value)| {
            let key: String = key
                .chars()
                .filter(|character| character.is_ascii_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect();
            let secret = [
                "token",
                "password",
                "passwd",
                "pwd",
                "secret",
                "credential",
                "authorization",
                "apikey",
                "sessionid",
                "signature",
                "jwt",
            ]
            .iter()
            .any(|part| key.contains(part))
                || matches!(
                    key.as_str(),
                    "code"
                        | "state"
                        | "auth"
                        | "accesskey"
                        | "samlresponse"
                        | "samlrequest"
                        | "ticket"
                );
            let nested_credentials = Url::parse(value)
                .is_ok_and(|nested| !nested.username().is_empty() || nested.password().is_some());
            !secret && !nested_credentials
        })
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    if url.query().is_some() {
        url.set_query(None);
        if !pairs.is_empty() {
            url.query_pairs_mut().extend_pairs(pairs);
        }
    }
    let address = url.to_string();
    (address.len() <= MAX_ADDRESS_BYTES).then_some(address)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSnapshot {
    pub version: u32,
    pub tabs: Vec<SessionTab>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<crate::SessionGroup>,
    pub active_index: usize,
}
impl Default for SessionSnapshot {
    fn default() -> Self {
        Self {
            version: FORMAT_VERSION,
            tabs: vec![SessionTab::Home],
            groups: Vec::new(),
            active_index: 0,
        }
    }
}
impl SessionSnapshot {
    pub fn new(tabs: Vec<SessionTab>, active_index: usize) -> Result<Self, String> {
        Self {
            version: FORMAT_VERSION,
            tabs,
            groups: Vec::new(),
            active_index,
        }
        .normalized()
    }
    pub fn normalized(&self) -> Result<Self, String> {
        self.validate_bounds()?;
        Ok(Self {
            version: self.version,
            tabs: self
                .tabs
                .iter()
                .map(|tab| match tab {
                    SessionTab::Home => SessionTab::Home,
                    SessionTab::Routed { route, url } => SessionTab::Routed {
                        route: route.clone(),
                        url: url.as_deref().and_then(clean_address),
                    },
                    SessionTab::Address(address) => SessionTab::from_address(address),
                })
                .collect(),
            active_index: self.active_index,
            groups: self.groups.clone(),
        })
    }
    fn validate_bounds(&self) -> Result<(), String> {
        if self.version != FORMAT_VERSION {
            return Err("Version de session non prise en charge.".into());
        }
        if self.tabs.iter().any(|tab| {
            matches!(tab, SessionTab::Routed { route, .. }
                if route != genez_domain::network::DIRECT && !genez_domain::network::valid_id(route))
        }) {
            return Err("Route de session invalide.".into());
        }
        if self.tabs.is_empty()
            || self.tabs.len() > MAX_SESSION_TABS
            || self.active_index >= self.tabs.len()
        {
            return Err(
                "Session invalide : 1 à 24 onglets et un onglet actif existant sont requis.".into(),
            );
        }
        let mut end = 0;
        for group in &self.groups {
            if group.start < end
                || group.count == 0
                || group.count > self.tabs.len().saturating_sub(group.start)
            {
                return Err("Groupe vide, superposé ou hors session.".into());
            }
            crate::validate_group_name(&group.name)?;
            end = group.start + group.count;
        }
        Ok(())
    }

    /// Project a recovery selection onto the original, ordered group ranges.
    pub fn selected(&self, selected: &[bool]) -> Result<Self, String> {
        self.validate_bounds()?;
        if selected.len() != self.tabs.len() {
            return Err("Sélection invalide.".into());
        }
        let count = |slice: &[bool]| slice.iter().filter(|&&b| b).count();
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .zip(selected)
            .filter(|(_, keep)| **keep)
            .map(|(tab, _)| tab.clone())
            .collect();
        if tabs.is_empty() {
            return Ok(Self::default());
        }
        let active = count(&selected[..self.active_index]).min(tabs.len() - 1);
        let mut result = Self::new(tabs, active)?;
        for group in &self.groups {
            let kept = count(&selected[group.start..group.start + group.count]);
            if kept > 0 {
                result.groups.push(crate::SessionGroup {
                    start: count(&selected[..group.start]),
                    count: kept,
                    ..group.clone()
                });
            }
        }
        Ok(result)
    }

    pub fn validate(&self) -> Result<(), String> {
        let normalized = self.normalized()?;
        if normalized != *self {
            return Err("La session contient une adresse non nettoyée ou non restaurable.".into());
        }
        Ok(())
    }
}

/// Only an authenticated reset submitted on an unlock pad may start the reset transaction.
pub enum UnlockOutcome {
    Unlocked(ProfileCatalog),
    Reset,
}
/// Blocking persistence belongs on an I/O worker, never the UI/render thread.
pub trait ProfileStore: Send + Sync + 'static {
    fn load_catalog(&self) -> Result<ProfileCatalog, String>;
    fn save_catalog(&self, catalog: &ProfileCatalog) -> Result<(), String>;
    fn create_profile(&self, name: &str) -> Result<ProfileCatalog, String>;
    fn update_profile(&self, profile: BrowserProfile) -> Result<ProfileCatalog, String>;
    fn delete_profile(&self, id: &ProfileId) -> Result<ProfileDeletion, String>;
    fn set_default_profile(&self, id: &ProfileId) -> Result<ProfileCatalog, String>;
    fn lock_profile(&self, id: &ProfileId) -> Result<Box<dyn ProfileLease>, String>;
    fn unlock_profile(
        &self,
        _id: &ProfileId,
        _pattern: &ProfileSecret,
    ) -> Result<ProfileCatalog, String> {
        Err("Ce stockage ne prend pas en charge le déverrouillage des profils.".into())
    }
    fn submit_unlock(
        &self,
        id: &ProfileId,
        pattern: &ProfileSecret,
    ) -> Result<UnlockOutcome, String> {
        self.unlock_profile(id, pattern)
            .map(UnlockOutcome::Unlocked)
    }
    fn configure_reset(
        &self,
        _proofs: &[(ProfileId, ProfileSecret)],
        _pattern: Option<&ProfileSecret>,
    ) -> Result<ProfileCatalog, String> {
        Err("Réinitialisation indisponible.".into())
    }
    fn protect_profile(
        &self,
        _profile: BrowserProfile,
        _pattern: Option<&ProfileSecret>,
    ) -> Result<ProfileCatalog, String> {
        Err("Ce stockage ne prend pas en charge le déverrouillage des profils.".into())
    }
    /// Called only after the final session flush and lease release.
    fn forget_unlocked_profiles(&self) {}
    fn forget_profile_key(&self, _id: &ProfileId) {}
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Favorite {
    pub title: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "favorite_icon"
    )]
    pub favicon: Option<std::sync::Arc<[u8]>>,
}

// Persist only the small decoded pixels inside the profile's existing encrypted
// favorites file. Reading a bookmark never causes a network request.
mod favorite_icon {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use serde::{de::Error, Deserialize, Deserializer, Serializer};
    use std::sync::Arc;

    pub fn serialize<S: Serializer>(
        value: &Option<Arc<[u8]>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(bytes) => serializer.serialize_str(&STANDARD.encode(bytes)),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Arc<[u8]>>, D::Error> {
        let value = String::deserialize(deserializer)?;
        let bytes = (value.len() == genez_domain::interaction::FAVICON_BASE64_LEN)
            .then(|| STANDARD.decode(value).ok())
            .flatten()
            .filter(|data| data.len() == genez_domain::interaction::FAVICON_BYTES)
            .ok_or_else(|| D::Error::custom("Icône invalide"))?;
        Ok(Some(bytes.into()))
    }
}

impl Favorite {
    /// Share the same local search rules between the library and the start
    /// page. Fold the query once before filtering a collection.
    pub fn matches_query(&self, lowercase_query: &str) -> bool {
        lowercase_query.is_empty()
            || self.title.to_lowercase().contains(lowercase_query)
            || self.url.to_lowercase().contains(lowercase_query)
            || self
                .tags
                .iter()
                .any(|tag| tag.to_lowercase().contains(lowercase_query))
    }

    pub fn parse_tags(text: &str) -> Result<Vec<String>, String> {
        let mut tags = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for tag in text.split(',').map(str::trim).filter(|tag| !tag.is_empty()) {
            if tag.chars().count() > 24 || tag.chars().any(char::is_control) {
                return Err("Chaque étiquette peut contenir jusqu’à 24 caractères.".into());
            }
            if seen.insert(tag.to_lowercase()) {
                if tags.len() == 8 {
                    return Err("Un favori accepte jusqu’à 8 étiquettes.".into());
                }
                tags.push(tag.to_owned());
            }
        }
        Ok(tags)
    }

    pub fn defaults() -> Vec<Self> {
        [
            ("OGEN Technologies", "https://www.ogen-technologies.com/"),
            ("GenSpeak", "https://genspeak.app/"),
        ]
        .into_iter()
        .map(|(title, url)| Self {
            title: title.into(),
            url: url.into(),
            tags: Vec::new(),
            favicon: None,
        })
        .collect()
    }
    pub fn validate_all(items: &[Self]) -> Result<(), String> {
        let mut urls = std::collections::HashSet::new();
        if items.len() > 128
            || items.iter().any(|item| {
                item.title.chars().count() > 256
                    || item.title.chars().any(char::is_control)
                    || item.tags.len() > 8
                    || !Self::parse_tags(&item.tags.join(",")).is_ok_and(|tags| tags == item.tags)
                    || item
                        .favicon
                        .as_ref()
                        .is_some_and(|icon| icon.len() != genez_domain::interaction::FAVICON_BYTES)
                    || item.url.len() > MAX_ADDRESS_BYTES
                    || item.url.chars().any(char::is_control)
                    || !urls.insert(&item.url)
                    || !Url::parse(&item.url).is_ok_and(|url| {
                        matches!(url.scheme(), "http" | "https")
                            && url.has_host()
                            && url.username().is_empty()
                            && url.password().is_none()
                    })
            })
        {
            return Err("Favoris invalides ou trop nombreux.".into());
        }
        Ok(())
    }
}

/// Owning this non-cloneable lease prevents another process from using the same
/// profile and is mandatory for all session reads/writes/clears.
pub trait ProfileLease: Send + 'static {
    fn read_favorites(&self) -> Result<Option<Vec<Favorite>>, String> {
        Ok(None)
    }
    fn write_favorites(&self, _: &[Favorite]) -> Result<(), String> {
        Err("Sauvegarde des favoris indisponible.".into())
    }
    /// Return whether the previous lease ended without a final flush.
    fn begin_session(&self) -> Result<bool, String> {
        Ok(false)
    }
    fn finish_session(&self) -> Result<(), String> {
        Ok(())
    }
    fn profile_id(&self) -> &ProfileId;
    fn read_session(&self) -> Result<Option<SessionSnapshot>, String>;
    fn write_session(&self, session: &SessionSnapshot) -> Result<(), String>;
    /// Autosave may reuse a verified, identical snapshot. Explicit writes
    /// retain their fresh-encryption semantics.
    fn checkpoint_session(&self, session: &SessionSnapshot) -> Result<(), String> {
        self.write_session(session)
    }
    fn clear_session(&self) -> Result<(), String>;
    fn read_cookies(&self) -> Result<crate::site_cookies::SavedCookies, String> {
        Ok(Default::default())
    }
    fn write_cookies(&self, _saved: &crate::site_cookies::SavedCookies) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn id() -> ProfileId {
        ProfileId::parse("0123456789abcdef0123456789abcdef").unwrap()
    }
    #[test]
    fn favorites_keep_legacy_encoding_and_validate_tag_and_icon_bounds() {
        let legacy = r#"{"title":"Site","url":"https://example.test/"}"#;
        let mut item: Favorite = serde_json::from_str(legacy).unwrap();
        assert_eq!(serde_json::to_string(&item).unwrap(), legacy);
        item.tags = Favorite::parse_tags(" Rust, École, Rust ,,école, Outils ").unwrap();
        assert_eq!(item.tags, ["Rust", "École", "Outils"]);
        item.favicon = Some(vec![123; 4096].into());
        let json = serde_json::to_string(&item).unwrap();
        let recovered: Favorite = serde_json::from_str(&json).unwrap();
        assert!(item == recovered);
        assert!(Favorite::validate_all(std::slice::from_ref(&item)).is_ok());
        assert!(Favorite::parse_tags("1,2,3,4,5,6,7,8,9").is_err());
        assert!(Favorite::parse_tags(&"a".repeat(25)).is_err());
        assert!(Favorite::parse_tags("bad\ntag").is_err());
        item.tags.push("rust".into());
        assert!(Favorite::validate_all(std::slice::from_ref(&item)).is_err());
        assert!(serde_json::from_str::<Favorite>(
            r#"{"title":"T","url":"https://s.test","favicon":"aW50"}"#
        )
        .is_err());
    }

    #[test]
    fn passphrases_are_nfc_bounded_and_do_not_disclose_the_secret() {
        for invalid in [
            "court",
            "              x\n",
            "               ",
            &"x".repeat(257),
        ] {
            assert!(ProfileSecret::passphrase(invalid.into()).is_err());
        }
        let composed = ProfileSecret::passphrase("Lumière vallée 42 ".into()).unwrap();
        let other = ProfileSecret::passphrase("Lumie\u{300}re valle\u{301}e 42 ".into()).unwrap();
        assert_eq!(composed.protection(), ProfileProtection::Passphrase);
        assert!(composed.as_bytes() == other.as_bytes());
        assert_eq!(format!("{composed:?}"), "ProfileSecret([redacted])");
        assert!(composed.as_bytes().ends_with(b" "));
        assert!(ProfileSecret::passphrase("a".repeat(14)).is_err());
        assert!(ProfileSecret::passphrase("a".repeat(15)).is_ok());
        assert!(ProfileSecret::passphrase("🦀".repeat(256)).is_ok());
    }
    #[test]
    fn missing_delay_gets_five_minutes_and_an_explicit_opt_out_survives_reload() {
        let profile = BrowserProfile::new(id(), "Personnel").unwrap();
        assert_eq!(profile.lock_minutes, 5);
        let mut legacy = serde_json::to_value(profile).unwrap();
        legacy.as_object_mut().unwrap().remove("lock_minutes");
        assert_eq!(
            serde_json::from_value::<BrowserProfile>(legacy.clone())
                .unwrap()
                .lock_minutes,
            5
        );
        legacy["lock_minutes"] = 0.into();
        assert_eq!(
            serde_json::from_value::<BrowserProfile>(legacy)
                .unwrap()
                .lock_minutes,
            0
        );
    }
    #[test]
    fn opaque_ids_and_catalogs_reject_paths_duplicates_and_unknown_defaults() {
        for bad in [
            "",
            "../session",
            "0123456789ABCDEF0123456789ABCDEF",
            "0123456789abcdef0123456789abcdeg",
        ] {
            assert!(ProfileId::parse(bad).is_err());
        }
        let profile = BrowserProfile::new(id(), "Personnel").unwrap();
        assert!(profile.restore_tabs);
        assert_eq!(profile.settings, SecuritySettings::default());
        let mut catalog = ProfileCatalog::new(profile.clone()).unwrap();
        catalog.profiles.push(profile);
        assert!(catalog.validate().is_err());
        catalog.profiles.pop();
        catalog.default_profile = ProfileId::parse("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap();
        assert!(catalog.validate().is_err());
    }
    #[test]
    fn restored_addresses_keep_useful_queries_without_known_authentication_data() {
        let tab = SessionTab::from_address("https://user:password@example.com/path?q=rust&page=2&access_token=secret&code=secret&next=https%3A%2F%2Fu%3Ap%40example.org%2F#access_token=secret");
        assert_eq!(
            tab.address(),
            Some("https://example.com/path?q=rust&page=2")
        );
        for address in [
            "javascript:alert(1)",
            "data:text/html,secret",
            "file:///tmp/private",
            "about:blank",
            "https://genez.local/welcome",
            "https://example.com/\nsecret",
        ] {
            assert_eq!(SessionTab::from_address(address), SessionTab::Home);
        }
    }
    #[test]
    fn session_validation_bounds_tabs_and_refuses_unnormalized_or_extra_state() {
        assert!(SessionSnapshot::new(vec![SessionTab::Home; 25], 0).is_err());
        assert!(SessionSnapshot::new(Vec::new(), 0).is_err());
        assert!(SessionSnapshot::new(vec![SessionTab::Home], 1).is_err());
        let unsafe_session = SessionSnapshot {
            groups: vec![],
            version: 1,
            tabs: vec![SessionTab::Address(
                "https://user:pass@example.com/?token=secret".into(),
            )],
            active_index: 0,
        };
        assert!(unsafe_session.validate().is_err());
        assert_eq!(
            unsafe_session.normalized().unwrap().tabs[0].address(),
            Some("https://example.com/")
        );
        assert!(serde_json::from_str::<SessionSnapshot>(
            r#"{"version":1,"tabs":[{"kind":"home"}],"active_index":0,"cookies":"secret"}"#
        )
        .is_err());
        let minimal = format!(r#"{{"id":"{}","name":"Personnel"}}"#, id());
        let legacy = serde_json::from_str::<BrowserProfile>(&minimal).unwrap();
        assert!(legacy.restore_tabs);
        assert_eq!(legacy.tab_layout, crate::TabLayoutPreferences::default());
        let old_session = r#"{"version":1,"tabs":[{"kind":"home"}],"active_index":0}"#;
        let old: SessionSnapshot = serde_json::from_str(old_session).unwrap();
        assert!(old.groups.is_empty());
        assert_eq!(serde_json::to_string(&old).unwrap(), old_session);
    }

    #[test]
    fn pattern_input_defaults_preserve_old_profiles_and_version_new_gestures() {
        let profile = BrowserProfile::new(id(), "Personnel").unwrap();
        assert_eq!(profile.pattern_input, ProfilePatternInput::NormalizedGrid);
        let mut legacy = serde_json::to_value(&profile).unwrap();
        legacy.as_object_mut().unwrap().remove("pattern_input");
        let decoded: BrowserProfile = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(decoded.pattern_input, ProfilePatternInput::LegacyPixels);
        assert_eq!(
            serde_json::to_value(&decoded).unwrap()["pattern_input"],
            "legacy_pixels"
        );
        legacy["pattern_input"] = serde_json::json!("future_input_mode");
        assert!(serde_json::from_value::<BrowserProfile>(legacy).is_err());
    }
}
