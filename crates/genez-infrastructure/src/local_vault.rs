//! One application-owned XGEN key boundary. No page process receives this key.
use crate::{
    keyring::{Keyring, SecretTool},
    private_storage::{atomic_write, private_directory, read_bytes, FileLock},
    xgen::{derive_key, open_v3, random_key, LocalCipher, SecretKey, KEY_BYTES},
};
use std::{
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
};
use zeroize::Zeroizing;

const MAGIC: &[u8] = b"GENEZ-KEYRING-2\0";
const V1: &[u8] = b"GENEZ XGEN local vault v1\n";
const V2: &[u8] = b"GENEZ XGEN Secret Service v2\n";
// Only set after a catalog has been committed and authenticated. A vault
// created just before a crash can still finish its first initialization.
const WITH_CATALOG: &[u8] = b"GENEZ XGEN Secret Service v2\ncatalog\n";
const PREFIX: usize = MAGIC.len() + 16;
const MAX_SLOT_BYTES: usize = 32 * 1024;
const INVALID: &str = "Clé XGEN locale invalide. Restaurez le coffre et le trousseau associés.";
struct CachedKey {
    key: SecretKey,
    slot: Vec<u8>,
    has_catalog: bool,
}
fn slot_id(slot: &[u8]) -> Result<String, String> {
    if !slot.starts_with(MAGIC)
        || !slot
            .get(PREFIX..)
            .is_some_and(|s| s.starts_with(crate::xgen::HEADER))
    {
        return Err(INVALID.into());
    }
    let id = u128::from_be_bytes(slot[MAGIC.len()..PREFIX].try_into().map_err(|_| INVALID)?);
    Ok(format!("{id:032x}"))
}
fn installation_key(bytes: &[u8]) -> Result<SecretKey, String> {
    if bytes.len() != KEY_BYTES || bytes.iter().all(|byte| *byte == 0) {
        return Err(INVALID.into());
    }
    let mut key = Zeroizing::new([0; KEY_BYTES]);
    key.copy_from_slice(bytes);
    Ok(key)
}
pub(crate) fn application_key(master: &[u8], context: &[u8]) -> Result<SecretKey, String> {
    let mut purpose = b"genez:app-data-key:v1:".to_vec();
    purpose.extend_from_slice(context);
    derive_key(master, &purpose)
}

#[derive(Clone)]
pub struct AppDataVault {
    root: PathBuf,
    keyring: Arc<dyn Keyring>,
    key: Arc<Mutex<Option<CachedKey>>>,
}
impl AppDataVault {
    pub fn discover() -> Result<Self, String> {
        let root = match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            Some(path) => PathBuf::from(path).join("genez"),
            None => PathBuf::from(
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .ok_or("HOME est absent ; indiquez un répertoire de données explicite.")?,
            )
            .join(".local/share/genez"),
        };
        Self::at(root)
    }
    /// Construction has no I/O and does not silently initialize user data.
    pub fn at(root: PathBuf) -> Result<Self, String> {
        if !root.is_absolute()
            || root.file_name().is_none()
            || root.components().any(|v| matches!(v, Component::ParentDir))
        {
            return Err("Le répertoire privé doit être absolu et sans traversée de chemin.".into());
        }
        Ok(Self {
            root,
            keyring: Arc::new(SecretTool(PathBuf::from("/usr/bin/secret-tool"))),
            key: Default::default(),
        })
    }
    /// Test fixtures share an in-memory service across simulated restarts.
    #[cfg(any(test, feature = "test-keyring"))]
    pub fn for_test(root: PathBuf) -> Result<Self, String> {
        static FIXTURE: std::sync::OnceLock<Arc<crate::keyring::MemoryKeyring>> =
            std::sync::OnceLock::new();
        Ok(Self {
            keyring: FIXTURE.get_or_init(Default::default).clone(),
            ..Self::at(root)?
        })
    }

    pub fn root_path(&self) -> &Path {
        &self.root
    }

    /// Caller holds catalog.lock, shared by every local-data key consumer.
    pub(crate) fn cipher_unlocked(&self, context: &[u8]) -> Result<LocalCipher, String> {
        LocalCipher::new(self.key_unlocked(context, true)?.as_ref())
    }

    pub(crate) fn existing_key_unlocked(&self, context: &[u8]) -> Result<SecretKey, String> {
        self.key_unlocked(context, false)
    }

    fn key_unlocked(&self, context: &[u8], allow_creation: bool) -> Result<SecretKey, String> {
        if context.is_empty() || context.len() > 1024 {
            return Err("Contexte de chiffrement invalide.".into());
        }
        let mut guard = self.key.lock().map_err(|_| "Clé locale indisponible.")?;
        let path = self.root.join("vault.key");
        let disk = read_bytes(&path, MAX_SLOT_BYTES)?.map(Zeroizing::new);
        if let Some(cached) = guard.as_ref() {
            if disk.as_deref() != Some(&cached.slot) {
                return Err(
                    "La clé XGEN locale a changé ou a disparu. Aucune donnée n’a été réécrite."
                        .into(),
                );
            }
        } else {
            let info = self.root.join("vault.info");
            let marker = read_bytes(&info, 128)?;
            if !matches!(
                marker.as_deref(),
                None | Some(V1) | Some(V2) | Some(WITH_CATALOG)
            ) {
                return Err(INVALID.into());
            }
            let cached = match disk {
                Some(bytes) if bytes.starts_with(MAGIC) => {
                    let key = self.open_slot(&bytes)?;
                    CachedKey {
                        key,
                        slot: bytes.to_vec(),
                        has_catalog: marker.as_deref() == Some(WITH_CATALOG),
                    }
                }
                Some(bytes)
                    if bytes.len() == KEY_BYTES && matches!(marker.as_deref(), None | Some(V1)) =>
                {
                    let key = installation_key(&bytes)?;
                    // Reject the wrong legacy key before changing any file.
                    crate::profile_store::verify_installation_key(&self.root, key.as_ref())?;
                    self.bind_key(key)?
                }
                Some(_) => return Err(INVALID.into()),
                None => {
                    if !allow_creation
                        || marker.is_some()
                        || self
                            .root
                            .join("profiles.xgen")
                            .try_exists()
                            .map_err(|_| INVALID)?
                    {
                        return Err("Clé XGEN locale manquante. Restaurez le coffre avec son trousseau. Aucune nouvelle clé n’a été créée.".into());
                    }
                    self.bind_key(random_key()?)?
                }
            };
            // Slot first. A crash here leaves a complete, readable key slot.
            if matches!(marker.as_deref(), None | Some(V1)) {
                atomic_write(&info, V2)?;
            }
            *guard = Some(cached);
        }
        application_key(guard.as_ref().ok_or(INVALID)?.key.as_ref(), context)
    }

    /// Both operations are serialized by catalog.lock. The marker contains
    /// no key material and is independent of the catalog encryption format.
    pub(crate) fn mark_catalog_unlocked(&self) -> Result<(), String> {
        let mut guard = self.key.lock().map_err(|_| INVALID)?;
        let cached = guard.as_mut().ok_or(INVALID)?;
        if !cached.has_catalog {
            atomic_write(&self.root.join("vault.info"), WITH_CATALOG)?;
            cached.has_catalog = true;
        }
        Ok(())
    }

    pub(crate) fn catalog_expected_unlocked(&self) -> Result<bool, String> {
        if self
            .key
            .lock()
            .map_err(|_| INVALID)?
            .as_ref()
            .is_some_and(|c| c.has_catalog)
        {
            return Ok(true);
        }
        Ok(read_bytes(&self.root.join("vault.info"), 128)?.as_deref() == Some(WITH_CATALOG))
    }

    fn open_slot(&self, bytes: &[u8]) -> Result<SecretKey, String> {
        let id = slot_id(bytes)?;
        let wrapping = self.keyring.lookup(&id)?;
        let plaintext = LocalCipher::new(wrapping.as_ref())?
            .open_limited(&bytes[PREFIX..], &bytes[..PREFIX], KEY_BYTES)
            .map_err(|_| INVALID)?;
        installation_key(&plaintext)
    }

    fn bind_key(&self, key: SecretKey) -> Result<CachedKey, String> {
        let wrapping = random_key()?;
        let mut slot = MAGIC.to_vec();
        slot.resize(PREFIX, 0);
        getrandom::fill(&mut slot[MAGIC.len()..]).map_err(|_| "Aléa système indisponible.")?;
        let sealed = LocalCipher::new(wrapping.as_ref())?.seal(key.as_ref(), &slot)?;
        slot.extend_from_slice(&sealed);
        let id = slot_id(&slot)?;
        self.keyring.store(&id, &wrapping)?;
        // Read through the real provider and authenticate before committing.
        // Never clear the item after a failed rename/sync: the file may already
        // have been committed and this item may now be its only wrapping key.
        match self.open_slot(&slot) {
            Ok(restored) if *restored == *key => {}
            _ => {
                let _ = self.keyring.clear(&id);
                return Err(crate::keyring::UNAVAILABLE.into());
            }
        }
        atomic_write(&self.root.join("vault.key"), &slot)?;
        Ok(CachedKey {
            slot,
            key,
            has_catalog: false,
        })
    }

    pub(crate) fn detached(&self) -> Self {
        Self {
            root: self.root.clone(),
            keyring: self.keyring.clone(),
            key: Default::default(),
        }
    }

    // Only called on a detached vault after authenticating the reset and
    // durably unlinking the encrypted installation key.
    pub(crate) fn retire_key(&self) -> Result<(), String> {
        let cached = self
            .key
            .lock()
            .map_err(|_| INVALID)?
            .take()
            .ok_or(INVALID)?;
        self.keyring.clear(&slot_id(&cached.slot)?)
    }
    pub fn seal(&self, plaintext: &[u8], context: &[u8]) -> Result<Vec<u8>, String> {
        private_directory(&self.root)?;
        let _guard = FileLock::acquire(&self.root.join("catalog.lock"), true)?;
        self.cipher_unlocked(context)?.seal(plaintext, context)
    }
    pub fn open(&self, ciphertext: &[u8], context: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
        private_directory(&self.root)?;
        let _guard = FileLock::acquire(&self.root.join("catalog.lock"), true)?;
        LocalCipher::new(self.existing_key_unlocked(context)?.as_ref())?.open(ciphertext, context)
    }

    /// Explicit import for application-owned files outside the profile store.
    pub fn open_v3_for_migration(
        &self,
        ciphertext: &[u8],
        context: &[u8],
        maximum_plaintext: usize,
    ) -> Result<Zeroizing<Vec<u8>>, String> {
        private_directory(&self.root)?;
        let _guard = FileLock::acquire(&self.root.join("catalog.lock"), true)?;
        let key = self.existing_key_unlocked(context)?;
        open_v3(key.as_ref(), ciphertext, context, maximum_plaintext)
    }
}

#[cfg(test)]
#[path = "local_vault_tests.rs"]
mod tests;
