//! Secret Service adapter. Only an opaque random installation ID is public.
//! The fixed-size wrapping key travels over private pipes, never argv or logs.
use crate::xgen::{SecretKey, KEY_BYTES};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{
    io::{Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

pub(crate) const UNAVAILABLE: &str = "Trousseau indisponible. Déverrouillez le trousseau de session et vérifiez libsecret-tools. Si l’entrée a disparu, restaurez le trousseau associé.";
pub(crate) trait Keyring: Send + Sync {
    fn store(&self, id: &str, key: &SecretKey) -> Result<(), String>;
    fn lookup(&self, id: &str) -> Result<SecretKey, String>;
    fn clear(&self, id: &str) -> Result<(), String>;
}

pub(crate) struct SecretTool(pub PathBuf);

impl SecretTool {
    fn run(
        &self,
        action: &str,
        id: &str,
        input: Option<&SecretKey>,
    ) -> Result<Zeroizing<Vec<u8>>, String> {
        let mut command = Command::new(&self.0);
        command.arg(action);
        if input.is_some() {
            command.arg("--label=Genez Explorer - coffre local");
        }
        let mut child = command
            .args(["application", "genez-explorer", "vault-id", id])
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(if action == "lookup" {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| UNAVAILABLE)?;
        // 88 base64 bytes fit in a pipe. Bound both the response and the
        // time a cancelled desktop prompt can keep the worker unavailable.
        let start = Instant::now();
        let result = (|| {
            if let Some(key) = input {
                let encoded = Zeroizing::new(STANDARD.encode(key.as_ref()));
                child
                    .stdin
                    .take()
                    .ok_or(UNAVAILABLE)?
                    .write_all(encoded.as_bytes())
                    .map_err(|_| UNAVAILABLE)?;
            }
            loop {
                match child.try_wait() {
                    Ok(Some(status)) if status.success() => break,
                    Ok(None) if start.elapsed() < Duration::from_secs(60) => {
                        std::thread::sleep(Duration::from_millis(10))
                    }
                    _ => return Err(UNAVAILABLE.to_owned()),
                }
            }
            let mut output = Zeroizing::new(Vec::with_capacity(89));
            if let Some(pipe) = child.stdout.take() {
                pipe.take(89)
                    .read_to_end(&mut output)
                    .map_err(|_| UNAVAILABLE)?;
            }
            Ok(output)
        })();
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    }
}
impl Keyring for SecretTool {
    fn store(&self, id: &str, key: &SecretKey) -> Result<(), String> {
        self.run("store", id, Some(key)).map(drop)
    }
    fn lookup(&self, id: &str) -> Result<SecretKey, String> {
        let encoded = self.run("lookup", id, None)?;
        let mut key = Zeroizing::new([0; KEY_BYTES]);
        if encoded.len() != 88 || STANDARD.decode_slice(&encoded, &mut key[..]) != Ok(KEY_BYTES) {
            return Err(UNAVAILABLE.into());
        }
        Ok(key)
    }
    fn clear(&self, id: &str) -> Result<(), String> {
        self.run("clear", id, None).map(drop)
    }
}

#[cfg(any(test, feature = "test-keyring"))]
#[derive(Default)]
pub(crate) struct MemoryKeyring(pub std::sync::Mutex<std::collections::HashMap<String, SecretKey>>);
#[cfg(any(test, feature = "test-keyring"))]
impl Keyring for MemoryKeyring {
    fn store(&self, id: &str, key: &SecretKey) -> Result<(), String> {
        self.0.lock().unwrap().insert(id.into(), key.clone());
        Ok(())
    }
    fn lookup(&self, id: &str) -> Result<SecretKey, String> {
        self.0
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| UNAVAILABLE.to_owned())
    }
    fn clear(&self, id: &str) -> Result<(), String> {
        self.0.lock().unwrap().remove(id);
        Ok(())
    }
}
