use genez_application::{ScriptPort, SessionKey};
use genez_script::{PageWorkerRequest, ScriptInput, ScriptOutput};
use std::{
    io::{Read, Write},
    path::PathBuf,
    process::Child,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const PROTOCOL_LIMIT: usize = 2 * 1024 * 1024;
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(3);

/// The current executable dispatches `--script-worker` before starting its GUI/CLI.
/// No JavaScript heap or interpreter lives in the privileged browser process.
pub struct ProcessScriptRuntime {
    executable: PathBuf,
    sessions: crate::sessions::SessionPool,
}

impl ProcessScriptRuntime {
    pub fn new() -> Result<Self, String> {
        let executable = std::env::current_exe()
            .map_err(|_| "Chemin du worker JavaScript indisponible.".to_owned())?;
        Self::with_executable(executable)
    }

    pub fn with_executable(executable: PathBuf) -> Result<Self, String> {
        let sessions = crate::sessions::SessionPool::new(executable.clone())?;
        Ok(Self {
            executable,
            sessions,
        })
    }

    /// Number of reserved worker processes; this value never exceeds 24.
    pub fn active_sessions(&self) -> usize {
        self.sessions.active()
    }
}

struct KillOnDrop(Child);
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl ScriptPort for ProcessScriptRuntime {
    fn supports_sessions(&self) -> bool {
        true
    }
    fn open_session(
        &self,
        key: SessionKey,
        input: &ScriptInput,
        cancelled: &AtomicBool,
    ) -> Result<ScriptOutput, String> {
        self.sessions.request(
            key,
            PageWorkerRequest::Open {
                input: input.clone(),
            },
            cancelled,
        )
    }
    fn dispatch_session(
        &self,
        key: SessionKey,
        selector: &str,
        event_type: &str,
        cancelled: &AtomicBool,
    ) -> Result<ScriptOutput, String> {
        self.sessions.request(
            key,
            PageWorkerRequest::Dispatch {
                selector: selector.into(),
                event_type: event_type.into(),
            },
            cancelled,
        )
    }
    fn resize_session(
        &self,
        key: SessionKey,
        width: f32,
        height: f32,
        cancelled: &AtomicBool,
    ) -> Result<ScriptOutput, String> {
        self.sessions
            .request(key, PageWorkerRequest::Resize { width, height }, cancelled)
    }
    fn close_session(&self, key: SessionKey) {
        self.sessions.close(key);
    }
    fn close_tab(&self, tab: u64) {
        self.sessions.close_tab(tab);
    }

    fn execute(&self, input: &ScriptInput, cancelled: &AtomicBool) -> Result<ScriptOutput, String> {
        let encoded = serde_json::to_vec(input)
            .map_err(|_| "Document JavaScript non sérialisable.".to_string())?;
        if encoded.len() > PROTOCOL_LIMIT {
            return Err("Entrée du moteur JavaScript supérieure à 2 Mio.".into());
        }
        if cancelled.load(Ordering::Acquire) {
            return Err("JavaScript arrêté.".into());
        }
        let child =
            crate::worker_launcher::launch_host(&self.executable, genez_worker::Role::Script)
                .map_err(|_| "Impossible de démarrer le processus JavaScript.".to_string())?;
        let mut child = KillOnDrop(child);
        let Some(mut stdin) = child.0.stdin.take() else {
            return Err("Entrée du worker absente.".into());
        };
        let Some(stdout) = child.0.stdout.take() else {
            return Err("Sortie du worker absente.".into());
        };
        // Both pipes are drained concurrently. A malformed worker cannot grow browser memory.
        let reader = thread::spawn(move || {
            let mut output = Vec::new();
            stdout
                .take((PROTOCOL_LIMIT + 1) as u64)
                .read_to_end(&mut output)
                .map(|_| output)
        });
        let writer = thread::spawn(move || {
            let result = stdin.write_all(&encoded);
            drop(stdin);
            result
        });
        let started = Instant::now();
        loop {
            if cancelled.load(Ordering::Acquire) {
                return Err("JavaScript arrêté.".into());
            }
            if started.elapsed() > SCRIPT_TIMEOUT {
                return Err("JavaScript interrompu après 3 secondes.".into());
            }
            if let Some(status) = child
                .0
                .try_wait()
                .map_err(|_| "État du worker inaccessible.".to_string())?
            {
                let _ = writer.join();
                let output = reader
                    .join()
                    .map_err(|_| "Lecture du worker interrompue.".to_string())?
                    .map_err(|_| "Protocole JavaScript interrompu.".to_string())?;
                if !status.success() {
                    return Err("Worker JavaScript arrêté (erreur ou limite de ressources).".into());
                }
                if output.len() > PROTOCOL_LIMIT {
                    return Err("Sortie du worker supérieure à 2 Mio.".into());
                }
                return serde_json::from_slice(&output)
                    .map_err(|_| "Réponse du moteur JavaScript invalide.".into());
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}
