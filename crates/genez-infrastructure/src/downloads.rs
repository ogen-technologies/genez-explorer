//! User-initiated downloads. Workers never receive a filesystem path or a handle.
use crate::{routes::explicit_local, AppDataVault, HttpTransport};
use genez_domain::{
    interaction::web_link,
    security::{RequestKind, SecuritySettings},
};
use reqwest::{
    header::{
        ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_RANGE, ETAG, IF_RANGE, LOCATION, RANGE,
        USER_AGENT,
    },
    StatusCode,
};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use url::Url;

const LIMIT: u64 = 1024 * 1024 * 1024;
const IO: &str = "Écriture du fichier impossible.";
const CHANGED: &str = "Fichier modifié ou réponse de reprise invalide.";
const CANCELLED: &str = "Téléchargement annulé.";
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub bytes: u64,
    pub total: Option<u64>,
    pub bytes_per_second: u64,
    pub result: Option<Result<(), String>>,
}

pub struct Download {
    pub filename: String,
    state: Arc<Mutex<Progress>>,
}

impl Download {
    pub fn start(
        raw: &str,
        destination: &Path,
        settings: SecuritySettings,
    ) -> Result<Self, String> {
        crate::worker_launcher::require_navigation()?;
        settings.validate()?;
        if !web_link(raw) {
            return Err("Choisissez une adresse HTTP ou HTTPS valide.".into());
        }
        let source = Url::parse(raw).map_err(|_| "Adresse invalide.")?;
        let filename = destination
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| {
                !s.starts_with('.') && !s.chars().any(char::is_control) && destination.is_absolute()
            })
            .ok_or("Indiquez un chemin absolu et un nom de fichier visible.")?
            .to_owned();
        #[allow(deprecated)] // Rust 1.88 predates try_update.
        ACTIVE
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < 2).then_some(n + 1)
            })
            .map_err(|_| "Deux transferts sont déjà en cours.")?;
        let slot = Slot;
        let state = Arc::new(Mutex::new(Progress::default()));
        let progress = state.clone();
        let destination = destination.to_owned();
        std::thread::Builder::new()
            .name("genez-download".into())
            .spawn(move || {
                let _slot = slot;
                let result = transfer(source, destination, &settings, &progress);
                if let Ok(mut p) = progress.lock() {
                    if p.result.is_none() {
                        p.result = Some(result);
                    }
                }
            })
            .map_err(|_| "Transfert indisponible.")?;
        Ok(Self { filename, state })
    }
    pub fn progress(&self) -> Progress {
        self.state
            .lock()
            .map(|p| p.clone())
            .unwrap_or_else(|_| Progress {
                result: Some(Err(IO.into())),
                ..Default::default()
            })
    }
    pub fn cancel(&self) {
        if let Ok(mut p) = self.state.lock() {
            if p.result.is_none() {
                p.result = Some(Err(CANCELLED.into()));
            }
        }
    }
}
impl Drop for Download {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn strong_tag(tag: &str) -> bool {
    tag.len() >= 2
        && tag.len() <= 256
        && tag.starts_with('"')
        && tag.ends_with('"')
        && tag[1..tag.len() - 1]
            .bytes()
            .all(|b| (33..=126).contains(&b) && b != b'"')
}

fn transfer(
    source: Url,
    output: PathBuf,
    settings: &SecuritySettings,
    state: &Mutex<Progress>,
) -> Result<(), String> {
    let dir = output.parent().ok_or(IO)?.canonicalize().map_err(|_| IO)?;
    let vault = AppDataVault::discover()?;
    let root = vault.root_path();
    if dir.starts_with(root) || root.canonicalize().is_ok_and(|base| dir.starts_with(base)) {
        return Err("Choisissez un dossier en dehors des données de Genez.".into());
    }
    let output = dir.join(output.file_name().ok_or(IO)?);
    if output.symlink_metadata().is_ok() {
        return Err("Ce fichier existe déjà.".into());
    }
    let mut file = tempfile::Builder::new()
        .prefix(".genez-part-")
        .tempfile_in(dir)
        .map_err(|_| IO)?;
    let http = HttpTransport::file_client(settings)?;
    let policy = settings.compile()?;
    let local = source.host_str().is_some_and(explicit_local);
    let mut url = source.clone();
    let mut bytes = 0u64;
    let mut total = None;
    let mut etag = None::<String>;
    let mut retries = 0;
    let mut redirects = 0;
    let start = Instant::now();
    let mut buffer = vec![0u8; 64 * 1024];
    'requests: loop {
        crate::worker_launcher::require_navigation()?;
        if state.lock().map_err(|_| IO)?.result.is_some() {
            return Err(CANCELLED.into());
        }
        let decision = policy.evaluate(&source, &url, RequestKind::Document);
        if !decision.allowed {
            return Err(decision.reason);
        }
        if !web_link(url.as_str()) || (!local && url.host_str().is_some_and(explicit_local)) {
            return Err("Redirection locale ou adresse interdite.".into());
        }
        let mut req = http
            .get(url.clone())
            .header(USER_AGENT, &settings.user_agent)
            .header(ACCEPT_ENCODING, "identity")
            .timeout(Duration::from_secs(60));
        if bytes != 0 {
            req = req
                .header(RANGE, format!("bytes={bytes}-"))
                .header(IF_RANGE, etag.as_deref().ok_or(CHANGED)?);
        }
        let mut response = req.send().map_err(|_| "La connexion a échoué.")?;
        if bytes == 0 && matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            redirects += 1;
            if redirects > 5 {
                return Err("Trop de redirections.".into());
            }
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .filter(|s| s.len() <= 8192)
                .ok_or("Redirection invalide.")?;
            let next = url
                .join(location)
                .map_err(|_| "Adresse de redirection invalide.")?;
            if url.scheme() == "https" && next.scheme() != "https" {
                return Err("Redirection non sécurisée.".into());
            }
            url = next;
            continue;
        }
        let tag = response
            .headers()
            .get(ETAG)
            .and_then(|s| s.to_str().ok())
            .filter(|s| strong_tag(s));
        if response
            .headers()
            .get(CONTENT_ENCODING)
            .is_some_and(|s| s != "identity")
        {
            return Err(CHANGED.into());
        }
        if bytes == 0 {
            if response.status() != StatusCode::OK {
                return Err(format!("Réponse HTTP {}.", response.status().as_u16()));
            }
            total = response.content_length();
            etag = tag.map(str::to_owned);
            if total.is_some_and(|n| n > LIMIT) {
                return Err("Taille supérieure à 1 Gio.".into());
            }
        } else {
            let size = total.ok_or(CHANGED)?;
            let expected = format!("bytes {bytes}-{}/{size}", size - 1);
            if response.status() != StatusCode::PARTIAL_CONTENT
                || tag != etag.as_deref()
                || response
                    .headers()
                    .get(CONTENT_RANGE)
                    .and_then(|s| s.to_str().ok())
                    != Some(expected.as_str())
                || response.content_length() != Some(size - bytes)
            {
                return Err(CHANGED.into());
            }
        }
        loop {
            crate::worker_launcher::require_navigation()?;
            if state.lock().map_err(|_| IO)?.result.is_some() {
                return Err(CANCELLED.into());
            }
            let count = match response.read(&mut buffer) {
                Ok(0) if total.is_none_or(|n| n == bytes) => break 'requests,
                Ok(n) if n > 0 => n,
                _ if retries < 2
                    && bytes > 0
                    && etag.is_some()
                    && total.is_some_and(|n| bytes < n) =>
                {
                    retries += 1;
                    continue 'requests;
                }
                _ => return Err("Transfert incomplet.".into()),
            };
            bytes += count as u64;
            if bytes > LIMIT || total.is_some_and(|size| bytes > size) {
                return Err("Taille du fichier excessive.".into());
            }
            file.write_all(&buffer[..count]).map_err(|_| IO)?;
            let mut p = state.lock().map_err(|_| IO)?;
            p.bytes = bytes;
            p.total = total;
            p.bytes_per_second = (bytes as f64 / start.elapsed().as_secs_f64().max(0.1)) as u64;
        }
    }
    file.as_file().sync_all().map_err(|_| IO)?;
    // Serialise cancellation with the single, non-overwriting publication.
    let mut p = state.lock().map_err(|_| IO)?;
    if p.result.is_some() {
        return Err(CANCELLED.into());
    }
    crate::worker_launcher::require_navigation()?;
    file.persist_noclobber(output)
        .map_err(|_| "Impossible de créer le fichier sans écrasement.")?;
    p.result = Some(Ok(()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn download_rejects_bad_names_and_weak_validators() {
        assert!(!strong_tag("W/\"v1\""));
        assert!(strong_tag("\"v1\""));
        for (src, path) in [
            ("file:///data", "/tmp/demo"),
            ("https://site.test", "relative"),
            ("https://site.test", "/tmp/.hidden"),
        ] {
            assert!(Download::start(src, Path::new(path), Default::default()).is_err());
        }
    }
    #[test]
    #[ignore = "requires local TCP sockets"]
    fn download_resumes_only_matching_entity_and_never_replaces() {
        use std::{io::BufRead, net::TcpListener};
        for version in ["v1", "v2"] {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = Url::parse(&format!("http://{}/file", server.local_addr().unwrap())).unwrap();
            let worker = std::thread::spawn(move || {
                for part in 0..2 {
                    let (mut client, _) = server.accept().unwrap();
                    let headers = std::io::BufReader::new(&client)
                        .lines()
                        .map_while(Result::ok)
                        .take_while(|line| !line.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n")
                        .to_lowercase();
                    assert!(!headers.contains("cookie:"));
                    if part == 0 {
                        write!(client,"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nETag: \"v1\"\r\nConnection: close\r\n\r\nabc").unwrap();
                    } else {
                        assert!(
                            headers.contains("range: bytes=3-")
                                && headers.contains("if-range: \"v1\"")
                        );
                        write!(client,"HTTP/1.1 206 Partial Content\r\nContent-Length: 3\r\nContent-Range: bytes 3-5/6\r\nETag: \"{version}\"\r\nConnection: close\r\n\r\ndef").unwrap();
                    }
                }
            });
            let dir = tempfile::tempdir().unwrap();
            let output = dir.path().join("demo");
            let result = transfer(
                url.clone(),
                output.clone(),
                &Default::default(),
                &Mutex::default(),
            );
            if version == "v1" {
                assert!(result.is_ok(), "{result:?}");
                assert_eq!(std::fs::read(&output).unwrap(), b"abcdef");
                assert!(
                    transfer(url, output.clone(), &Default::default(), &Mutex::default()).is_err()
                );
                assert_eq!(std::fs::read(output).unwrap(), b"abcdef");
            } else {
                assert!(result.is_err());
                assert_eq!(dir.path().read_dir().unwrap().count(), 0);
            }
            worker.join().unwrap();
        }
    }
}
