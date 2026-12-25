//! A bounded actor pool for isolated, persistent page processes. Lifecycle
//! controls use a separate channel so closing a tab never waits on page I/O.

use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::Child,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender, SyncSender, TryRecvError},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

use genez_application::SessionKey;
use genez_script::{PageWorkerRequest, PageWorkerResponse, ScriptOutput};

const PROTOCOL_LIMIT: usize = 2 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_SESSIONS: usize = 24;
const SESSION_QUEUE: usize = 8;

type Reply = Result<ScriptOutput, String>;

struct Request {
    bytes: Vec<u8>,
    open: bool,
    cancelled: Arc<AtomicBool>,
    reply: SyncSender<Reply>,
}

struct Submit {
    key: SessionKey,
    open: bool,
    request: Request,
}
enum Control {
    Close(SessionKey),
    CloseTab(u64),
    Shutdown,
}

struct Actor {
    queue: SyncSender<Request>,
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
}

pub(crate) struct SessionPool {
    commands: SyncSender<Submit>,
    controls: Sender<Control>,
    shutdown: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
}

impl SessionPool {
    pub fn new(executable: PathBuf) -> Result<Self, String> {
        let (commands, requests) = mpsc::sync_channel(64);
        let (controls, lifecycle) = mpsc::channel();
        let shutdown = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicUsize::new(0));
        let manager_shutdown = shutdown.clone();
        let manager_active = active.clone();
        thread::Builder::new()
            .name("genez-page-pool".into())
            .spawn(move || {
                manage(
                    executable,
                    requests,
                    lifecycle,
                    manager_shutdown,
                    manager_active,
                )
            })
            .map_err(|error| format!("Page pool unavailable: {error}"))?;
        Ok(Self {
            commands,
            controls,
            shutdown,
            active,
        })
    }

    pub fn request(
        &self,
        key: SessionKey,
        request: PageWorkerRequest,
        cancelled: &AtomicBool,
    ) -> Reply {
        if cancelled.load(Ordering::Acquire) || self.shutdown.load(Ordering::Acquire) {
            return Err("JavaScript arrêté.".into());
        }
        let open = matches!(request, PageWorkerRequest::Open { .. });
        let bytes = serde_json::to_vec(&request).map_err(|error| error.to_string())?;
        if bytes.len() > PROTOCOL_LIMIT {
            return Err("Entrée JavaScript supérieure à 2 Mio.".into());
        }
        let (reply, response) = mpsc::sync_channel(1);
        let own_cancelled = Arc::new(AtomicBool::new(false));
        self.commands
            .try_send(Submit {
                key,
                open,
                request: Request {
                    bytes,
                    open,
                    cancelled: own_cancelled.clone(),
                    reply,
                },
            })
            .map_err(|_| "File du pool JavaScript saturée ou fermée.".to_owned())?;
        let started = Instant::now();
        loop {
            if cancelled.load(Ordering::Acquire) || self.shutdown.load(Ordering::Acquire) {
                own_cancelled.store(true, Ordering::Release);
                self.close(key);
                return Err("JavaScript arrêté.".into());
            }
            if started.elapsed() > REQUEST_TIMEOUT {
                own_cancelled.store(true, Ordering::Release);
                self.close(key);
                return Err("JavaScript interrompu après 3 secondes.".into());
            }
            match response.recv_timeout(Duration::from_millis(5)) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("Session JavaScript terminée.".into())
                }
            }
        }
    }

    pub fn close(&self, key: SessionKey) {
        let _ = self.controls.send(Control::Close(key));
    }
    pub fn close_tab(&self, tab: u64) {
        let _ = self.controls.send(Control::CloseTab(tab));
    }
    pub fn active(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }
}

impl Drop for SessionPool {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        let _ = self.controls.send(Control::Shutdown);
    }
}

fn manage(
    executable: PathBuf,
    requests: Receiver<Submit>,
    lifecycle: Receiver<Control>,
    shutdown: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
) {
    let mut actors: HashMap<SessionKey, Actor> = HashMap::new();
    // Generations are browser authority. Closing a generation remains effective
    // when an older navigation submits its open after the close notification.
    let mut latest: HashMap<u64, u64> = HashMap::new();
    let mut closed: HashMap<u64, u64> = HashMap::new();
    while !shutdown.load(Ordering::Acquire) {
        apply_controls(&lifecycle, &mut actors, &mut closed, &shutdown);
        if shutdown.load(Ordering::Acquire) {
            break;
        }
        actors.retain(|_, actor| !actor.done.load(Ordering::Acquire));
        let submit = match requests.recv_timeout(Duration::from_millis(2)) {
            Ok(submit) => submit,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        // A close published before this submission must win even if the
        // manager was already waiting in the separate request channel.
        apply_controls(&lifecycle, &mut actors, &mut closed, &shutdown);
        if shutdown.load(Ordering::Acquire) {
            break;
        }
        if submit.request.cancelled.load(Ordering::Acquire) {
            let _ = submit.request.reply.send(Err("JavaScript arrêté.".into()));
            continue;
        }
        if submit.open {
            if closed
                .get(&submit.key.tab)
                .is_some_and(|generation| submit.key.generation <= *generation)
                || latest
                    .get(&submit.key.tab)
                    .is_some_and(|generation| submit.key.generation < *generation)
            {
                let _ = submit
                    .request
                    .reply
                    .send(Err("Génération JavaScript périmée ou fermée.".into()));
                continue;
            }
            if actors
                .keys()
                .any(|key| key.tab == submit.key.tab && key.generation > submit.key.generation)
            {
                let _ = submit
                    .request
                    .reply
                    .send(Err("Génération JavaScript périmée.".into()));
                continue;
            }
            actors.retain(|key, actor| {
                if key.tab == submit.key.tab {
                    actor.stop.store(true, Ordering::Release);
                    false
                } else {
                    true
                }
            });
            if actors.len() >= MAX_SESSIONS {
                let _ = submit
                    .request
                    .reply
                    .send(Err("Limite de 24 pages JavaScript atteinte.".into()));
                continue;
            }
            match spawn_actor(executable.clone(), shutdown.clone(), active.clone()) {
                Ok(actor) => {
                    latest.insert(submit.key.tab, submit.key.generation);
                    actors.insert(submit.key, actor);
                }
                Err(error) => {
                    let _ = submit.request.reply.send(Err(error));
                    continue;
                }
            }
        }
        match actors.get(&submit.key) {
            Some(actor) if !actor.stop.load(Ordering::Acquire) => {
                if let Err(error) = actor.queue.try_send(submit.request) {
                    let request = match error {
                        mpsc::TrySendError::Full(request)
                        | mpsc::TrySendError::Disconnected(request) => request,
                    };
                    let _ = request
                        .reply
                        .send(Err("File de la page JavaScript saturée ou fermée.".into()));
                }
            }
            _ => {
                let _ = submit
                    .request
                    .reply
                    .send(Err("Aucune session JavaScript pour cette page.".into()));
            }
        }
    }
    for actor in actors.values() {
        actor.stop.store(true, Ordering::Release);
    }
}

fn apply_controls(
    lifecycle: &Receiver<Control>,
    actors: &mut HashMap<SessionKey, Actor>,
    closed: &mut HashMap<u64, u64>,
    shutdown: &AtomicBool,
) {
    while let Ok(control) = lifecycle.try_recv() {
        match control {
            Control::Close(key) => {
                closed
                    .entry(key.tab)
                    .and_modify(|generation| *generation = (*generation).max(key.generation))
                    .or_insert(key.generation);
                if let Some(actor) = actors.remove(&key) {
                    actor.stop.store(true, Ordering::Release);
                }
            }
            Control::CloseTab(tab) => {
                closed.insert(tab, u64::MAX);
                actors.retain(|key, actor| {
                    if key.tab == tab {
                        actor.stop.store(true, Ordering::Release);
                        false
                    } else {
                        true
                    }
                });
            }
            Control::Shutdown => {
                shutdown.store(true, Ordering::Release);
                break;
            }
        }
    }
}

fn spawn_actor(
    executable: PathBuf,
    shutdown: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
) -> Result<Actor, String> {
    let (queue, requests) = mpsc::sync_channel(SESSION_QUEUE);
    let stop = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let actor_stop = stop.clone();
    let actor_done = done.clone();
    thread::Builder::new()
        .name("genez-page-session".into())
        .spawn(move || {
            actor_loop(executable, requests, &actor_stop, &shutdown, &active);
            actor_done.store(true, Ordering::Release);
        })
        .map_err(|error| format!("Page actor unavailable: {error}"))?;
    Ok(Actor { queue, stop, done })
}

struct Permit<'a>(&'a AtomicUsize);
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}
struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn actor_loop(
    executable: PathBuf,
    requests: Receiver<Request>,
    stop: &AtomicBool,
    shutdown: &AtomicBool,
    active: &AtomicUsize,
) {
    let first = match requests.recv() {
        Ok(request) => request,
        Err(_) => return,
    };
    let acquiring = Instant::now();
    loop {
        if stop.load(Ordering::Acquire)
            || shutdown.load(Ordering::Acquire)
            || first.cancelled.load(Ordering::Acquire)
        {
            let _ = first.reply.send(Err("JavaScript arrêté.".into()));
            return;
        }
        let count = active.load(Ordering::Acquire);
        if count < MAX_SESSIONS
            && active
                .compare_exchange_weak(count, count + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            break;
        }
        if acquiring.elapsed() > REQUEST_TIMEOUT {
            let _ = first
                .reply
                .send(Err("Capacité JavaScript indisponible.".into()));
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let _permit = Permit(active);
    let child = match crate::worker_launcher::launch_host(&executable, genez_worker::Role::Page) {
        Ok(child) => child,
        Err(_) => {
            let _ = first
                .reply
                .send(Err("Impossible de démarrer le processus JavaScript.".into()));
            return;
        }
    };
    let mut child = ChildGuard(child);
    let Some(mut stdin) = child.0.stdin.take() else {
        let _ = first.reply.send(Err("Entrée du worker absente.".into()));
        return;
    };
    let Some(stdout) = child.0.stdout.take() else {
        let _ = first.reply.send(Err("Sortie du worker absente.".into()));
        return;
    };
    let (writes, writer_input) = mpsc::sync_channel::<Vec<u8>>(1);
    let write_failed = Arc::new(AtomicBool::new(false));
    let writer_failed = write_failed.clone();
    let writer = thread::Builder::new()
        .name("genez-page-write".into())
        .spawn(move || {
            while let Ok(bytes) = writer_input.recv() {
                if stdin
                    .write_all(&bytes)
                    .and_then(|()| stdin.write_all(b"\n"))
                    .and_then(|()| stdin.flush())
                    .is_err()
                {
                    writer_failed.store(true, Ordering::Release);
                    break;
                }
            }
        });
    if writer.is_err() {
        let _ = first
            .reply
            .send(Err("Écriture du worker indisponible.".into()));
        return;
    }
    let (responses, reads) = mpsc::sync_channel(1);
    let reader = thread::Builder::new()
        .name("genez-page-read".into())
        .spawn(move || {
            let mut stdout = BufReader::new(stdout);
            loop {
                let mut bytes = Vec::new();
                let result = stdout
                    .by_ref()
                    .take(PROTOCOL_LIMIT as u64 + 2)
                    .read_until(b'\n', &mut bytes);
                let result = match result {
                    Ok(0) => Err("Processus JavaScript terminé.".into()),
                    Ok(_) if bytes.len() > PROTOCOL_LIMIT + 1 || bytes.last() != Some(&b'\n') => {
                        Err("Trame du worker invalide ou supérieure à 2 Mio.".into())
                    }
                    Ok(_) => serde_json::from_slice::<PageWorkerResponse>(&bytes)
                        .map_err(|_| "Réponse du worker invalide.".to_owned()),
                    Err(_) => Err("Lecture du worker interrompue.".into()),
                };
                let failed = result.is_err();
                if responses.send(result).is_err() || failed {
                    break;
                }
            }
        });
    if reader.is_err() {
        let _ = first
            .reply
            .send(Err("Lecture du worker indisponible.".into()));
        return;
    }
    let mut pending = Some(first);
    loop {
        if stop.load(Ordering::Acquire) || shutdown.load(Ordering::Acquire) {
            break;
        }
        let request = match pending.take() {
            Some(request) => request,
            None => match requests.recv_timeout(Duration::from_millis(10)) {
                Ok(request) => request,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if child.0.try_wait().ok().flatten().is_some() {
                        break;
                    }
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            },
        };
        if request.cancelled.load(Ordering::Acquire) {
            let _ = request.reply.send(Err("JavaScript arrêté.".into()));
            break;
        }
        if writes.try_send(request.bytes).is_err() {
            let _ = request
                .reply
                .send(Err("Écriture du worker interrompue.".into()));
            break;
        }
        let started = Instant::now();
        let (reply, fatal) = loop {
            if stop.load(Ordering::Acquire)
                || shutdown.load(Ordering::Acquire)
                || request.cancelled.load(Ordering::Acquire)
            {
                break (Err("JavaScript arrêté.".into()), true);
            }
            if started.elapsed() > REQUEST_TIMEOUT {
                break (Err("JavaScript interrompu après 3 secondes.".into()), true);
            }
            if write_failed.load(Ordering::Acquire) {
                break (Err("Écriture du worker interrompue.".into()), true);
            }
            match reads.try_recv() {
                Ok(Ok(response)) => {
                    if response.closed {
                        break (Err("Session JavaScript fermée par le worker.".into()), true);
                    }
                    match (response.output, response.error) {
                        (Some(output), None) => {
                            let result = validate_output(output);
                            let fatal = result.is_err();
                            break (result, fatal);
                        }
                        (None, Some(error)) => break (Err(error), request.open),
                        _ => break (Err("Réponse ambiguë du worker JavaScript.".into()), true),
                    }
                }
                Ok(Err(error)) => break (Err(error), true),
                Err(TryRecvError::Disconnected) => {
                    break (Err("Lecture du worker terminée.".into()), true)
                }
                Err(TryRecvError::Empty) => {}
            }
            if child.0.try_wait().ok().flatten().is_some() {
                // A fully written response may reach the reader one tick after
                // process exit; allow it to be consumed before declaring EOF.
                match reads.recv_timeout(Duration::from_millis(10)) {
                    Ok(Ok(response)) if response.error.is_none() && !response.closed => {
                        break (
                            response
                                .output
                                .ok_or_else(|| "Sortie du worker absente.".into())
                                .and_then(validate_output),
                            true,
                        )
                    }
                    _ => {
                        break (
                            Err("Worker JavaScript arrêté (erreur ou limite de ressources).".into()),
                            true,
                        )
                    }
                }
            }
            thread::sleep(Duration::from_millis(2));
        };
        let _ = request.reply.send(reply);
        if fatal {
            break;
        }
    }
    // Kill first to unblock either pipe, then drop the bounded channels. No
    // privileged UI thread joins or waits for these I/O threads.
    let _ = child.0.kill();
    drop(writes);
    drop(reads);
}

fn validate_output(output: ScriptOutput) -> Reply {
    let dom = output
        .dom
        .as_ref()
        .ok_or("Snapshot canonique absent du worker.")?;
    dom.validate()
        .map_err(|error| format!("Snapshot du worker invalide : {error}"))?;
    if output.html.len() > PROTOCOL_LIMIT || output.errors.len() > 64 || output.console.len() > 100
    {
        return Err("Snapshot du worker hors limites.".into());
    }
    Ok(output)
}
