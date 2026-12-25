//! Worker-only XGEN persistence. Catalog metadata, identity and restored tabs
//! are authenticated ciphertext; protected profiles keep no device-wrapped key.
use crate::{
    local_vault::AppDataVault,
    private_storage::{
        atomic_write, private_directory, private_file, read_bytes, sync_directory, FileLock,
    },
    xgen::{
        self, derive_key, random_key, unwrap_profile_key, wrap_key, LocalCipher, PatternWrap,
        SecretKey, UnlockSuite,
    },
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
#[cfg(test)]
use genez_application::profiles::PatternSecret;
use genez_application::profiles::{
    BrowserProfile, ProfileCatalog, ProfileDeletion, ProfileId, ProfileLease, ProfilePatternInput,
    ProfileProtection, ProfileSecret, ProfileStore, SessionSnapshot, UnlockOutcome, MAX_PROFILES,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
#[cfg(test)]
use std::{fs::OpenOptions, io::Write};
use zeroize::Zeroizing;

pub const MAX_CATALOG_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_SESSION_BYTES: usize = 256 * 1024;
const ENVELOPE_VERSION: u32 = 1; // Explicit legacy JSON import only.
const CATALOG_CONTEXT: &[u8] = b"genez:catalog:v2";

#[path = "profile_migration.rs"]
mod migration;

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredCatalog {
    version: u32,
    default_profile: ProfileId,
    profiles: Vec<StoredProfile>,
    #[serde(default)]
    legacy_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reset: Option<PatternWrap>,
}
#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredProfile {
    id: ProfileId,
    protection: KeyProtection,
    #[serde(default)]
    pattern_input: ProfilePatternInput,
    document: String,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "method",
    content = "key",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum KeyProtection {
    Device(String),
    Pattern(PatternWrap),
    Passphrase(PatternWrap),
    /// Only inside an authenticated v7 catalog awaiting the original gesture.
    PatternV3(PatternWrap),
}
impl KeyProtection {
    fn kind(&self) -> ProfileProtection {
        match self {
            Self::Device(_) => ProfileProtection::Device,
            Self::Passphrase(_) => ProfileProtection::Passphrase,
            Self::Pattern(_) | Self::PatternV3(_) => ProfileProtection::Pattern,
        }
    }
}
impl StoredProfile {
    fn open_protected_key(
        &self,
        secret: &ProfileSecret,
    ) -> Result<(SecretKey, Option<PatternWrap>), String> {
        if self.protection.kind() != secret.protection() {
            return Err("Mode de déverrouillage incorrect.".into());
        }
        let (wrap, suite, domain) = match &self.protection {
            KeyProtection::Pattern(wrap) => (wrap, UnlockSuite::Pattern, "pattern-key"),
            KeyProtection::PatternV3(wrap) => (wrap, UnlockSuite::MigrateV3, "pattern-key"),
            KeyProtection::Passphrase(wrap) => (wrap, UnlockSuite::Passphrase, "passphrase-key"),
            KeyProtection::Device(_) => return Err("Ce profil ne demande aucun secret.".into()),
        };
        unwrap_profile_key(secret.as_bytes(), wrap, &context(domain, &self.id), suite)
    }
}
// A DEK survives a change of protection. Its cached authorization must not.
struct CachedKey {
    protection: KeyProtection,
    key: SecretKey,
}

impl StoredCatalog {
    fn validate(&self) -> Result<(), String> {
        let mut ids = HashSet::new();
        if self.version != 2
            || self.profiles.is_empty()
            || self.profiles.len() > MAX_PROFILES
            || self.profiles.iter().any(|p| !ids.insert(p.id.clone()))
            || (self.reset.is_some()
                && self
                    .profiles
                    .iter()
                    .all(|p| p.protection.kind() != ProfileProtection::Pattern))
            || !ids.contains(&self.default_profile)
        {
            return Err("Catalogue XGEN invalide ; les données sont conservées.".into());
        }
        Ok(())
    }
    fn entry(&self, id: &ProfileId) -> Result<&StoredProfile, String> {
        self.profiles
            .iter()
            .find(|p| &p.id == id)
            .ok_or_else(|| "Profil inconnu.".into())
    }
}
fn context(kind: &str, id: &ProfileId) -> Vec<u8> {
    format!("genez:{kind}:v2:{id}").into_bytes()
}
fn sealed_limit(limit: usize) -> usize {
    limit.saturating_mul(2).saturating_add(65536)
}
/// Authenticate an existing catalog before migrating a raw installation key.
/// Called under catalog.lock, without recursively opening the vault.
pub(super) fn verify_installation_key(root: &Path, master: &[u8]) -> Result<(), String> {
    if let Some(bytes) = read_bytes(&root.join("profiles.xgen"), sealed_limit(MAX_CATALOG_BYTES))? {
        let key = crate::local_vault::application_key(master, CATALOG_CONTEXT)?;
        if xgen::needs_v3_migration(&bytes) {
            xgen::open_v3(key.as_ref(), &bytes, CATALOG_CONTEXT, MAX_CATALOG_BYTES)?;
        } else {
            LocalCipher::new(key.as_ref())?.open_limited(
                &bytes,
                CATALOG_CONTEXT,
                MAX_CATALOG_BYTES,
            )?;
        }
    }
    Ok(())
}
fn decode_json<T: DeserializeOwned>(
    cipher: &LocalCipher,
    bytes: &[u8],
    aad: &[u8],
    limit: usize,
) -> Result<T, String> {
    let plain = cipher.open_limited(bytes, aad, limit)?;
    if plain.len() > limit {
        return Err("Données déchiffrées supérieures à la limite autorisée.".into());
    }
    serde_json::from_slice(&plain)
        .map_err(|_| "Contenu XGEN invalide ; les données sont conservées.".into())
}
fn encode_json<T: Serialize>(
    cipher: &LocalCipher,
    value: &T,
    aad: &[u8],
    limit: usize,
) -> Result<Vec<u8>, String> {
    let plain = Zeroizing::new(
        serde_json::to_vec(value).map_err(|_| "Données privées non sérialisables.")?,
    );
    if plain.len() > limit {
        return Err("Données privées supérieures à la limite autorisée.".into());
    }
    cipher.seal(&plain, aad)
}

#[derive(Clone)]
pub struct JsonProfileStore {
    vault: AppDataVault,
    observed: Arc<Mutex<Option<ProfileCatalog>>>,
    keys: Arc<Mutex<HashMap<ProfileId, CachedKey>>>,
    leases: Arc<Mutex<HashSet<ProfileId>>>,
    failures: Arc<Mutex<HashMap<ProfileId, (u32, Instant)>>>,
}
/// Explicit name for new integrations; the former name remains source compatible.
pub type XgenProfileStore = JsonProfileStore;
const RESET_PATTERN: &[u8] = b"genez:installation-reset-pattern:v1";
impl JsonProfileStore {
    // Every verification of a personal credential shares its profile's
    // cooldown. The catalog lock serializes verification and accounting.
    fn check_retry_delay(&self, id: &ProfileId) -> Result<(), String> {
        let failures = self
            .failures
            .lock()
            .map_err(|_| "Déverrouillage indisponible.")?;
        if failures
            .get(id)
            .is_some_and(|(_, until)| Instant::now() < *until)
        {
            return Err("Patientez quelques instants avant de réessayer.".into());
        }
        Ok(())
    }

    fn record_failed_attempt(&self, id: &ProfileId) -> Result<(), String> {
        let mut failures = self
            .failures
            .lock()
            .map_err(|_| "Déverrouillage indisponible.")?;
        let count = failures
            .get(id)
            .map_or(1, |(count, _)| count.saturating_add(1))
            .min(6);
        let delay = Duration::from_millis(500 * (1u64 << count));
        failures.insert(id.clone(), (count, Instant::now() + delay));
        Ok(())
    }

    fn clear_failed_attempts(&self, id: &ProfileId) -> Result<(), String> {
        self.failures
            .lock()
            .map_err(|_| "Déverrouillage indisponible.")?
            .remove(id);
        Ok(())
    }

    fn unlock_checked(
        &self,
        id: &ProfileId,
        secret: &ProfileSecret,
        allow_reset: bool,
    ) -> Result<UnlockOutcome, String> {
        let _guard = self.catalog_lock()?;
        let mut stored = self.load_stored()?;
        self.check_retry_delay(id)?;
        let entry = stored.entry(id)?;
        if !entry.protection.kind().requires_unlock() {
            return self.hydrate(&stored).map(UnlockOutcome::Unlocked);
        }
        let (key, upgraded) = match entry.open_protected_key(secret) {
            Ok(result) => result,
            Err(_) => {
                if allow_reset
                    && entry.protection.kind() == ProfileProtection::Pattern
                    && secret.protection() == ProfileProtection::Pattern
                    && stored.reset.as_ref().is_some_and(|wrap| {
                        xgen::unwrap_key(secret.as_bytes(), wrap, RESET_PATTERN).is_ok()
                    })
                {
                    self.vault.request_reset_unlocked()?;
                    self.forget_unlocked_profiles();
                    return Ok(UnlockOutcome::Reset);
                }
                self.record_failed_attempt(id)?;
                return Err(
                    "Secret incorrect ou profil endommagé. Aucune donnée n’a été modifiée.".into(),
                );
            }
        };
        if let Some(wrap) = upgraded {
            self.migrate_unlocked_profile(&mut stored, id, key.as_ref(), wrap)?;
        } else {
            self.profile_from_entry(entry, key.as_ref())?;
        }
        self.clear_failed_attempts(id)?;
        self.authorize_profile(&stored, id, key)
            .map(UnlockOutcome::Unlocked)
    }

    pub fn discover() -> Result<Self, String> {
        Self::with_vault(AppDataVault::discover()?)
    }
    #[cfg(any(test, feature = "test-keyring"))]
    pub fn for_test(root: PathBuf) -> Result<Self, String> {
        Self::with_vault(AppDataVault::for_test(root)?)
    }
    pub fn at(root: PathBuf) -> Result<Self, String> {
        Self::with_vault(AppDataVault::at(root)?)
    }
    pub fn with_vault(vault: AppDataVault) -> Result<Self, String> {
        Ok(Self {
            vault,
            observed: Arc::new(Mutex::new(None)),
            keys: Arc::new(Mutex::new(HashMap::new())),
            leases: Arc::new(Mutex::new(HashSet::new())),
            failures: Arc::new(Mutex::new(HashMap::new())),
        })
    }
    pub fn root_path(&self) -> &Path {
        self.vault.root_path()
    }
    fn catalog_lock(&self) -> Result<FileLock, String> {
        private_directory(self.root_path())?;
        let guard = FileLock::acquire(&self.root_path().join("catalog.lock"), true)?;
        if self.vault.reset_requested() {
            return Err("Réinitialisation en cours.".into());
        }
        Ok(guard)
    }
    fn profile_directory(&self, id: &ProfileId) -> Result<PathBuf, String> {
        let profiles = self.root_path().join("profiles");
        private_directory(&profiles)?;
        let path = profiles.join(id.as_str());
        private_directory(&path)?;
        Ok(path)
    }
    fn profile_lock(&self, id: &ProfileId) -> Result<FileLock, String> {
        FileLock::acquire(&self.profile_directory(id)?.join("profile.lock"), false)
    }
    fn remember(&self, catalog: &ProfileCatalog) -> Result<(), String> {
        *self
            .observed
            .lock()
            .map_err(|_| "État du catalogue indisponible.")? = Some(catalog.clone());
        Ok(())
    }
    fn catalog_cipher(&self) -> Result<LocalCipher, String> {
        self.vault.cipher_unlocked(CATALOG_CONTEXT)
    }
    fn device_cipher(&self, id: &ProfileId) -> Result<LocalCipher, String> {
        self.vault.cipher_unlocked(&context("profile-key", id))
    }
    // Called with catalog.lock held. Hydration uses the provisional key, but
    // an error in any document must leave no new authorization in this store.
    fn authorize_profile(
        &self,
        stored: &StoredCatalog,
        id: &ProfileId,
        key: SecretKey,
    ) -> Result<ProfileCatalog, String> {
        self.cache_key(stored.entry(id)?, key)?;
        self.hydrate(stored)
            .and_then(|catalog| {
                self.remember(&catalog)?;
                Ok(catalog)
            })
            .inspect_err(|_| self.forget_profile_key(id))
    }

    fn cache_key(&self, entry: &StoredProfile, key: SecretKey) -> Result<(), String> {
        let mut keys = self
            .keys
            .lock()
            .map_err(|_| "Clés du profil indisponibles.")?;
        if !keys.contains_key(&entry.id) && keys.len() >= MAX_PROFILES * 2 {
            return Err("Trop de clés de profils en mémoire.".into());
        }
        keys.insert(
            entry.id.clone(),
            CachedKey {
                protection: entry.protection.clone(),
                key,
            },
        );
        Ok(())
    }
    fn entry_key(&self, entry: &StoredProfile) -> Result<SecretKey, String> {
        self.available_key(entry)?
            .ok_or_else(|| "Déverrouillez ce profil pour continuer.".into())
    }

    fn available_key(&self, entry: &StoredProfile) -> Result<Option<SecretKey>, String> {
        {
            let mut keys = self
                .keys
                .lock()
                .map_err(|_| "Clés du profil indisponibles.")?;
            if let Some(cached) = keys.get(&entry.id) {
                if cached.protection == entry.protection {
                    return Ok(Some(cached.key.clone()));
                }
                // Another instance changed the wrapping key or gesture.
                keys.remove(&entry.id);
            }
        }
        match &entry.protection {
            KeyProtection::Pattern(_)
            | KeyProtection::PatternV3(_)
            | KeyProtection::Passphrase(_) => Ok(None),
            KeyProtection::Device(wrapped) => {
                let wrapped = BASE64
                    .decode(wrapped)
                    .map_err(|_| "Clé de profil XGEN invalide.")?;
                let plain = self.device_cipher(&entry.id)?.open_limited(
                    &wrapped,
                    &context("profile-key", &entry.id),
                    64,
                )?;
                if plain.len() != 64 {
                    return Err("Clé de profil XGEN invalide.".into());
                }
                let mut key = Zeroizing::new([0; 64]);
                key.copy_from_slice(&plain);
                self.cache_key(entry, key.clone())?;
                Ok(Some(key))
            }
        }
    }
    fn profile_from_entry(
        &self,
        entry: &StoredProfile,
        key: &[u8],
    ) -> Result<BrowserProfile, String> {
        let bytes = BASE64
            .decode(&entry.document)
            .map_err(|_| "Profil XGEN invalide.")?;
        let profile: BrowserProfile = decode_json(
            &LocalCipher::new(key)?,
            &bytes,
            &context("profile", &entry.id),
            MAX_CATALOG_BYTES,
        )?;
        Self::validate_binding(entry, &profile)?;
        Ok(profile)
    }
    fn validate_binding(entry: &StoredProfile, profile: &BrowserProfile) -> Result<(), String> {
        profile.validate()?;
        if profile.id != entry.id
            || profile.protection != entry.protection.kind()
            || profile.pattern_input != entry.pattern_input
        {
            return Err("Liaison du profil XGEN invalide.".into());
        }
        Ok(())
    }
    fn hydrate(&self, stored: &StoredCatalog) -> Result<ProfileCatalog, String> {
        stored.validate()?;
        let mut profiles = Vec::with_capacity(stored.profiles.len());
        for entry in &stored.profiles {
            let profile = if let Some(key) = self.available_key(entry)? {
                self.profile_from_entry(entry, key.as_ref())?
            } else {
                let mut placeholder = BrowserProfile::new(
                    entry.id.clone(),
                    format!("Profil verrouillé · {}", &entry.id.as_str()[..6]),
                )?;
                placeholder.protection = entry.protection.kind();
                placeholder.pattern_input = entry.pattern_input;
                placeholder.locked = true;
                placeholder.restore_tabs = false;
                placeholder
            };
            profiles.push(profile);
        }
        let catalog = ProfileCatalog {
            version: genez_application::profiles::FORMAT_VERSION,
            default_profile: stored.default_profile.clone(),
            reset_enabled: stored.reset.is_some(),
            profiles,
        };
        catalog.validate()?;
        Ok(catalog)
    }
    fn new_entry(&self, profile: &BrowserProfile) -> Result<StoredProfile, String> {
        if profile.locked || profile.protection != ProfileProtection::Device {
            return Err("Création de profil protégée invalide.".into());
        }
        let key = random_key()?;
        let wrapped = self
            .device_cipher(&profile.id)?
            .seal(key.as_ref(), context("profile-key", &profile.id))?;
        let document = encode_json(
            &LocalCipher::new(key.as_ref())?,
            profile,
            &context("profile", &profile.id),
            MAX_CATALOG_BYTES,
        )?;
        let entry = StoredProfile {
            id: profile.id.clone(),
            protection: KeyProtection::Device(BASE64.encode(wrapped)),
            pattern_input: profile.pattern_input,
            document: BASE64.encode(document),
        };
        self.cache_key(&entry, key)?;
        Ok(entry)
    }
    fn save_stored(&self, stored: &StoredCatalog) -> Result<(), String> {
        stored.validate()?;
        let sealed = encode_json(
            &self.catalog_cipher()?,
            stored,
            CATALOG_CONTEXT,
            MAX_CATALOG_BYTES,
        )?;
        atomic_write(&self.root_path().join("profiles.xgen"), &sealed)
    }
    fn load_stored(&self) -> Result<StoredCatalog, String> {
        let stored = self.read_or_initialize_catalog()?;
        self.vault.mark_catalog_unlocked()?;
        Ok(stored)
    }

    fn read_or_initialize_catalog(&self) -> Result<StoredCatalog, String> {
        let path = self.root_path().join("profiles.xgen");
        if let Some(bytes) = read_bytes(&path, sealed_limit(MAX_CATALOG_BYTES))? {
            if xgen::needs_v3_migration(&bytes) {
                return self.migrate_v3_catalog(&bytes);
            }
            let stored: StoredCatalog = decode_json(
                &self.catalog_cipher()?,
                &bytes,
                CATALOG_CONTEXT,
                MAX_CATALOG_BYTES,
            )?;
            stored.validate()?;
            return Ok(stored);
        }
        const MISSING: &str = "Catalogue XGEN manquant. Restaurez le coffre et le trousseau associés. Les données sont conservées.";
        if self.vault.catalog_expected_unlocked()? {
            return Err(MISSING.into());
        }
        let legacy_path = self.root_path().join("profiles.json");
        let legacy_bytes = read_bytes(&legacy_path, MAX_CATALOG_BYTES)?;
        let legacy = legacy_bytes
            .as_ref()
            .map(|bytes| decode_legacy::<ProfileCatalog>(bytes))
            .transpose()?;
        // A pre-marker installation may retain only bookmarks or cookies.
        // Never interpret inspection errors or linked directories as empty.
        let profiles = self.root_path().join("profiles");
        if legacy.is_none() && profiles.try_exists().map_err(|_| MISSING)? {
            private_directory(&profiles)?;
            for item in fs::read_dir(profiles).map_err(|_| MISSING)? {
                let item = item.map_err(|_| MISSING)?;
                if !item.file_type().map_err(|_| MISSING)?.is_dir() {
                    return Err(MISSING.into());
                }
                for file in fs::read_dir(item.path()).map_err(|_| MISSING)? {
                    let file = file.map_err(|_| MISSING)?;
                    if file
                        .path()
                        .extension()
                        .is_some_and(|ext| ext == "xgen" || ext == "json")
                    {
                        return Err(MISSING.into());
                    }
                }
            }
        }
        let catalog = match &legacy {
            Some(c) => {
                c.validate()?;
                c.clone()
            }
            None => ProfileCatalog::new(BrowserProfile::new(new_id()?, "Personnel")?)?,
        };
        // An old process must not continue writing plaintext during conversion.
        let mut migration_locks = Vec::new();
        if legacy.is_some() {
            for p in &catalog.profiles {
                migration_locks.push(self.profile_lock(&p.id)?);
            }
        }
        let mut sessions = Vec::new();
        for p in &catalog.profiles {
            let path = self.profile_directory(&p.id)?.join("session.json");
            let session = read_document::<SessionSnapshot>(&path, MAX_SESSION_BYTES)?;
            if let Some(s) = &session {
                s.validate()?;
            }
            sessions.push((p.id.clone(), session));
        }
        let mut stored = StoredCatalog {
            version: 2,
            default_profile: catalog.default_profile.clone(),
            profiles: Vec::new(),
            reset: None,
            legacy_digest: legacy_bytes
                .as_ref()
                .map(|bytes| format!("{:x}", Sha256::digest(bytes))),
        };
        for p in &catalog.profiles {
            stored.profiles.push(self.new_entry(p)?);
        }
        // Originals survive until every encrypted file and the key catalog is committed.
        for (id, session) in &sessions {
            if let Some(session) = session {
                let key = self.entry_key(stored.entry(id)?)?;
                self.write_session_value(id, key.as_ref(), session)?;
            }
        }
        self.save_stored(&stored)?;
        // Authenticate what was actually persisted before deleting a legacy document.
        let bytes = read_bytes(&path, sealed_limit(MAX_CATALOG_BYTES))?
            .ok_or("Catalogue XGEN absent après écriture.")?;
        let verified: StoredCatalog = decode_json(
            &self.catalog_cipher()?,
            &bytes,
            CATALOG_CONTEXT,
            MAX_CATALOG_BYTES,
        )?;
        self.hydrate(&verified)?;
        for (id, session) in sessions {
            if let Some(session) = session {
                let key = self.entry_key(stored.entry(&id)?)?;
                if self.read_session_value(&id, key.as_ref())?.as_ref() != Some(&session) {
                    return Err(
                        "Vérification de migration interrompue ; les originaux sont conservés."
                            .into(),
                    );
                }
                self.remove_legacy(&self.profile_directory(&id)?.join("session.json"))?;
            }
        }
        self.cleanup_legacy_catalog(&stored)?;
        Ok(stored)
    }
    fn cleanup_legacy_catalog(&self, stored: &StoredCatalog) -> Result<(), String> {
        let path = self.root_path().join("profiles.json");
        if let Some(bytes) = read_bytes(&path, MAX_CATALOG_BYTES)? {
            let digest = format!("{:x}", Sha256::digest(&bytes));
            if stored.legacy_digest.as_deref() != Some(&digest) {
                return Err("Un catalogue JSON distinct existe à côté du catalogue XGEN ; les deux sont conservés. Fermez les anciennes versions du navigateur.".into());
            }
            self.remove_legacy(&path)?;
        }
        Ok(())
    }
    fn remove_legacy(&self, path: &Path) -> Result<(), String> {
        if read_bytes(path, MAX_CATALOG_BYTES)?.is_some() {
            fs::remove_file(path)
                .map_err(|_| "Suppression de l’ancien fichier après migration impossible.")?;
            sync_directory(path.parent().ok_or("Répertoire privé absent.")?)?;
        }
        Ok(())
    }
    fn catalog_unlocked(&self) -> Result<(StoredCatalog, ProfileCatalog), String> {
        let stored = self.load_stored()?;
        let catalog = self.hydrate(&stored)?;
        Ok((stored, catalog))
    }
    fn session_cipher(id: &ProfileId, key: &[u8]) -> Result<LocalCipher, String> {
        let key = derive_key(key, context("session-key", id))?;
        LocalCipher::new(key.as_ref())
    }
    fn read_session_value(
        &self,
        id: &ProfileId,
        key: &[u8],
    ) -> Result<Option<SessionSnapshot>, String> {
        let directory = self.profile_directory(id)?;
        let cipher = Self::session_cipher(id, key)?;
        if let Some(bytes) = read_bytes(
            &directory.join("session.xgen"),
            sealed_limit(MAX_SESSION_BYTES),
        )? {
            let session: SessionSnapshot =
                decode_json(&cipher, &bytes, &context("session", id), MAX_SESSION_BYTES)?;
            session.validate()?;
            // A crash may have left the already migrated original behind.
            if let Some(legacy) = read_document::<SessionSnapshot>(
                &directory.join("session.json"),
                MAX_SESSION_BYTES,
            )? {
                legacy.validate()?;
                if legacy != session {
                    return Err("Deux sessions différentes existent en JSON et XGEN ; les deux fichiers sont conservés.".into());
                }
            }
            self.remove_legacy(&directory.join("session.json"))?;
            return Ok(Some(session));
        }
        if let Some(session) =
            read_document::<SessionSnapshot>(&directory.join("session.json"), MAX_SESSION_BYTES)?
        {
            session.validate()?;
            self.write_session_value(id, key, &session)?;
            let verified = self
                .read_session_value(id, key)?
                .ok_or("Session XGEN absente après migration.")?;
            if verified != session {
                return Err("Vérification de migration de session impossible.".into());
            }
            return Ok(Some(session));
        }
        Ok(None)
    }
    fn write_session_value(
        &self,
        id: &ProfileId,
        key: &[u8],
        session: &SessionSnapshot,
    ) -> Result<(), String> {
        session.validate()?;
        let bytes = encode_json(
            &Self::session_cipher(id, key)?,
            session,
            &context("session", id),
            MAX_SESSION_BYTES,
        )?;
        atomic_write(&self.profile_directory(id)?.join("session.xgen"), &bytes)
    }
    fn clear_cookies_unlocked(&self, id: &ProfileId) -> Result<(), String> {
        self.unlink_data(id, "cookies.xgen")
    }
    fn unlink_data(&self, id: &ProfileId, name: &str) -> Result<(), String> {
        let directory = self.profile_directory(id)?;
        let path = directory.join(name);
        match private_file(&path, false) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err("Fichier de profil invalide.".into()),
            Ok(_) => {
                fs::remove_file(path)
                    .map_err(|_| "Suppression du fichier de profil impossible.")?;
                sync_directory(&directory)
            }
        }
    }
    fn clear_unlocked(&self, id: &ProfileId) -> Result<(), String> {
        let directory = self.profile_directory(id)?;
        for name in ["session.xgen", "session.json", "running.xgen"] {
            let path = directory.join(name);
            match private_file(&path, false) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => {
                    return Err("La session doit être régulière et sans lien symbolique.".into())
                }
                Ok(_) => {}
            }
            fs::remove_file(&path).map_err(|_| "Effacement de la session privée impossible.")?;
            sync_directory(&directory)?;
        }
        Ok(())
    }
    fn persisted_catalog_matches(&self, expected: &StoredCatalog) -> Result<bool, String> {
        // Read only the existing authenticated document. load_stored() can
        // initialize/migrate a missing catalog, which must never acknowledge
        // a deletion whose atomic replacement returned an error.
        let bytes = read_bytes(
            &self.root_path().join("profiles.xgen"),
            sealed_limit(MAX_CATALOG_BYTES),
        )?
        .ok_or("Le catalogue XGEN est absent après la suppression.")?;
        let actual: StoredCatalog = decode_json(
            &self.catalog_cipher()?,
            &bytes,
            CATALOG_CONTEXT,
            MAX_CATALOG_BYTES,
        )?;
        actual.validate()?;
        Ok(&actual == expected)
    }
    fn delete_profile_with_writer(
        &self,
        id: &ProfileId,
        write_catalog: impl FnOnce(&Self, &StoredCatalog) -> Result<(), String>,
    ) -> Result<ProfileDeletion, String> {
        let _catalog_guard = self.catalog_lock()?;
        let mut stored = self.load_stored()?;
        let mut catalog = self.hydrate(&stored)?;
        let profile = catalog.profile(id).ok_or("Profil inconnu.")?;
        if profile.locked {
            return Err("Déverrouillez ce profil avant de le supprimer.".into());
        }
        if catalog.profiles.len() == 1 {
            return Err("Le dernier profil ne peut pas être supprimé.".into());
        }
        if catalog.reset_enabled
            && catalog
                .profiles
                .iter()
                .all(|other| &other.id == id || other.protection != ProfileProtection::Pattern)
        {
            return Err(
                "Désactivez l’effacement global avant de supprimer le dernier profil protégé."
                    .into(),
            );
        }
        // A running browser, in this process or another, owns the same lock.
        // Keep its inode and directory in place throughout and after removal.
        let _profile_guard = self.profile_lock(id)?;
        catalog.profiles.retain(|profile| &profile.id != id);
        stored.profiles.retain(|profile| &profile.id != id);
        if &catalog.default_profile == id {
            catalog.default_profile = catalog.profiles[0].id.clone();
        }
        stored.default_profile = catalog.default_profile.clone();
        catalog.validate()?;

        let mut warnings = Vec::new();
        if let Err(error) = write_catalog(self, &stored) {
            // rename may have succeeded before directory fsync failed. Only
            // exact authenticated readback may turn that ambiguous failure
            // into a committed result; no session is erased before this point.
            match self.persisted_catalog_matches(&stored) {
                Ok(true) => {
                    if sync_directory(self.root_path()).is_err() {
                        warnings.push("Le profil est supprimé, mais la synchronisation du stockage n’a pas pu être confirmée.".to_owned());
                    }
                }
                Ok(false) => return Err(error),
                Err(_) => {
                    return Err(format!(
                        "La suppression n’a pas pu être confirmée. Rechargez les profils avant de réessayer. {error}"
                    ));
                }
            }
        }

        // From here the catalog removal is committed. Never return an ordinary
        // error which would leave the caller displaying a deleted profile.
        // Even a poisoned cache must release its zeroizing key immediately.
        self.keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
        if let Ok(mut failures) = self.failures.lock() {
            failures.remove(id);
        }
        if self.remember(&catalog).is_err() {
            warnings.push(
                "Le profil est supprimé, mais l’état du stockage nécessite un redémarrage."
                    .to_owned(),
            );
        }
        if self.unlink_data(id, "favorites.xgen").is_err() {
            warnings.push("Les favoris chiffrés n’ont pas pu être retirés.".to_owned());
        }
        if self.clear_cookies_unlocked(id).is_err() {
            warnings.push("Certains cookies chiffrés n’ont pas pu être retirés.".into());
        }
        if self.clear_unlocked(id).is_err() {
            warnings.push("Le profil est supprimé, mais les anciens fichiers de session n’ont pas tous pu être effacés.".to_owned());
        }
        Ok(ProfileDeletion {
            catalog,
            warning: (!warnings.is_empty()).then(|| warnings.join(" ")),
        })
    }
    fn commit(
        &self,
        mut stored: StoredCatalog,
        previous: &ProfileCatalog,
        catalog: &ProfileCatalog,
    ) -> Result<(), String> {
        catalog.validate()?;
        let mut retired = Vec::new();
        for p in &previous.profiles {
            if catalog.profile(&p.id).is_none() {
                retired.push(self.profile_lock(&p.id)?);
            }
        }
        // Reuse the authenticated snapshot read under the same lock. Only
        // changed profiles need a new document. Never seal a placeholder.
        for profile in &catalog.profiles {
            if previous.profile(&profile.id) == Some(profile) {
                continue;
            }
            match stored.profiles.iter_mut().find(|p| p.id == profile.id) {
                Some(entry) => {
                    if profile.pattern_input != entry.pattern_input {
                        return Err(
                            "Utilisez la configuration du schéma pour changer son mode de saisie."
                                .into(),
                        );
                    }
                    if profile.locked {
                        return Err("Déverrouillez le profil avant de le modifier.".into());
                    }
                    let key = self.entry_key(entry)?;
                    if profile.protection != entry.protection.kind() {
                        return Err(
                            "Utilisez les réglages de chiffrement pour changer la protection."
                                .into(),
                        );
                    }
                    entry.document = BASE64.encode(encode_json(
                        &LocalCipher::new(key.as_ref())?,
                        profile,
                        &context("profile", &profile.id),
                        MAX_CATALOG_BYTES,
                    )?);
                }
                None => stored.profiles.push(self.new_entry(profile)?),
            }
        }
        stored.profiles.retain(|p| catalog.profile(&p.id).is_some());
        stored.default_profile = catalog.default_profile.clone();
        if catalog != previous {
            self.save_stored(&stored)?;
        }
        self.remember(catalog)?;
        // A failed catalog commit must never erase the previous saved tabs.
        for p in &previous.profiles {
            if catalog.profile(&p.id).is_none_or(|next| {
                !next.locked
                    && next.settings.cookies != genez_domain::security::CookiePolicy::Persistent
                    && p.settings.cookies == genez_domain::security::CookiePolicy::Persistent
            }) {
                self.clear_cookies_unlocked(&p.id)?;
            }
            if catalog.profile(&p.id).is_none_or(|next| {
                (!next.restore_tabs || next.settings.history_disabled) && !next.locked
            }) {
                self.clear_unlocked(&p.id).map_err(|_|"Les réglages sont enregistrés, mais l’ancienne session n’a pas pu être effacée. La restauration reste désactivée.".to_owned())?;
            }
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
#[path = "profile_deletion_tests.rs"]
mod deletion_tests;
#[cfg(all(test, unix))]
#[path = "profile_encryption_tests.rs"]
mod encryption_tests;
impl ProfileStore for JsonProfileStore {
    fn load_catalog(&self) -> Result<ProfileCatalog, String> {
        let _guard = self.catalog_lock()?;
        let stored = self.load_stored()?;
        let catalog = self.hydrate(&stored)?;
        // Migrate any remaining unprotected sessions before presenting the catalog.
        for entry in &stored.profiles {
            if catalog
                .profile(&entry.id)
                .is_some_and(|p| !p.locked && (!p.restore_tabs || p.settings.history_disabled))
            {
                self.clear_unlocked(&entry.id)?;
                continue;
            }
            if matches!(entry.protection, KeyProtection::Device(_))
                && self
                    .profile_directory(&entry.id)?
                    .join("session.json")
                    .symlink_metadata()
                    .is_ok()
            {
                self.read_session_value(&entry.id, self.entry_key(entry)?.as_ref())?;
            }
        }
        // The final JSON removal is retryable after a crash during migration cleanup.
        self.cleanup_legacy_catalog(&stored)?;
        self.remember(&catalog)?;
        Ok(catalog)
    }
    fn save_catalog(&self, catalog: &ProfileCatalog) -> Result<(), String> {
        catalog.validate()?;
        let _guard = self.catalog_lock()?;
        let (stored, previous) = self.catalog_unlocked()?;
        if self
            .observed
            .lock()
            .map_err(|_| "État du catalogue indisponible.")?
            .as_ref()
            .is_some_and(|seen| seen != &previous)
        {
            return Err(
                "Le catalogue a changé dans une autre instance ; rechargez-le avant d’enregistrer."
                    .into(),
            );
        }
        self.commit(stored, &previous, catalog)
    }
    fn create_profile(&self, name: &str) -> Result<ProfileCatalog, String> {
        let _guard = self.catalog_lock()?;
        let (stored, previous) = self.catalog_unlocked()?;
        if previous.profiles.len() >= MAX_PROFILES {
            return Err("La session est limitée à 32 profils.".into());
        }
        let mut catalog = previous.clone();
        let id = loop {
            let id = new_id()?;
            if catalog.profile(&id).is_none() {
                break id;
            }
        };
        catalog.profiles.push(BrowserProfile::new(id, name)?);
        self.commit(stored, &previous, &catalog)?;
        Ok(catalog)
    }
    fn update_profile(&self, profile: BrowserProfile) -> Result<ProfileCatalog, String> {
        profile.validate()?;
        if profile.locked {
            return Err("Déverrouillez le profil avant de le modifier.".into());
        }
        let _guard = self.catalog_lock()?;
        let (stored, previous) = self.catalog_unlocked()?;
        let mut catalog = previous.clone();
        let index = catalog
            .profiles
            .iter()
            .position(|p| p.id == profile.id)
            .ok_or("Profil inconnu.")?;
        if catalog.profiles[index].locked {
            return Err("Déverrouillez ce profil pour continuer.".into());
        }
        catalog.profiles[index] = profile;
        self.commit(stored, &previous, &catalog)?;
        Ok(catalog)
    }
    fn delete_profile(&self, id: &ProfileId) -> Result<ProfileDeletion, String> {
        self.delete_profile_with_writer(id, Self::save_stored)
    }
    fn set_default_profile(&self, id: &ProfileId) -> Result<ProfileCatalog, String> {
        let _guard = self.catalog_lock()?;
        let (stored, previous) = self.catalog_unlocked()?;
        if previous.profile(id).is_none() {
            return Err("Profil inconnu.".into());
        }
        let mut catalog = previous.clone();
        catalog.default_profile = id.clone();
        self.commit(stored, &previous, &catalog)?;
        Ok(catalog)
    }
    fn lock_profile(&self, id: &ProfileId) -> Result<Box<dyn ProfileLease>, String> {
        let _guard = self.catalog_lock()?;
        let stored = self.load_stored()?;
        let entry = stored.entry(id)?;
        let key = self.entry_key(entry)?;
        self.profile_from_entry(entry, key.as_ref())?;
        let lock = self.profile_lock(id)?;
        self.leases
            .lock()
            .map_err(|_| "Verrous indisponibles.")?
            .insert(id.clone());
        Ok(Box::new(FileProfileLease {
            store: self.clone(),
            id: id.clone(),
            key,
            _lock: lock,
        }))
    }
    fn unlock_profile(
        &self,
        id: &ProfileId,
        secret: &ProfileSecret,
    ) -> Result<ProfileCatalog, String> {
        match self.unlock_checked(id, secret, false)? {
            UnlockOutcome::Unlocked(catalog) => Ok(catalog),
            UnlockOutcome::Reset => unreachable!(),
        }
    }
    fn submit_unlock(
        &self,
        id: &ProfileId,
        secret: &ProfileSecret,
    ) -> Result<UnlockOutcome, String> {
        self.unlock_checked(id, secret, true)
    }
    fn configure_reset(
        &self,
        proofs: &[(ProfileId, ProfileSecret)],
        pattern: Option<&ProfileSecret>,
    ) -> Result<ProfileCatalog, String> {
        // Validate against the current catalog under the same lock as the commit.
        // This path never evaluates the destructive unlock action.
        let _guard = self.catalog_lock()?;
        let mut stored = self.load_stored()?;
        if let Some(trigger) = pattern {
            if trigger.protection() != ProfileProtection::Pattern
                || !stored
                    .profiles
                    .iter()
                    .any(|entry| entry.protection.kind() == ProfileProtection::Pattern)
            {
                return Err(
                    "Un profil protégé par schéma est requis pour l’effacement global.".into(),
                );
            }
        }
        let protected = stored
            .profiles
            .iter()
            .filter(|p| p.protection.kind().requires_unlock());
        if proofs.is_empty() || proofs.len() != protected.clone().count() {
            return Err("Validez tous les profils protégés.".into());
        }
        // Check the whole request before spending time deriving the first key.
        // A later profile's cooldown must not expire during earlier proofs.
        for entry in protected.clone() {
            self.check_retry_delay(&entry.id)?;
        }
        for entry in protected {
            let proof = &proofs
                .iter()
                .find(|(id, _)| id == &entry.id)
                .ok_or("Protection modifiée. Recommencez.")?
                .1;
            if entry.open_protected_key(proof).is_err() {
                self.record_failed_attempt(&entry.id)?;
                return Err("Validation des profils impossible.".into());
            }
            self.clear_failed_attempts(&entry.id)?;
            if pattern.is_some_and(|second| second.as_bytes() == proof.as_bytes()) {
                return Err(
                    "Le schéma global doit différer de tous les schémas principaux.".into(),
                );
            }
        }
        stored.reset = match pattern {
            Some(secret) => Some(wrap_key(
                secret.as_bytes(),
                random_key()?.as_ref(),
                RESET_PATTERN,
            )?),
            None => None,
        };
        self.save_stored(&stored)?;
        let catalog = self.hydrate(&stored)?;
        self.remember(&catalog)?;
        Ok(catalog)
    }
    fn protect_profile(
        &self,
        mut profile: BrowserProfile,
        secret: Option<&ProfileSecret>,
    ) -> Result<ProfileCatalog, String> {
        profile.validate()?;
        if profile.locked {
            return Err("Déverrouillez ce profil avant de changer sa protection.".into());
        }
        let _guard = self.catalog_lock()?;
        let mut stored = self.load_stored()?;
        let _lease = if self
            .leases
            .lock()
            .map_err(|_| "Verrous indisponibles.")?
            .contains(&profile.id)
        {
            None
        } else {
            Some(self.profile_lock(&profile.id)?)
        };
        let index = stored
            .profiles
            .iter()
            .position(|p| p.id == profile.id)
            .ok_or("Profil inconnu.")?;
        let key = self.entry_key(&stored.profiles[index])?;
        // A protection change is not permission to replace damaged or
        // inconsistently bound source data with a fresh document.
        self.profile_from_entry(&stored.profiles[index], key.as_ref())?;
        profile.protection = secret.map_or(ProfileProtection::Device, ProfileSecret::protection);
        if stored.profiles[index].protection.kind() == ProfileProtection::Device
            && profile.protection.requires_unlock()
            && profile.lock_minutes == 0
        {
            profile.lock_minutes = genez_application::profiles::DEFAULT_LOCK_MINUTES;
        }
        if let (Some(next), Some(reset)) = (
            secret.filter(|s| s.protection() == ProfileProtection::Pattern),
            stored.reset.as_ref(),
        ) {
            if xgen::unwrap_key(next.as_bytes(), reset, RESET_PATTERN).is_ok() {
                return Err("Choisissez un schéma différent.".into());
            }
        }
        if profile.protection != ProfileProtection::Pattern
            && stored.reset.is_some()
            && stored
                .profiles
                .iter()
                .all(|p| p.id == profile.id || p.protection.kind() != ProfileProtection::Pattern)
        {
            return Err(
                "Désactivez l’effacement global avant de retirer le dernier schéma principal."
                    .into(),
            );
        }
        let protection = match secret {
            Some(phrase) if phrase.protection() == ProfileProtection::Passphrase => {
                KeyProtection::Passphrase(xgen::wrap_passphrase(
                    phrase,
                    key.as_ref(),
                    &context("passphrase-key", &profile.id),
                )?)
            }
            Some(pattern) => KeyProtection::Pattern(wrap_key(
                pattern.as_bytes(),
                key.as_ref(),
                context("pattern-key", &profile.id),
            )?),
            None => KeyProtection::Device(
                BASE64.encode(
                    self.device_cipher(&profile.id)?
                        .seal(key.as_ref(), context("profile-key", &profile.id))?,
                ),
            ),
        };
        let document = BASE64.encode(encode_json(
            &LocalCipher::new(key.as_ref())?,
            &profile,
            &context("profile", &profile.id),
            MAX_CATALOG_BYTES,
        )?);
        stored.profiles[index] = StoredProfile {
            id: profile.id.clone(),
            protection,
            pattern_input: profile.pattern_input,
            document,
        };
        self.save_stored(&stored)?;
        self.forget_profile_key(&profile.id);
        if profile.settings.cookies != genez_domain::security::CookiePolicy::Persistent {
            self.clear_cookies_unlocked(&profile.id).map_err(|_| {
                "Protection enregistrée. Les anciens cookies n’ont pas pu être effacés.".to_owned()
            })?;
        }
        if !profile.restore_tabs || profile.settings.history_disabled {
            self.clear_unlocked(&profile.id).map_err(|_| {
                "Protection enregistrée. L’ancienne session n’a pas pu être effacée. La restauration reste désactivée.".to_owned()
            })?;
        }
        self.authorize_profile(&stored, &profile.id, key)
    }
    fn forget_unlocked_profiles(&self) {
        // The last hydrated catalog also holds private settings. Drop it
        // before any further disk access, including a failed reload.
        if let Ok(mut observed) = self.observed.lock() {
            *observed = None;
        }
        if let Ok(mut keys) = self.keys.lock() {
            keys.clear();
        }
    }
    fn forget_profile_key(&self, id: &ProfileId) {
        if let Ok(mut keys) = self.keys.lock() {
            keys.remove(id);
        }
    }
}
struct FileProfileLease {
    store: JsonProfileStore,
    id: ProfileId,
    key: SecretKey,
    _lock: FileLock,
}
impl FileProfileLease {
    fn read_private<T: DeserializeOwned>(
        &self,
        kind: &str,
        limit: usize,
    ) -> Result<Option<T>, String> {
        let path = self
            .store
            .profile_directory(&self.id)?
            .join(format!("{kind}.xgen"));
        let Some(bytes) = read_bytes(&path, sealed_limit(limit))? else {
            return Ok(None);
        };
        let key = derive_key(self.key.as_ref(), context(&format!("{kind}-key"), &self.id))?;
        decode_json(
            &LocalCipher::new(key.as_ref())?,
            &bytes,
            &context(kind, &self.id),
            limit,
        )
        .map(Some)
    }
    fn write_private<T: Serialize>(
        &self,
        kind: &str,
        item: &T,
        limit: usize,
    ) -> Result<(), String> {
        let key = derive_key(self.key.as_ref(), context(&format!("{kind}-key"), &self.id))?;
        let data = encode_json(
            &LocalCipher::new(key.as_ref())?,
            item,
            &context(kind, &self.id),
            limit,
        )?;
        atomic_write(
            &self
                .store
                .profile_directory(&self.id)?
                .join(format!("{kind}.xgen")),
            &data,
        )
    }
    fn save_session(&self, session: &SessionSnapshot, autosave: bool) -> Result<(), String> {
        session.validate()?;
        let _guard = self.store.catalog_lock()?;
        if !self.enabled()? {
            return self.store.clear_unlocked(&self.id);
        }
        // The authenticated read is mandatory even for equal snapshots. It
        // also handles interrupted migrations and rejects damaged envelopes.
        let previous = self.store.read_session_value(&self.id, self.key.as_ref())?;
        if autosave && previous.as_ref() == Some(session) {
            return Ok(());
        }
        self.store
            .write_session_value(&self.id, self.key.as_ref(), session)
    }
    fn enabled(&self) -> Result<bool, String> {
        let stored = self.store.load_stored()?;
        let profile = self
            .store
            .profile_from_entry(stored.entry(&self.id)?, self.key.as_ref())?;
        Ok(profile.restore_tabs && !profile.settings.history_disabled)
    }
}
impl Drop for FileProfileLease {
    fn drop(&mut self) {
        if let Ok(mut owned) = self.store.leases.lock() {
            owned.remove(&self.id);
        }
    }
}
impl ProfileLease for FileProfileLease {
    fn read_favorites(&self) -> Result<Option<Vec<genez_application::profiles::Favorite>>, String> {
        let _guard = self.store.catalog_lock()?;
        let items: Option<Vec<_>> = self.read_private("favorites", 2 * 1024 * 1024)?;
        if let Some(ref items) = items {
            genez_application::profiles::Favorite::validate_all(items)?;
        }
        Ok(items)
    }
    fn write_favorites(
        &self,
        items: &[genez_application::profiles::Favorite],
    ) -> Result<(), String> {
        genez_application::profiles::Favorite::validate_all(items)?;
        let _guard = self.store.catalog_lock()?;
        self.write_private("favorites", &items, 2 * 1024 * 1024)
    }
    fn begin_session(&self) -> Result<bool, String> {
        let _guard = self.store.catalog_lock()?;
        if !self.enabled()? {
            return Ok(false);
        }
        let previous = self.read_private::<bool>("running", 16)?.unwrap_or(false);
        if !previous {
            self.write_private("running", &true, 16)?;
        }
        Ok(previous)
    }
    fn finish_session(&self) -> Result<(), String> {
        let _guard = self.store.catalog_lock()?;
        self.store.unlink_data(&self.id, "running.xgen")
    }
    fn profile_id(&self) -> &ProfileId {
        &self.id
    }
    fn read_cookies(&self) -> Result<genez_application::site_cookies::SavedCookies, String> {
        let _guard = self.store.catalog_lock()?;
        let stored = self.store.load_stored()?;
        let profile = self
            .store
            .profile_from_entry(stored.entry(&self.id)?, self.key.as_ref())?;
        if profile.settings.cookies != genez_domain::security::CookiePolicy::Persistent {
            self.store.clear_cookies_unlocked(&self.id)?;
            return Ok(Default::default());
        }
        let path = self.store.profile_directory(&self.id)?.join("cookies.xgen");
        let Some(bytes) = read_bytes(&path, sealed_limit(MAX_CATALOG_BYTES))? else {
            return Ok(Default::default());
        };
        let key = derive_key(self.key.as_ref(), context("cookies-key", &self.id))?;
        decode_json(
            &LocalCipher::new(key.as_ref())?,
            &bytes,
            &context("cookies", &self.id),
            MAX_CATALOG_BYTES,
        )
    }
    fn write_cookies(
        &self,
        saved: &genez_application::site_cookies::SavedCookies,
    ) -> Result<(), String> {
        let _guard = self.store.catalog_lock()?;
        let stored = self.store.load_stored()?;
        let profile = self
            .store
            .profile_from_entry(stored.entry(&self.id)?, self.key.as_ref())?;
        if saved.is_empty()
            || profile.settings.cookies != genez_domain::security::CookiePolicy::Persistent
        {
            return self.store.clear_cookies_unlocked(&self.id);
        }
        let key = derive_key(self.key.as_ref(), context("cookies-key", &self.id))?;
        let sealed = encode_json(
            &LocalCipher::new(key.as_ref())?,
            saved,
            &context("cookies", &self.id),
            MAX_CATALOG_BYTES,
        )?;
        atomic_write(
            &self.store.profile_directory(&self.id)?.join("cookies.xgen"),
            &sealed,
        )
    }
    fn read_session(&self) -> Result<Option<SessionSnapshot>, String> {
        let _guard = self.store.catalog_lock()?;
        if !self.enabled()? {
            return Ok(None);
        }
        self.store.read_session_value(&self.id, self.key.as_ref())
    }
    fn write_session(&self, session: &SessionSnapshot) -> Result<(), String> {
        self.save_session(session, false)
    }
    fn checkpoint_session(&self, session: &SessionSnapshot) -> Result<(), String> {
        self.save_session(session, true)
    }
    fn clear_session(&self) -> Result<(), String> {
        let _guard = self.store.catalog_lock()?;
        self.store.clear_unlocked(&self.id)
    }
}

fn new_id() -> Result<ProfileId, String> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random)
        .map_err(|_| "La génération aléatoire d’identifiant de profil a échoué.")?;
    let text: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    ProfileId::parse(&text)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    version: u32,
    checksum: String,
    payload: serde_json::Value,
}
fn checksum(payload: &serde_json::Value) -> Result<String, String> {
    let bytes = serde_json::to_vec(payload).map_err(|_| "Données de profil non sérialisables.")?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}
fn read_document<T: DeserializeOwned>(path: &Path, limit: usize) -> Result<Option<T>, String> {
    let Some(bytes) = read_bytes(path, limit)? else {
        return Ok(None);
    };
    decode_legacy(&bytes).map(Some)
}
fn decode_legacy<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    let envelope: Envelope = serde_json::from_slice(bytes)
        .map_err(|_| "Fichier de profil corrompu ; les données sont conservées.".to_owned())?;
    if envelope.version != ENVELOPE_VERSION || checksum(&envelope.payload)? != envelope.checksum {
        return Err(
            "Version ou intégrité du fichier de profil invalide ; les données sont conservées."
                .into(),
        );
    }
    serde_json::from_value(envelope.payload)
        .map_err(|_| "Contenu du profil invalide ; les données sont conservées.".into())
}
#[cfg(test)]
fn write_document<T: Serialize>(path: &Path, value: &T, limit: usize) -> Result<(), String> {
    let payload =
        serde_json::to_value(value).map_err(|_| "Données de profil non sérialisables.")?;
    let envelope = Envelope {
        version: ENVELOPE_VERSION,
        checksum: checksum(&payload)?,
        payload,
    };
    let bytes =
        serde_json::to_vec_pretty(&envelope).map_err(|_| "Données de profil non sérialisables.")?;
    if bytes.len() > limit {
        return Err("Fichier de profil supérieur à la limite autorisée.".into());
    }
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.file_type().is_file() => {
            return Err("Le fichier de profil doit être régulier et sans lien symbolique.".into())
        }
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err("Impossible d’inspecter le fichier de profil.".into())
        }
        _ => {}
    }
    let directory = path.parent().ok_or("Répertoire de profil absent.")?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)
        .map_err(|_| "Impossible de préparer l’écriture privée du profil.")?;
    crate::private_storage::set_private_file(temporary.as_file())
        .map_err(|_| "Impossible de protéger le fichier temporaire du profil.")?;
    temporary
        .write_all(&bytes)
        .and_then(|()| temporary.as_file().sync_data())
        .map_err(|_| "Écriture du profil interrompue.")?;
    temporary
        .persist(path)
        .map_err(|_| "Impossible de remplacer atomiquement le profil.")?;
    sync_directory(directory)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use genez_application::profiles::SessionTab;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn store(directory: &tempfile::TempDir) -> JsonProfileStore {
        JsonProfileStore::for_test(directory.path().join("genez")).unwrap()
    }
    fn session(address: &str) -> SessionSnapshot {
        SessionSnapshot::new(vec![SessionTab::from_address(address)], 0).unwrap()
    }

    #[test]
    fn explicit_initialization_round_trips_profiles_and_isolates_sessions() {
        let directory = tempfile::tempdir().unwrap();
        let store = store(&directory);
        assert!(
            !store.root_path().exists(),
            "construction must not write app data"
        );
        let catalog = store.load_catalog().unwrap();
        assert_eq!(catalog.profiles[0].name, "Personnel");
        assert!(catalog.profiles[0].restore_tabs);
        assert_eq!(
            catalog.profiles[0].settings,
            genez_domain::security::SecuritySettings::default()
        );
        let first = catalog.default_profile;
        let catalog = store.create_profile("Travail").unwrap();
        let second = catalog.profiles.last().unwrap().id.clone();
        assert_ne!(first, second);
        let first_lease = store.lock_profile(&first).unwrap();
        let second_lease = store.lock_profile(&second).unwrap();
        assert!(first_lease.read_session().unwrap().is_none());
        first_lease
            .write_session(&session("https://example.org/?q=rust&page=2"))
            .unwrap();
        second_lease
            .write_session(&session("https://example.net/work"))
            .unwrap();
        assert_eq!(
            first_lease.read_session().unwrap().unwrap().tabs[0].address(),
            Some("https://example.org/?q=rust&page=2")
        );
        assert_eq!(
            second_lease.read_session().unwrap().unwrap().tabs[0].address(),
            Some("https://example.net/work")
        );
        assert!(
            store.delete_profile(&second).is_err(),
            "active profiles cannot be deleted"
        );
        drop(second_lease);
        let deletion = store.delete_profile(&second).unwrap();
        assert!(deletion.warning.is_none());
        let catalog = deletion.catalog;
        assert_eq!(catalog.profiles.len(), 1);
        assert_eq!(catalog.default_profile, first);
        assert!(!store
            .profile_directory(&second)
            .unwrap()
            .join("session.xgen")
            .exists());
        assert!(store.delete_profile(&first).is_err());
        first_lease.clear_session().unwrap();
        assert!(first_lease.read_session().unwrap().is_none());
    }

    #[test]
    fn disabling_restoration_erases_old_addresses_and_cannot_be_recreated_by_autosave() {
        let directory = tempfile::tempdir().unwrap();
        let store = store(&directory);
        let mut profile = store.load_catalog().unwrap().profiles.remove(0);
        let lease = store.lock_profile(&profile.id).unwrap();
        lease
            .write_session(&session("https://example.org/private"))
            .unwrap();
        profile.restore_tabs = false;
        store.update_profile(profile.clone()).unwrap();
        let path = store
            .profile_directory(&profile.id)
            .unwrap()
            .join("session.xgen");
        assert!(!path.exists());
        lease
            .write_session(&session("https://example.net/other"))
            .unwrap();
        assert!(!path.exists());
        assert!(lease.read_session().unwrap().is_none());
    }

    #[test]
    fn equal_session_checkpoints_preserve_the_existing_envelope() {
        let directory = tempfile::tempdir().unwrap();
        let store = store(&directory);
        let id = store.load_catalog().unwrap().default_profile;
        let lease = store.lock_profile(&id).unwrap();
        let path = store.profile_directory(&id).unwrap().join("session.xgen");
        let initial = session("https://example.org/");
        lease.checkpoint_session(&initial).unwrap();
        let first = fs::read(&path).unwrap();
        lease.checkpoint_session(&initial).unwrap();
        assert_eq!(fs::read(&path).unwrap(), first);
        let changed = session("https://example.org/news");
        lease.checkpoint_session(&changed).unwrap();
        assert_ne!(fs::read(&path).unwrap(), first);
        assert_eq!(lease.read_session().unwrap().as_ref(), Some(&changed));
        let damaged = b"invalid envelope";
        fs::write(&path, damaged).unwrap();
        assert!(lease.checkpoint_session(&changed).is_err());
        assert_eq!(fs::read(path).unwrap(), damaged);
    }

    #[test]
    fn corrupt_catalogs_and_sessions_remain_untouched_until_explicit_clear() {
        let directory = tempfile::tempdir().unwrap();
        let store = store(&directory);
        let catalog = store.load_catalog().unwrap();
        let lease = store.lock_profile(&catalog.default_profile).unwrap();
        lease
            .write_session(&session("https://example.org/"))
            .unwrap();
        let path = store
            .profile_directory(&catalog.default_profile)
            .unwrap()
            .join("session.xgen");
        let mut damaged = fs::read(&path).unwrap();
        let middle = damaged.len() / 2;
        damaged[middle] ^= 0x80;
        fs::write(&path, &damaged).unwrap();
        assert!(lease.read_session().is_err());
        assert!(lease.write_session(&SessionSnapshot::default()).is_err());
        assert_eq!(fs::read(&path).unwrap(), damaged);
        lease.clear_session().unwrap();
        lease.write_session(&SessionSnapshot::default()).unwrap();
        let catalog_path = store.root_path().join("profiles.xgen");
        fs::write(&catalog_path, b"broken JSON").unwrap();
        assert!(store.load_catalog().is_err());
        assert!(store.create_profile("No overwrite").is_err());
        assert_eq!(fs::read(&catalog_path).unwrap(), b"broken JSON");
    }

    #[test]
    fn files_are_private_symlinks_are_refused_and_oversized_files_are_bounded() {
        let directory = tempfile::tempdir().unwrap();
        let store = store(&directory);
        let catalog = store.load_catalog().unwrap();
        let lease = store.lock_profile(&catalog.default_profile).unwrap();
        lease.write_session(&SessionSnapshot::default()).unwrap();
        let profile = store.profile_directory(&catalog.default_profile).unwrap();
        for path in [
            store.root_path().to_path_buf(),
            store.root_path().join("profiles"),
            profile.clone(),
        ] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        for path in [
            store.root_path().join("profiles.xgen"),
            store.root_path().join("catalog.lock"),
            profile.join("session.xgen"),
            profile.join("profile.lock"),
        ] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let session_path = profile.join("session.xgen");
        OpenOptions::new()
            .write(true)
            .open(&session_path)
            .unwrap()
            .set_len(MAX_SESSION_BYTES as u64 + 1)
            .unwrap();
        assert!(lease.read_session().is_err());
        lease.clear_session().unwrap();
        let external = directory.path().join("external");
        fs::write(&external, b"keep outside content").unwrap();
        symlink(&external, &session_path).unwrap();
        assert!(lease.read_session().is_err());
        assert!(lease.write_session(&SessionSnapshot::default()).is_err());
        assert!(lease.clear_session().is_err());
        assert_eq!(fs::read(&external).unwrap(), b"keep outside content");
        let linked = directory.path().join("linked");
        symlink(store.root_path(), &linked).unwrap();
        assert!(JsonProfileStore::for_test(linked)
            .unwrap()
            .load_catalog()
            .is_err());
        let catalog_path = store.root_path().join("profiles.xgen");
        fs::remove_file(&catalog_path).unwrap();
        symlink(&external, catalog_path).unwrap();
        assert!(store.load_catalog().is_err());
    }

    #[test]
    fn independent_catalog_writers_do_not_lose_profiles_or_overwrite_stale_catalogs() {
        let directory = tempfile::tempdir().unwrap();
        let first = store(&directory);
        let second = store(&directory);
        let stale = first.load_catalog().unwrap();
        second.load_catalog().unwrap();
        second.create_profile("Other instance").unwrap();
        assert!(first.save_catalog(&stale).is_err());
        let catalog = first.create_profile("First instance").unwrap();
        assert_eq!(catalog.profiles.len(), 3);
        assert_eq!(second.load_catalog().unwrap(), catalog);
    }

    #[test]
    fn atomic_session_replacement_never_exposes_partial_or_unauthenticated_ciphertext() {
        let directory = tempfile::tempdir().unwrap();
        let store = store(&directory);
        let id = store.load_catalog().unwrap().default_profile;
        let lease = store.lock_profile(&id).unwrap();
        lease.write_session(&SessionSnapshot::default()).unwrap();
        let path = store.profile_directory(&id).unwrap().join("session.xgen");
        let stored = store.load_stored().unwrap();
        let key = store.entry_key(stored.entry(&id).unwrap()).unwrap();
        let writer = std::thread::spawn(move || {
            for index in 0..24 {
                lease
                    .write_session(&session(&format!("https://example.org/page/{index}")))
                    .unwrap();
            }
        });
        for _ in 0..64 {
            store
                .read_session_value(&id, key.as_ref())
                .unwrap()
                .unwrap()
                .validate()
                .unwrap();
        }
        writer.join().unwrap();
        assert!(fs::read_dir(path.parent().unwrap()).unwrap().all(|entry| {
            matches!(
                entry.unwrap().file_name().to_str(),
                Some("session.xgen" | "profile.lock")
            )
        }));
    }

    #[test]
    fn profile_lock_process_probe() {
        let Some(path) = std::env::var_os("GENEZ_TEST_PROFILE_LOCK_ROOT") else {
            return;
        };
        let store = JsonProfileStore::for_test(path.into()).unwrap();
        // The child has a separate in-memory keyring. Probe the same OS
        // lease directly without sharing a decryption key via the environment.
        let id = ProfileId::parse(&std::env::var("GENEZ_TEST_PROFILE_ID").unwrap()).unwrap();
        let locked = store.profile_lock(&id);
        assert_eq!(
            locked.is_ok(),
            std::env::var("GENEZ_TEST_PROFILE_LOCK_EXPECT").unwrap() == "free"
        );
    }

    #[test]
    fn profile_lease_is_exclusive_across_processes_and_released_on_drop() {
        let directory = tempfile::tempdir().unwrap();
        let store = store(&directory);
        let id = store.load_catalog().unwrap().default_profile;
        let lease = store.lock_profile(&id).unwrap();
        assert!(store.lock_profile(&id).is_err());
        let probe = |expected: &str| {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "profile_store::tests::profile_lock_process_probe",
                    "--nocapture",
                ])
                .env("GENEZ_TEST_PROFILE_LOCK_ROOT", store.root_path())
                .env("GENEZ_TEST_PROFILE_ID", id.as_str())
                .env("GENEZ_TEST_PROFILE_LOCK_EXPECT", expected)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stdout)
            );
        };
        probe("busy");
        drop(lease);
        probe("free");
        assert!(store.lock_profile(&id).is_ok());
    }
}
