//! One-way import of the 0x0301 store. Callers hold catalog.lock. Each
//! session is replaced before the catalog that commits its new suite. If the
//! process stops between renames, the original DEK can still open that session.
use super::*;

struct SessionReplacement {
    path: PathBuf,
    sealed: Vec<u8>,
}

impl JsonProfileStore {
    pub(super) fn migrate_v3_catalog(&self, bytes: &[u8]) -> Result<StoredCatalog, String> {
        let master = self.vault.existing_key_unlocked(CATALOG_CONTEXT)?;
        let plain = xgen::open_v3(master.as_ref(), bytes, CATALOG_CONTEXT, MAX_CATALOG_BYTES)?;
        let mut stored: StoredCatalog =
            serde_json::from_slice(&plain).map_err(|_| "Catalogue XGEN v3 invalide.".to_owned())?;
        drop(plain);
        stored.validate()?;

        // A running v3 browser must close before we can change its files.
        let _locks = stored
            .profiles
            .iter()
            .map(|entry| self.profile_lock(&entry.id))
            .collect::<Result<Vec<_>, _>>()?;
        let mut sessions = Vec::new();
        for entry in &mut stored.profiles {
            match &entry.protection {
                KeyProtection::Pattern(wrap) => {
                    // The authenticated catalog stores the pending state.
                    // No device-encrypted recovery copy of the DEK is made.
                    for encoded in [&wrap.wrapped_key_b64, &entry.document] {
                        let envelope = BASE64
                            .decode(encoded)
                            .map_err(|_| "Profil XGEN v3 invalide.")?;
                        if !xgen::needs_v3_migration(&envelope) {
                            return Err("Suite de profil XGEN v3 incohérente.".into());
                        }
                    }
                    entry.protection = KeyProtection::PatternV3(wrap.clone());
                }
                KeyProtection::PatternV3(_) | KeyProtection::Passphrase(_) => {
                    return Err("Catalogue XGEN v3 incohérent.".into())
                }
                KeyProtection::Device(wrapped) => {
                    let aad = context("profile-key", &entry.id);
                    let wrapping_key = self.vault.existing_key_unlocked(&aad)?;
                    let bytes = BASE64
                        .decode(wrapped)
                        .map_err(|_| "Clé XGEN v3 invalide.")?;
                    let key = xgen::open_v3(wrapping_key.as_ref(), &bytes, &aad, xgen::KEY_BYTES)?;
                    if key.len() != xgen::KEY_BYTES {
                        return Err("Clé XGEN v3 invalide.".into());
                    }
                    let sealed =
                        LocalCipher::new(wrapping_key.as_ref())?.seal_verified(&key, &aad)?;
                    sessions.extend(self.prepare_v3_profile(entry, &key)?);
                    entry.protection = KeyProtection::Device(BASE64.encode(sealed));
                }
            }
        }
        self.commit_migration(&stored, sessions)?;
        Ok(stored)
    }

    pub(super) fn migrate_unlocked_profile(
        &self,
        stored: &mut StoredCatalog,
        id: &ProfileId,
        key: &[u8],
        wrap: PatternWrap,
    ) -> Result<(), String> {
        let _lease = self.profile_lock(id)?;
        let entry = stored
            .profiles
            .iter_mut()
            .find(|p| &p.id == id)
            .ok_or("Profil inconnu.")?;
        let session = self.prepare_v3_profile(entry, key)?;
        entry.protection = KeyProtection::Pattern(wrap);
        self.commit_migration(stored, session)
    }

    fn prepare_v3_profile(
        &self,
        entry: &mut StoredProfile,
        key: &[u8],
    ) -> Result<Option<SessionReplacement>, String> {
        let id = &entry.id;
        let aad = context("profile", id);
        let document = BASE64
            .decode(&entry.document)
            .map_err(|_| "Profil XGEN v3 invalide.")?;
        let plain = xgen::open_v3(key, &document, &aad, MAX_CATALOG_BYTES)?;
        let profile = serde_json::from_slice(&plain).map_err(|_| "Profil XGEN v3 invalide.")?;
        Self::validate_binding(entry, &profile)?;
        entry.document = BASE64.encode(LocalCipher::new(key)?.seal_verified(&plain, &aad)?);

        let path = self.profile_directory(id)?.join("session.xgen");
        let Some(bytes) = read_bytes(&path, sealed_limit(MAX_SESSION_BYTES))? else {
            return Ok(None);
        };
        let aad = context("session", id);
        let session_key = derive_key(key, context("session-key", id))?;
        let cipher = LocalCipher::new(session_key.as_ref())?;
        let previous = xgen::needs_v3_migration(&bytes);
        let plain = if previous {
            xgen::open_v3(session_key.as_ref(), &bytes, &aad, MAX_SESSION_BYTES)?
        } else {
            // Resume only if the already-installed v7 file authenticates.
            cipher.open_limited(&bytes, &aad, MAX_SESSION_BYTES)?
        };
        let session: SessionSnapshot =
            serde_json::from_slice(&plain).map_err(|_| "Session XGEN invalide.".to_owned())?;
        session.validate()?;
        if let Some(clear) =
            read_document::<SessionSnapshot>(&path.with_extension("json"), MAX_SESSION_BYTES)?
        {
            if clear != session {
                return Err(
                    "Les sessions JSON et XGEN divergent. Les deux fichiers sont conservés.".into(),
                );
            }
        }
        if !previous {
            return Ok(None);
        }
        Ok(Some(SessionReplacement {
            path,
            sealed: cipher.seal_verified(&plain, &aad)?,
        }))
    }

    fn commit_migration(
        &self,
        stored: &StoredCatalog,
        sessions: impl IntoIterator<Item = SessionReplacement>,
    ) -> Result<(), String> {
        // Prepare and authenticate every replacement before the first rename.
        stored.validate()?;
        let plain =
            Zeroizing::new(serde_json::to_vec(stored).map_err(|_| "Catalogue XGEN invalide.")?);
        let sealed = self
            .catalog_cipher()?
            .seal_verified(&plain, CATALOG_CONTEXT)?;
        for session in sessions {
            atomic_write(&session.path, &session.sealed)?;
        }
        atomic_write(&self.root_path().join("profiles.xgen"), &sealed)
    }
}
