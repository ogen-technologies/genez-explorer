//! Inert, bounded initial inventory. No live DOM, page text or layout tree crosses IPC.
use crate::worker_launcher::{self, Role};
use genez_engine::{
    Document, Resource, StaticHtmlEngine, WebEngine, MAX_HTML_BYTES, MAX_METADATA, MAX_NODES,
    MAX_RESOURCES,
};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read, Write},
    thread,
    time::{Duration, Instant},
};
use url::Url;

const LIMIT: usize = 2 * 1024 * 1024;
const INVALID: &str = "Inventaire de page indisponible.";
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Inventory {
    title: String,
    nodes: usize,
    resources: Vec<Resource>,
    metadata: Vec<String>,
}
impl Inventory {
    fn checked(self) -> Result<Document, String> {
        if self.nodes > MAX_NODES
            || self.title.chars().count() > 256
            || self.title.chars().any(char::is_control)
            || self.resources.len() > MAX_RESOURCES
            || self.metadata.len() > MAX_METADATA
            || self
                .metadata
                .iter()
                .any(|k| k.len() > 256 || k.chars().any(char::is_control))
            || self
                .resources
                .iter()
                .any(|r| !genez_domain::interaction::web_link(&r.url))
        {
            return Err(INVALID.into());
        }
        Ok(Document {
            title: self.title,
            node_count: self.nodes,
            resources: self.resources,
            metadata: self
                .metadata
                .into_iter()
                .map(|name| (name, String::new()))
                .collect(),
            ..Document::default()
        })
    }
}
pub fn run() -> Result<(), String> {
    worker_launcher::bootstrap(Role::Inventory)?;
    #[cfg(target_os = "linux")]
    {
        use nix::sys::resource::{setrlimit, Resource};
        setrlimit(Resource::RLIMIT_CPU, 3, 3).map_err(|e| e.to_string())?;
        setrlimit(Resource::RLIMIT_AS, 512 << 20, 512 << 20).map_err(|e| e.to_string())?;
    }
    let mut origin = [0; 4];
    let mut input = io::stdin().lock();
    input.read_exact(&mut origin).map_err(|_| INVALID)?;
    let n = u32::from_be_bytes(origin) as usize;
    if n > 8192 {
        return Err(INVALID.into());
    }
    let mut url = vec![0; n];
    input.read_exact(&mut url).map_err(|_| INVALID)?;
    let url = Url::parse(std::str::from_utf8(&url).map_err(|_| INVALID)?).map_err(|_| INVALID)?;
    let mut html = String::new();
    input
        .take(MAX_HTML_BYTES as u64 + 1)
        .read_to_string(&mut html)
        .map_err(|_| INVALID)?;
    let doc = StaticHtmlEngine.interpret(&url, &html)?;
    let result = Inventory {
        title: doc
            .title
            .chars()
            .filter(|c| !c.is_control())
            .take(256)
            .collect(),
        nodes: doc.node_count,
        resources: doc
            .resources
            .into_iter()
            .filter(|r| genez_domain::interaction::web_link(&r.url))
            .collect(),
        metadata: doc
            .metadata
            .into_iter()
            .map(|(key, _)| key)
            .filter(|k| k.len() <= 256 && !k.chars().any(char::is_control))
            .collect(),
    };
    let bytes = serde_json::to_vec(&result).map_err(|_| INVALID)?;
    if bytes.len() > LIMIT {
        return Err(INVALID.into());
    }
    io::stdout().write_all(&bytes).map_err(|_| INVALID.into())
}
pub struct ProcessInventory;
impl WebEngine for ProcessInventory {
    fn interpret(&self, url: &Url, html: &str) -> Result<Document, String> {
        if url.as_str().len() > 8192 || html.len() > MAX_HTML_BYTES {
            return Err(INVALID.into());
        }
        let executable = std::env::current_exe().map_err(|_| INVALID)?;
        let mut child = worker_launcher::launch_host(&executable, Role::Inventory)
            .map_err(|e| e.to_string())?;
        let mut stdin = child.stdin.take().ok_or(INVALID)?;
        let stdout = child.stdout.take().ok_or(INVALID)?;
        let mut bytes = Vec::new();
        let result = thread::scope(|scope| {
            let write = scope.spawn(move || -> io::Result<()> {
                stdin.write_all(&(url.as_str().len() as u32).to_be_bytes())?;
                stdin.write_all(url.as_str().as_bytes())?;
                stdin.write_all(html.as_bytes())
            });
            let read = scope.spawn(|| stdout.take((LIMIT + 1) as u64).read_to_end(&mut bytes));
            let started = Instant::now();
            let success = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break status.success(),
                    Ok(None) if started.elapsed() < Duration::from_secs(5) => {
                        thread::sleep(Duration::from_millis(5))
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break false;
                    }
                }
            };
            success && read.join().is_ok_and(|r| r.is_ok()) && write.join().is_ok_and(|r| r.is_ok())
        });
        if !result || bytes.len() > LIMIT {
            return Err(INVALID.into());
        }
        serde_json::from_slice::<Inventory>(&bytes)
            .map_err(|_| INVALID)?
            .checked()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Inventory {
        Inventory {
            title: "Bounded".into(),
            nodes: 1,
            resources: vec![Resource {
                url: "https://site.test/a".into(),
                kind: genez_engine::ResourceKind::Image,
            }],
            metadata: vec!["description".into()],
        }
    }
    #[test]
    fn inert_inventory_rejects_unknown_fields_credentials_and_excess() {
        let doc = sample().checked().unwrap();
        assert_eq!(doc.metadata[0].1, "");
        let mut bad = sample();
        bad.nodes = MAX_NODES + 1;
        assert!(bad.checked().is_err());
        let mut bad = sample();
        bad.resources[0].url = "https://login:password@site.test/".into();
        assert!(bad.checked().is_err());
        let mut value = serde_json::to_value(sample()).unwrap();
        value["html"] = serde_json::json!("<p>unexpected");
        assert!(serde_json::from_value::<Inventory>(value).is_err());
    }
}
