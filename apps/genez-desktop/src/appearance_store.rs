//! XGEN-encrypted appearance persistence. Construction/discovery perform no I/O.
//! Normal startup shares the application vault; explicit paths isolate their key
//! under the supplied private parent with an in-memory test keyring.
use super::appearance::{hex, parse_hex, ColorRole, Palette};
use crate::i18n::Language;
use genez_infrastructure::{xgen, AppDataVault};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const MAX_BYTES: usize = 32 * 1024;
const MAX_CIPHER_BYTES: usize = 128 * 1024;
const CONTEXT: &[u8] = b"genez:appearance:v1";
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// One authenticated snapshot. Loading an older palette defaults to French.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Appearance {
    pub palette: Palette,
    pub language: Language,
}

pub(super) struct AppearanceStore {
    path: PathBuf,
    legacy_path: PathBuf,
    vault: AppDataVault,
}
impl AppearanceStore {
    /// Explicit paths never discover HOME or the real installation key.
    #[cfg(test)]
    pub(super) fn at(path: PathBuf) -> Result<Self, String> {
        validate_path(&path)?;
        let vault = AppDataVault::for_test(
            path.parent()
                .expect("validated parent")
                .join(".appearance-vault"),
        )?;
        Self::with_vault(path, vault)
    }

    pub(super) fn with_vault(path: PathBuf, vault: AppDataVault) -> Result<Self, String> {
        validate_path(&path)?;
        let legacy_path = if path
            .extension()
            .is_some_and(|extension| extension == "xgen")
        {
            path.with_extension("json")
        } else {
            path.clone()
        };
        Ok(Self {
            path: path.with_extension("xgen"),
            legacy_path,
            vault,
        })
    }

    pub(super) fn load(&self) -> Result<Option<Appearance>, String> {
        if !directory(self.path.parent().expect("validated parent"), false)? {
            return Ok(None);
        }
        if let Some(bytes) = read_limited(&self.path, MAX_CIPHER_BYTES)? {
            // An existing ciphertext is authoritative, including when invalid.
            // Never fall back to a clear JSON file on authentication failure.
            let settings = self.decrypt(&bytes)?;
            if xgen::needs_v3_migration(&bytes) {
                self.write_encrypted(settings, Some(&bytes))?;
            }
            if let Some(legacy) = read_limited(&self.legacy_path, MAX_BYTES)? {
                // Finish a migration interrupted after the durable XGEN write.
                // Conflicting or invalid legacy bytes are preserved verbatim.
                if decode(&legacy).ok() == Some(settings) {
                    self.remove_legacy(&legacy)?;
                }
            }
            return Ok(Some(settings));
        }
        let Some(legacy) = read_limited(&self.legacy_path, MAX_BYTES)? else {
            return Ok(None);
        };
        let settings = decode(&legacy)?;
        self.write_encrypted(settings, None)?;
        self.remove_legacy(&legacy)?;
        Ok(Some(settings))
    }

    pub(super) fn save(&self, settings: Appearance) -> Result<(), String> {
        settings.palette.validate()?;
        let parent = self.path.parent().expect("validated parent");
        directory(parent, true)?;
        // An explicit Apply still cannot erase an unreadable encrypted file.
        let previous = read_limited(&self.path, MAX_CIPHER_BYTES)?;
        if let Some(bytes) = &previous {
            self.decrypt(bytes)?;
        }
        let legacy = read_limited(&self.legacy_path, MAX_BYTES)?;
        if let Some(bytes) = &legacy {
            decode(bytes)?;
        }
        self.write_encrypted(settings, previous.as_deref())?;
        if let Some(bytes) = legacy {
            self.remove_legacy(&bytes)?;
        }
        Ok(())
    }

    fn decrypt(&self, bytes: &[u8]) -> Result<Appearance, String> {
        let plaintext = if xgen::needs_v3_migration(bytes) {
            self.vault
                .open_v3_for_migration(bytes, CONTEXT, MAX_BYTES)?
        } else {
            self.vault.open(bytes, CONTEXT)?
        };
        if plaintext.len() > MAX_BYTES {
            return Err("L’apparence déchiffrée dépasse 32 Kio.".into());
        }
        decode(&plaintext)
    }

    fn write_encrypted(&self, settings: Appearance, previous: Option<&[u8]>) -> Result<(), String> {
        let bytes = encode(settings)?;
        let encrypted = self.vault.seal(&bytes, CONTEXT)?;
        if encrypted.len() > MAX_CIPHER_BYTES {
            return Err("L’apparence chiffrée dépasse 128 Kio.".into());
        }
        let parent = self.path.parent().expect("validated parent");
        directory(parent, true)?;
        validate_target(&self.path)?;
        let temporary = parent.join(format!(
            ".appearance-{}-{}.tmp",
            std::process::id(),
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file = create_private(&temporary)?;
        let result = (|| {
            file.write_all(&encrypted)
                .map_err(|_| "Écriture de l’apparence impossible.")?;
            file.sync_all()
                .map_err(|_| "Synchronisation de l’apparence impossible.")?;
            // Authenticate the staged v7 file before replacing a valid v3 file.
            let staged = read_limited(&temporary, MAX_CIPHER_BYTES)?
                .ok_or("L’apparence temporaire a disparu.")?;
            if staged != encrypted || decode(&self.vault.open(&staged, CONTEXT)?)? != settings {
                return Err("La vérification de l’apparence chiffrée a échoué.".into());
            }
            if read_limited(&self.path, MAX_CIPHER_BYTES)?.as_deref() != previous {
                return Err("L’apparence a changé dans une autre instance. Rechargez-la.".into());
            }
            validate_target(&self.path)?;
            fs::rename(&temporary, &self.path)
                .map_err(|_| "Remplacement atomique de l’apparence impossible.")?;
            sync_directory(parent)?;
            // Only remove legacy JSON if the exact verified file was installed.
            let installed = read_limited(&self.path, MAX_CIPHER_BYTES)?
                .ok_or("L’apparence chiffrée n’a pas été installée.")?;
            if installed != staged {
                return Err("La vérification de l’apparence chiffrée a échoué.".into());
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }

    fn remove_legacy(&self, expected: &[u8]) -> Result<(), String> {
        // Do not delete a clear file modified while its migration was running.
        if let Some(current) = read_limited(&self.legacy_path, MAX_BYTES)? {
            if current != expected {
                return Err(
                    "L’ancienne apparence a changé pendant sa migration ; elle est conservée."
                        .into(),
                );
            }
            validate_target(&self.legacy_path)?;
            fs::remove_file(&self.legacy_path)
                .map_err(|_| "Suppression de l’ancienne apparence impossible.")?;
            sync_directory(self.path.parent().expect("validated parent"))?;
        }
        Ok(())
    }
}

fn validate_path(path: &Path) -> Result<(), String> {
    if !path.is_absolute()
        || path.file_name().is_none()
        || path.parent().and_then(Path::file_name).is_none()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(
            "Le fichier d’apparence doit avoir un chemin absolu dans un dossier privé.".into(),
        );
    }
    Ok(())
}

fn read_limited(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, String> {
    let Some(mut file) = open_existing(path)? else {
        return Ok(None);
    };
    if file
        .metadata()
        .map_err(|_| "Impossible d’inspecter l’apparence.")?
        .len()
        > limit as u64
    {
        return Err("Le fichier d’apparence dépasse la limite autorisée.".into());
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| "Impossible de lire l’apparence locale.")?;
    if bytes.len() > limit {
        return Err("Le fichier d’apparence dépasse la limite autorisée.".into());
    }
    Ok(Some(bytes))
}

pub(super) fn discover_path() -> Result<PathBuf, String> {
    let directory = match std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .ok_or("HOME est absent ; indiquez un chemin d’apparence explicite.")?,
        )
        .join(".config"),
    };
    let path = directory.join("genez/appearance.xgen");
    validate_path(&path)?;
    Ok(path)
}

fn encode(settings: Appearance) -> Result<Vec<u8>, String> {
    let colors: serde_json::Map<String, serde_json::Value> = ColorRole::ALL
        .iter()
        .map(|role| {
            (
                role.key().into(),
                serde_json::Value::String(hex(role.get(settings.palette))),
            )
        })
        .collect();
    let mut bytes = serde_json::to_vec_pretty(
        &serde_json::json!({"version": 1, "colors": colors, "language": settings.language.code()}),
    )
    .map_err(|_| "Encodage de l’apparence impossible.")?;
    bytes.push(b'\n');
    if bytes.len() > MAX_BYTES {
        return Err("L’apparence dépasse 32 Kio.".into());
    }
    Ok(bytes)
}

fn decode(bytes: &[u8]) -> Result<Appearance, String> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|_| "Le fichier d’apparence contient un JSON invalide.")?;
    let object = value.as_object().ok_or("Format de l’apparence invalide.")?;
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "version" | "colors" | "language"))
    {
        return Err("Le fichier d’apparence contient des paramètres inconnus.".into());
    }
    if object.get("version").and_then(serde_json::Value::as_u64) != Some(1) {
        return Err("Version du fichier d’apparence non prise en charge.".into());
    }
    let entries = object
        .get("colors")
        .and_then(serde_json::Value::as_object)
        .ok_or("La palette locale est absente ou invalide.")?;
    let mut palette = Palette::default();
    for (key, value) in entries {
        let role = ColorRole::ALL
            .iter()
            .find(|role| role.key() == key)
            .ok_or("Le fichier d’apparence contient un rôle de couleur inconnu.")?;
        let value = value
            .as_str()
            .ok_or("Une couleur locale n’est pas au format HEX.")?;
        role.set(&mut palette, parse_hex(value)?);
    }
    palette.validate()?;
    let language = match object.get("language") {
        None => Language::default(),
        Some(value) => value
            .as_str()
            .and_then(Language::from_code)
            .ok_or("Langue d’interface invalide.")?,
    };
    Ok(Appearance { palette, language })
}

#[cfg(unix)]
fn directory(path: &Path, create: bool) -> Result<bool, String> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let mut current = PathBuf::new();
    for part in path.components() {
        current.push(part.as_os_str());
        let metadata = match fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && !create => {
                return Ok(false)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                match fs::DirBuilder::new().mode(0o700).create(&current) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(_) => {
                        return Err("Création du dossier privé d’apparence impossible.".into())
                    }
                }
                fs::symlink_metadata(&current)
                    .map_err(|_| "Inspection du dossier d’apparence impossible.")?
            }
            Err(_) => return Err("Inspection du dossier d’apparence impossible.".into()),
        };
        if !metadata.file_type().is_dir() {
            return Err("Le dossier d’apparence traverse un lien symbolique ou un fichier.".into());
        }
        if current == path && metadata.permissions().mode() & 0o077 != 0 {
            // Never chmod an arbitrary pre-existing parent such as HOME/tmp.
            return Err("Le dossier d’apparence doit être privé (permissions 0700).".into());
        }
    }
    Ok(true)
}
#[cfg(not(unix))]
fn directory(_: &Path, _: bool) -> Result<bool, String> {
    Err("Le stockage privé de l’apparence nécessite actuellement Unix.".into())
}

fn validate_target(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.file_type().is_file() => {
            Err("Le fichier d’apparence est symbolique ou non régulier.".into())
        }
        #[cfg(unix)]
        Ok(metadata) => {
            use std::os::unix::fs::MetadataExt;
            if metadata.nlink() != 1 {
                Err("Le fichier d’apparence possède un lien physique.".into())
            } else {
                Ok(())
            }
        }
        #[cfg(not(unix))]
        Ok(_) => Err("Le stockage privé de l’apparence nécessite actuellement Unix.".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err("Inspection du fichier d’apparence impossible.".into()),
    }
}

#[cfg(unix)]
fn open_existing(path: &Path) -> Result<Option<File>, String> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    let observed = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Inspection de l’apparence impossible.".into()),
    };
    validate_target(path)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC | nix::libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| "Ouverture privée de l’apparence impossible.")?;
    let metadata = file
        .metadata()
        .map_err(|_| "Inspection de l’apparence impossible.")?;
    if !metadata.file_type().is_file()
        || metadata.nlink() != 1
        || observed.ino() != metadata.ino()
        || observed.dev() != metadata.dev()
    {
        return Err("Le fichier d’apparence a changé pendant son ouverture.".into());
    }
    if metadata.permissions().mode() & 0o077 != 0 {
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|_| "Protection privée de l’apparence impossible.")?;
    }
    Ok(Some(file))
}
#[cfg(not(unix))]
fn open_existing(_: &Path) -> Result<Option<File>, String> {
    Err("Le stockage privé de l’apparence nécessite actuellement Unix.".into())
}

#[cfg(unix)]
fn create_private(path: &Path) -> Result<File, String> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC | nix::libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| "Création privée du fichier d’apparence impossible.".into())
}
#[cfg(not(unix))]
fn create_private(_: &Path) -> Result<File, String> {
    Err("Le stockage privé de l’apparence nécessite actuellement Unix.".into())
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_DIRECTORY | nix::libc::O_CLOEXEC)
        .open(path)
        .and_then(|file| file.sync_all())
        .map_err(|_| "Synchronisation du dossier d’apparence impossible.".into())
}
#[cfg(not(unix))]
fn sync_directory(_: &Path) -> Result<(), String> {
    Err("Le stockage privé de l’apparence nécessite actuellement Unix.".into())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, DirBuilderExt, PermissionsExt};

    struct TestDirectory(PathBuf);
    impl TestDirectory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "genez-appearance-{}-{}",
                std::process::id(),
                TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ));
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }
        fn store(&self) -> AppearanceStore {
            AppearanceStore::at(self.0.join("private/appearance.json")).unwrap()
        }
    }
    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn language_is_optional_for_existing_files_and_strict_when_present() {
        let legacy = decode(br#"{"version":1,"colors":{}}"#).unwrap();
        assert_eq!(legacy.language, Language::French);
        for bad in ["null", "true", "123", r#""en-US""#, r#""de""#] {
            let json = format!(r#"{{"version":1,"colors":{{}},"language":{bad}}}"#);
            assert!(decode(json.as_bytes()).is_err());
        }
    }

    #[test]
    fn previous_palettes_default_the_activity_foreground_independently_of_background() {
        let palette = decode(br##"{"version":1,"colors":{"background":"#FFFFFF"}}"##).unwrap();
        assert_eq!(palette.palette.background, eframe::egui::Color32::WHITE);
        assert_eq!(palette.palette.activity_text, super::super::BG);
    }

    #[test]
    fn construction_and_missing_load_do_not_write_and_atomic_palette_round_trips_privately() {
        let directory = TestDirectory::new();
        let store = directory.store();
        assert!(!store.path.parent().unwrap().exists());
        assert!(store.load().unwrap().is_none());
        assert!(!store.path.parent().unwrap().exists());
        let mut palette = Palette {
            background: eframe::egui::Color32::from_rgb(1, 2, 3),
            ..Default::default()
        };
        store
            .save(Appearance {
                palette,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            store.load().unwrap(),
            Some(Appearance {
                palette,
                ..Default::default()
            })
        );
        assert_eq!(
            fs::metadata(&store.path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(store.path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        palette.accent = eframe::egui::Color32::from_rgb(240, 230, 190);
        store
            .save(Appearance {
                palette,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            store.load().unwrap(),
            Some(Appearance {
                palette,
                ..Default::default()
            })
        );
        assert_eq!(
            fs::read_dir(store.path.parent().unwrap()).unwrap().count(),
            2 // The XGEN file and its isolated installation vault.
        );
        assert!(!store.legacy_path.exists());
        assert!(fs::read(&store.path).unwrap().starts_with(xgen::HEADER));
    }
    #[test]
    fn corrupt_oversized_and_symbolic_ciphertexts_are_rejected_without_overwriting_targets() {
        let directory = TestDirectory::new();
        let store = directory.store();
        store.save(Appearance::default()).unwrap();
        let original = fs::read(&store.path).unwrap();
        let mut altered = original.clone();
        let last = altered.len() - 1;
        altered[last] ^= 1;
        for bytes in [
            altered,
            original[..original.len() - 1].to_vec(),
            vec![b' '; MAX_CIPHER_BYTES + 1],
        ] {
            fs::write(&store.path, &bytes).unwrap();
            assert!(store.load().is_err());
            assert!(store.save(Appearance::default()).is_err());
            assert_eq!(fs::read(&store.path).unwrap(), bytes);
        }
        fs::remove_file(&store.path).unwrap();
        let target = directory.0.join("target");
        fs::write(&target, b"unchanged").unwrap();
        symlink(&target, &store.path).unwrap();
        assert!(store.load().is_err());
        assert!(store.save(Appearance::default()).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"unchanged");
    }

    #[test]
    fn xgen_v3_palette_migrates_once_only_after_authentication_and_validation() {
        // Synthetic installation key and ciphertext from the v3 browser.
        let original = include_bytes!("../tests/fixtures/appearance-v3.xgen");
        let directory = TestDirectory::new();
        let store = directory.store();
        super::directory(store.vault.root_path(), true).unwrap();
        fs::write(&store.path, original).unwrap();
        let key = store.vault.root_path().join("vault.key");
        assert!(store.load().is_err());
        assert!(!key.exists());
        assert_eq!(fs::read(&store.path).unwrap(), original);

        fs::write(&key, (1u8..=64).collect::<Vec<_>>()).unwrap();
        let mut bad = original.to_vec();
        *bad.last_mut().unwrap() ^= 1;
        fs::write(&store.path, &bad).unwrap();
        assert!(store.load().is_err());
        assert!(store.save(Appearance::default()).is_err());
        assert_eq!(fs::read(&store.path).unwrap(), bad);

        fs::write(&store.path, original).unwrap();
        let palette = store.load().unwrap().unwrap();
        assert_eq!(
            palette.palette.background,
            eframe::egui::Color32::from_rgb(1, 2, 3)
        );
        let upgraded = fs::read(&store.path).unwrap();
        assert!(upgraded.starts_with(xgen::HEADER));
        assert_eq!(directory.store().load().unwrap(), Some(palette));
        assert_eq!(fs::read(&store.path).unwrap(), upgraded);
        assert!(store.vault.open(original, CONTEXT).is_err());
    }

    #[test]
    fn valid_legacy_json_is_authenticated_before_removal_and_never_used_as_ciphertext_fallback() {
        let directory = TestDirectory::new();
        let store = directory.store();
        super::directory(store.path.parent().unwrap(), true).unwrap();
        let palette = Palette {
            background: eframe::egui::Color32::from_rgb(3, 12, 20),
            ..Default::default()
        };
        let legacy = encode(Appearance {
            palette,
            ..Default::default()
        })
        .unwrap();
        create_private(&store.legacy_path)
            .unwrap()
            .write_all(&legacy)
            .unwrap();
        assert_eq!(
            store.load().unwrap(),
            Some(Appearance {
                palette,
                ..Default::default()
            })
        );
        assert!(!store.legacy_path.exists());
        let encrypted = fs::read(&store.path).unwrap();
        assert!(encrypted.starts_with(xgen::HEADER));
        assert_eq!(
            decode(&store.vault.open(&encrypted, CONTEXT).unwrap())
                .unwrap()
                .palette,
            palette
        );
        let mut corrupted = encrypted;
        let last = corrupted.len() - 1;
        corrupted[last] ^= 1;
        fs::write(&store.path, &corrupted).unwrap();
        create_private(&store.legacy_path)
            .unwrap()
            .write_all(&legacy)
            .unwrap();
        assert!(store.load().is_err());
        assert!(store.save(Appearance::default()).is_err());
        assert_eq!(fs::read(&store.path).unwrap(), corrupted);
        assert_eq!(fs::read(&store.legacy_path).unwrap(), legacy);
    }

    #[test]
    fn invalid_legacy_json_stays_unchanged_without_creating_a_key_or_ciphertext() {
        let directory = TestDirectory::new();
        let store = directory.store();
        super::directory(store.path.parent().unwrap(), true).unwrap();
        for bytes in [
            b"{".to_vec(),
            b"{\"version\":2,\"colors\":{}}".to_vec(),
            b"{\"version\":1,\"colors\":{\"text\":\"#12345678\"}}".to_vec(),
            vec![b' '; MAX_BYTES + 1],
        ] {
            fs::write(&store.legacy_path, &bytes).unwrap();
            assert!(store.load().is_err());
            assert!(store.save(Appearance::default()).is_err());
            assert_eq!(fs::read(&store.legacy_path).unwrap(), bytes);
            assert!(!store.path.exists());
            assert!(!store.vault.root_path().exists());
        }
    }

    #[test]
    fn explicit_shared_vault_uses_the_supplied_installation_and_isolated_store_keys_do_not_cross() {
        let directory = TestDirectory::new();
        let shared_root = directory.0.join("shared-data");
        let vault = AppDataVault::for_test(shared_root.clone()).unwrap();
        let path = directory.0.join("private/appearance.json");
        let store = AppearanceStore::with_vault(path.clone(), vault.clone()).unwrap();
        store.save(Appearance::default()).unwrap();
        assert!(shared_root.join("vault.key").exists());
        assert!(!path.parent().unwrap().join(".appearance-vault").exists());
        assert_eq!(
            AppearanceStore::with_vault(path.clone(), vault)
                .unwrap()
                .load()
                .unwrap(),
            Some(Appearance::default())
        );
        assert!(AppearanceStore::at(path).unwrap().load().is_err());
        assert!(!store
            .path
            .parent()
            .unwrap()
            .join(".appearance-vault/vault.key")
            .exists());
        assert!(fs::read(&store.path).unwrap().starts_with(xgen::HEADER));
    }

    #[test]
    fn migration_without_the_existing_installation_key_preserves_its_json_source() {
        let directory = TestDirectory::new();
        let store = directory.store();
        super::directory(store.path.parent().unwrap(), true).unwrap();
        super::directory(store.vault.root_path(), true).unwrap();
        create_private(&store.vault.root_path().join("vault.info"))
            .unwrap()
            .write_all(b"GENEZ XGEN local vault v1\n")
            .unwrap();
        let legacy = encode(Appearance::default()).unwrap();
        create_private(&store.legacy_path)
            .unwrap()
            .write_all(&legacy)
            .unwrap();
        assert!(store.load().is_err());
        assert_eq!(fs::read(&store.legacy_path).unwrap(), legacy);
        assert!(!store.path.exists());
        assert!(!store.vault.root_path().join("vault.key").exists());
    }
    #[test]
    fn symbolic_directories_hardlinks_and_nonprivate_existing_parents_are_rejected() {
        let directory = TestDirectory::new();
        let target = directory.0.join("target");
        fs::DirBuilder::new().mode(0o700).create(&target).unwrap();
        symlink(&target, directory.0.join("private")).unwrap();
        assert!(directory.store().save(Appearance::default()).is_err());
        fs::remove_file(directory.0.join("private")).unwrap();
        let store = directory.store();
        store.save(Appearance::default()).unwrap();
        fs::hard_link(&store.path, directory.0.join("linked")).unwrap();
        assert!(store.load().is_err());
        assert!(store.save(Appearance::default()).is_err());
        fs::set_permissions(
            store.path.parent().unwrap(),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert!(store.save(Appearance::default()).is_err());
        assert_eq!(
            fs::metadata(store.path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
    }
}
