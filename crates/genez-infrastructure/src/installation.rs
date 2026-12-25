//! A reset is committed by an authenticated request, never by a missing file.
//! Hold a shared lock for the entire GUI lifetime, including worker shutdown.
//! After exec, obtain exclusive ownership before starting *any* data service.
use crate::{
    private_storage::{
        atomic_write, private_directory, private_file, read_bytes, sync_directory, FileLock,
    },
    xgen::LocalCipher,
    AppDataVault,
};
use nix::fcntl::{Flock, FlockArg};
use std::{fs, path::Path};
const INTENT: &str = "reset.request";
const AAD: &[u8] = b"genez:installation-reset:v1";
const CONFIRM: &[u8] = b"reset local browser data";
const IO: &str = "Réinitialisation inachevée. Vérifiez les permissions et relancez Genez.";

pub struct Installation {
    _lease: Flock<fs::File>,
}

impl AppDataVault {
    pub(crate) fn request_reset_unlocked(&self) -> Result<(), String> {
        let cipher = LocalCipher::new(self.existing_key_unlocked(AAD)?.as_ref())?;
        atomic_write(&self.root_path().join(INTENT), &cipher.seal(CONFIRM, AAD)?)
    }
    pub fn reset_requested(&self) -> bool {
        self.root_path().join(INTENT).symlink_metadata().is_ok()
    }
    pub fn authenticated_reset(&self) -> Result<bool, String> {
        let _catalog = FileLock::acquire(&self.root_path().join("catalog.lock"), true)?;
        self.authenticated_reset_unlocked()
    }
    fn authenticated_reset_unlocked(&self) -> Result<bool, String> {
        let Some(bytes) = read_bytes(&self.root_path().join(INTENT), 65536)? else {
            return Ok(false);
        };
        let key = self.existing_key_unlocked(AAD)?;
        if LocalCipher::new(key.as_ref())?
            .open(&bytes, AAD)?
            .as_slice()
            != CONFIRM
        {
            return Err("Demande de réinitialisation invalide.".into());
        }
        Ok(true)
    }
}
impl Installation {
    pub fn enter(vault: &AppDataVault, appearance: &Path) -> Result<Self, String> {
        let root = vault.root_path();
        private_directory(root)?;
        loop {
            let file = private_file(&root.join("installation.lock"), true).map_err(|_| IO)?;
            if vault.reset_requested() {
                let _exclusive = Flock::lock(file, FlockArg::LockExclusive).map_err(|_| IO)?;
                let _catalog = FileLock::acquire(&root.join("catalog.lock"), true)?;
                if vault.reset_requested() {
                    let detached = vault.detached();
                    // A crash between removing the last key and the inert intent
                    // leaves nothing to authenticate. Never erase data in that case.
                    if root.join("vault.key").try_exists().map_err(|_| IO)? {
                        if !detached.authenticated_reset_unlocked()? {
                            return Err(IO.into());
                        }
                        purge(root, appearance)?;
                        if detached.retire_key().is_err() {
                            eprintln!("Genez a effacé les données mais le trousseau conserve une ancienne entrée.");
                        }
                    } else if ["profiles.xgen", "vault.info", "profiles.json"]
                        .iter()
                        .any(|name| root.join(name).symlink_metadata().is_ok())
                    {
                        return Err(IO.into());
                    }
                    unlink(&root.join(INTENT))?;
                    sync_directory(root)?;
                }
                continue;
            }
            let lease = Flock::lock(file, FlockArg::LockShared).map_err(|_| IO)?;
            if !vault.reset_requested() {
                if appearance
                    .try_exists()
                    .map_err(|_| "Apparence privée inaccessible.")?
                    && !root
                        .join("vault.key")
                        .try_exists()
                        .map_err(|_| "Coffre inaccessible.")?
                {
                    return Err("La palette chiffrée existe sans sa clé. Restaurez le coffre et le trousseau associés.".into());
                }
                return Ok(Self { _lease: lease });
            }
        }
    }
}
fn unlink(path: &Path) -> Result<(), String> {
    match private_file(path, false) {
        Ok(_) => fs::remove_file(path).map_err(|_| IO.into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(IO.into()),
    }
}
fn cleanup_temp(dir: &Path, appearance: bool) -> Result<(), String> {
    for item in fs::read_dir(dir).map_err(|_| IO)? {
        let item = item.map_err(|_| IO)?;
        let name = item.file_name();
        let name = name.to_string_lossy();
        let known = if appearance {
            name.strip_prefix(".appearance-")
                .and_then(|s| s.strip_suffix(".tmp"))
                .is_some_and(|s| s.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
        } else {
            name.strip_prefix(".tmp").is_some_and(|suffix| {
                suffix.len() == 6 && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
            })
        };
        if known {
            unlink(&item.path())?;
        }
    }
    sync_directory(dir)
}
fn empty_dir(path: &Path) -> Result<(), String> {
    match fs::remove_dir(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => Ok(()),
        Err(_) => Err(IO.into()),
    }
}
fn purge(root: &Path, appearance: &Path) -> Result<(), String> {
    if appearance.file_name().and_then(|s| s.to_str()) != Some("appearance.xgen") {
        return Err(IO.into());
    }
    let config = appearance.parent().ok_or(IO)?;
    if config.try_exists().map_err(|_| IO)? {
        private_directory(config)?;
        unlink(appearance)?;
        unlink(&appearance.with_extension("json"))?;
        cleanup_temp(config, true)?;
    }
    let profiles = root.join("profiles");
    if profiles.try_exists().map_err(|_| IO)? {
        private_directory(&profiles)?;
        for entry in fs::read_dir(&profiles).map_err(|_| IO)? {
            let entry = entry.map_err(|_| IO)?;
            if genez_application::profiles::ProfileId::parse(&entry.file_name().to_string_lossy())
                .is_err()
            {
                continue;
            }
            let dir = entry.path();
            private_directory(&dir)?;
            let _lease = FileLock::acquire(&dir.join("profile.lock"), false)?;
            for name in [
                "session.xgen",
                "session.json",
                "cookies.xgen",
                "favorites.xgen",
                "running.xgen",
                "profile.lock",
            ] {
                unlink(&dir.join(name))?;
            }
            cleanup_temp(&dir, false)?;
            empty_dir(&dir)?;
        }
        sync_directory(&profiles)?;
        empty_dir(&profiles)?;
    }
    for name in ["profiles.json", "profiles.xgen", "vault.info"] {
        unlink(&root.join(name))?;
    }
    cleanup_temp(root, false)?;
    unlink(&root.join("vault.key"))?;
    sync_directory(root)
}
