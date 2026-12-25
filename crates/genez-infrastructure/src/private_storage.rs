//! Shared Unix private-file rules and atomic, durable replacement.
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(crate) fn read_bytes(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, String> {
    let mut file = match private_file(path, false) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {
            return Err("Fichier privé inaccessible, non régulier ou lié symboliquement.".into())
        }
    };
    if file
        .metadata()
        .map_err(|_| "Métadonnées privées indisponibles.")?
        .len()
        > limit as u64
    {
        return Err("Fichier privé supérieur à la limite autorisée.".into());
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Lecture privée interrompue.")?;
    if bytes.len() > limit {
        return Err("Fichier privé supérieur à la limite autorisée.".into());
    }
    Ok(Some(bytes))
}

pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if fs::symlink_metadata(path).is_ok() {
        private_file(path, false).map_err(|_| "Destination privée non régulière ou liée.")?;
    }
    let directory = path.parent().ok_or("Répertoire privé absent.")?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)
        .map_err(|_| "Préparation de l’écriture privée impossible.")?;
    set_private_file(temporary.as_file())
        .map_err(|_| "Protection du fichier temporaire impossible.")?;
    temporary
        .write_all(bytes)
        .and_then(|()| temporary.as_file().sync_data())
        .map_err(|_| "Écriture privée interrompue.")?;
    temporary
        .persist(path)
        .map_err(|_| "Remplacement atomique du fichier privé impossible.")?;
    sync_directory(directory)
}

#[cfg(unix)]
pub(crate) fn private_directory(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component.as_os_str());
        match fs::symlink_metadata(&current) {
            Ok(metadata) if !metadata.file_type().is_dir() => {
                return Err("Un répertoire de profil est symbolique ou non régulier.".into())
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let result = fs::DirBuilder::new().mode(0o700).create(&current);
                if result.is_err()
                    && !fs::symlink_metadata(&current)
                        .is_ok_and(|metadata| metadata.file_type().is_dir())
                {
                    return Err("Impossible de créer le répertoire privé des profils.".into());
                }
            }
            Err(_) => return Err("Impossible d’inspecter le répertoire des profils.".into()),
        }
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|_| "Impossible de protéger le répertoire des profils.".into())
}
#[cfg(not(unix))]
pub(crate) fn private_directory(_: &Path) -> Result<(), String> {
    Err("Le stockage privé des profils nécessite actuellement un système Unix.".into())
}
pub(crate) fn private_file(path: &Path, create: bool) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(create)
        .create(create)
        .truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        options
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC | nix::libc::O_NONBLOCK);
        let file = options.open(path)?;
        let metadata = file.metadata()?;
        if !metadata.file_type().is_file() || metadata.nlink() > 1 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "nonregular or linked profile file",
            ));
        }
        set_private_file(&file)?;
        Ok(file)
    }
    #[cfg(not(unix))]
    {
        let _ = (path, options);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "profile file protection unavailable",
        ))
    }
}
pub(crate) fn set_private_file(file: &File) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "profile file protection unavailable",
        ))
    }
}
pub(crate) fn sync_directory(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_DIRECTORY | nix::libc::O_CLOEXEC)
            .open(path)
            .and_then(|file| file.sync_all())
            .map_err(|_| "Synchronisation du répertoire de profil impossible.".into())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Err("Synchronisation privée indisponible.".into())
    }
}
pub(crate) struct FileLock {
    #[cfg(unix)]
    _lock: nix::fcntl::Flock<File>,
}
impl FileLock {
    pub(crate) fn acquire(path: &Path, wait: bool) -> Result<Self, String> {
        #[cfg(unix)]
        {
            use nix::{
                errno::Errno,
                fcntl::{Flock, FlockArg},
            };
            let mut file = private_file(path, true)
                .map_err(|_| "Verrou de profil inaccessible ou lié symboliquement.")?;
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
                    Ok(lock) => return Ok(Self { _lock: lock }),
                    Err((returned, error)) if wait && matches!(error, Errno::EWOULDBLOCK | Errno::EINTR) && Instant::now() < deadline => {
                        file = returned;
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => return Err("Ce profil est déjà utilisé, ou son catalogue est occupé par une autre instance.".into()),
                }
            }
        }
        #[cfg(not(unix))]
        {
            let _ = (path, wait);
            Err("Les verrous de profils nécessitent actuellement un système Unix.".into())
        }
    }
}
