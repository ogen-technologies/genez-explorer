//! Nonblocking presentation adapter for genuine Servo page processes.
//! The GUI owns no engine state and performs neither PNG decoding nor I/O.
use crate::page_process::{run_page, validate_input, ProcessConfig};
use genez_application::{
    NetworkPort, PageEvent, PageInput, PageOpen, PagePort, PointerAction, PresentationStage,
    SessionKey,
};
use std::{
    collections::{HashMap, VecDeque},
    convert::Infallible,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc, Arc, Condvar, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

pub(crate) const MAX_PAGES: usize = 8;
const MAX_GENERATIONS: usize = 4_096;
const SUPERVISOR_GRACE: Duration = Duration::from_millis(250);
const EVENT_CAPACITY: usize = 128;
const INPUT_CAPACITY: usize = 128;
const INPUT_BYTES: usize = 2 * 1024 * 1024;

/// A slow compositor must not turn ordinary mouse movement into a failed page.
/// Discrete input remains ordered; only superseded presentation state is lost.
#[derive(Default)]
pub(crate) struct InputMailbox(Mutex<VecDeque<PageInput>>, WorkerWake);

/// Both the frame map and the set of interested actors contain at most
/// MAX_PAGES entries. Snapshot handles on the stack, then notify outside locks.
pub(crate) struct WakeBatch([Option<Arc<InputMailbox>>; MAX_PAGES]);
impl WakeBatch {
    pub(crate) fn new(mut inputs: impl Iterator<Item = Arc<InputMailbox>>) -> Self {
        let batch = Self(std::array::from_fn(|_| inputs.next()));
        debug_assert!(inputs.next().is_none());
        batch
    }

    pub(crate) fn notify(self) {
        for input in self.0.into_iter().flatten() {
            input.wake();
        }
    }
}

#[derive(Default)]
struct WorkerWake {
    selected: AtomicBool,
    generation: Mutex<u64>,
    ready: Condvar,
}

impl InputMailbox {
    fn push(&self, input: PageInput) -> Result<(), String> {
        let mut inputs = self.0.lock().map_err(|_| "Entrées Servo indisponibles.")?;
        let same_mode = !matches!(
            (&input, inputs.back()),
            (PageInput::Wheel { smooth: next, .. }, Some(PageInput::Wheel { smooth: previous, .. }))
                if next != previous
        );
        if let (
            PageInput::Scroll { x, y, dx, dy },
            Some(PageInput::Scroll {
                x: old_x,
                y: old_y,
                dx: old_dx,
                dy: old_dy,
            }),
        )
        | (
            PageInput::Wheel { x, y, dx, dy, .. },
            Some(PageInput::Wheel {
                x: old_x,
                y: old_y,
                dx: old_dx,
                dy: old_dy,
                ..
            }),
        ) = (&input, inputs.back_mut())
        {
            let merged_dx = *old_dx + dx;
            let merged_dy = *old_dy + dy;
            if same_mode
                && *old_x == *x
                && *old_y == *y
                && *old_dx * dx >= 0.0
                && *old_dy * dy >= 0.0
                && merged_dx.is_finite()
                && merged_dy.is_finite()
                && merged_dx.abs() <= 100_000.0
                && merged_dy.abs() <= 100_000.0
            {
                *old_x = *x;
                *old_y = *y;
                *old_dx = merged_dx;
                *old_dy = merged_dy;
                return Ok(());
            }
        }
        match &input {
            PageInput::SeekRoot { .. }
                if matches!(inputs.back(), Some(PageInput::SeekRoot { .. })) =>
            {
                inputs.pop_back();
            }
            PageInput::Snapshot if inputs.iter().any(|old| matches!(old, PageInput::Snapshot)) => {
                return Ok(());
            }
            PageInput::Resize { .. } => {
                // A resize before a click is part of that click's coordinate
                // context. Coalesce only after the last ordered interaction.
                let boundary = inputs
                    .iter()
                    .rposition(|old| !replaceable_input(old))
                    .map_or(0, |index| index + 1);
                if let Some(index) =
                    inputs
                        .iter()
                        .enumerate()
                        .skip(boundary)
                        .find_map(|(index, old)| {
                            matches!(old, PageInput::Resize { .. }).then_some(index)
                        })
                {
                    inputs.remove(index);
                }
            }
            PageInput::Pointer {
                action: PointerAction::Move,
                ..
            } if matches!(
                inputs.back(),
                Some(PageInput::Pointer {
                    action: PointerAction::Move,
                    ..
                })
            ) =>
            {
                inputs.pop_back();
            }
            PageInput::Mouse {
                action: PointerAction::Move,
                button,
                modifiers,
                ..
            } if matches!(inputs.back(), Some(PageInput::Mouse {
                    action: PointerAction::Move, button: old_button, modifiers: old_modifiers, ..
                }) if old_button == button && old_modifiers == modifiers) =>
            {
                inputs.pop_back();
            }
            _ => {}
        }
        let size = input_size(&input);
        let mut bytes: usize = inputs.iter().map(input_size).sum();
        while inputs.len() >= INPUT_CAPACITY || bytes + size > INPUT_BYTES {
            let Some(index) = inputs.iter().enumerate().find_map(|(index, old)| {
                let safe = match old {
                    PageInput::Resize { .. } => {
                        inputs.iter().skip(index + 1).all(replaceable_input)
                    }
                    _ => replaceable_input(old),
                };
                safe.then_some(index)
            }) else {
                return Err(
                    "Trop de commandes en attente ; attendez la réponse de la page.".into(),
                );
            };
            if let Some(old) = inputs.remove(index) {
                bytes -= input_size(&old);
            }
        }
        inputs.push_back(input);
        drop(inputs);
        self.wake();
        Ok(())
    }

    pub(crate) fn pop(&self) -> Option<PageInput> {
        self.0.lock().ok()?.pop_front()
    }

    pub(crate) fn has_pending(&self) -> bool {
        self.0.lock().is_ok_and(|inputs| !inputs.is_empty())
    }

    /// Remember a brief selection even if a different tab is already
    /// presented by the time the worker observes the change.
    pub(crate) fn take_selection(&self) -> bool {
        self.1.selected.swap(false, Ordering::AcqRel)
    }

    pub(crate) fn wake_generation(&self) -> u64 {
        self.1.generation.lock().map_or(0, |generation| *generation)
    }

    pub(crate) fn wake(&self) {
        if let Ok(mut generation) = self.1.generation.lock() {
            *generation = generation.wrapping_add(1);
            self.1.ready.notify_one();
        }
    }

    /// The generation check closes the race between checking the queues and
    /// sleeping. Input, decoded responses and shutdown all use this wakeup.
    pub(crate) fn wait_for_work(&self, observed: u64, timeout: Duration) {
        if let Ok(generation) = self.1.generation.lock() {
            let _ = self
                .1
                .ready
                .wait_timeout_while(generation, timeout, |current| *current == observed);
        }
    }
}

fn input_size(input: &PageInput) -> usize {
    std::mem::size_of::<PageInput>()
        + match input {
            PageInput::Navigate { url } => url.len(),
            PageInput::Key { key, .. } | PageInput::KeyWithModifiers { key, .. } => key.len(),
            PageInput::Text { text } => text.len(),
            PageInput::Evaluate { script } => script.len(),
            PageInput::Tool(_) => 4608,
            _ => 0,
        }
}

fn replaceable_input(input: &PageInput) -> bool {
    matches!(
        input,
        PageInput::Snapshot
            | PageInput::SeekRoot { .. }
            | PageInput::Resize { .. }
            | PageInput::Pointer {
                action: PointerAction::Move,
                ..
            }
            | PageInput::Mouse {
                action: PointerAction::Move,
                ..
            }
    )
}

struct Actor {
    input: Arc<InputMailbox>,
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
}

struct ProcessPermit {
    active: Arc<AtomicUsize>,
    done: Arc<AtomicBool>,
}
impl Drop for ProcessPermit {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Release);
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Default)]
struct State {
    actors: HashMap<SessionKey, Actor>,
    latest: HashMap<u64, u64>,
    closed: HashMap<u64, u64>,
}

/// Frames are coalesced by session and bounded by MAX_PAGES.
#[derive(Default)]
pub(crate) struct Output {
    events: VecDeque<PageEvent>,
    terminal: HashMap<SessionKey, PageEvent>,
    frames: HashMap<SessionKey, PageEvent>,
    feedback: HashMap<SessionKey, PresentationWindow>,
    closed: HashMap<u64, u64>,
    waker: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// Only two unpresented revisions can be in preparation or at the display.
/// The safety deadline recovers from interrupted or missing swap callbacks.
#[derive(Default)]
struct PresentationWindow {
    pending: VecDeque<(u64, Instant, bool)>,
    last_prepare: Duration,
    waiting_for_credit: bool,
}
impl PresentationWindow {
    fn receive(&mut self, revision: u64, now: Instant) {
        if self.pending.back().is_some_and(|p| p.0 >= revision) {
            return;
        }
        if self.pending.len() >= 2 {
            self.pending.pop_front();
        }
        self.pending.push_back((revision, now, false));
    }
    fn blocked(&self, now: Instant) -> bool {
        self.pending.len() == 2
            && now.saturating_duration_since(self.pending[0].1) < Duration::from_millis(100)
    }
    fn ack(
        &mut self,
        revision: u64,
        stage: PresentationStage,
        now: Instant,
    ) -> Option<(Duration, usize)> {
        let index = self.pending.iter().position(|p| p.0 == revision)?;
        let latency = now.saturating_duration_since(self.pending[index].1);
        match stage {
            PresentationStage::Received => return None,
            PresentationStage::Prepared => {
                if self.pending[index].2 {
                    return None;
                }
                self.pending[index].2 = true;
                self.last_prepare = latency;
            }
            PresentationStage::Presented => {
                self.pending.drain(..=index);
            }
            PresentationStage::Discarded => {
                self.pending.remove(index);
            }
        }
        Some((
            latency,
            if stage == PresentationStage::Presented {
                index
            } else {
                0
            },
        ))
    }
}

impl Output {
    /// Sampling and arming share the same lock as feedback. A new display
    /// tick, input or response has its own wake, even when credit is available.
    pub(crate) fn request_credit(
        &mut self,
        key: SessionKey,
        now: Instant,
        gpu_rate: Option<u32>,
    ) -> bool {
        let available = match gpu_rate {
            Some(rate) => self.gpu_credit(key, now, rate),
            None => self.capture_credit(key, now),
        };
        if let Some(window) = self.feedback.get_mut(&key) {
            window.waiting_for_credit = !available;
        }
        available
    }

    fn capture_credit(&self, key: SessionKey, now: Instant) -> bool {
        !self.has_frame(key)
            && self
                .feedback
                .get(&key)
                .is_none_or(|window| !window.blocked(now))
    }
    /// During sustained GPU pressure the oldest unprepared revision may
    /// already cost several refresh periods. Start the next capture as soon
    /// as its acquire fence signals. The UI can then draw and swap in parallel.
    pub(crate) fn gpu_credit(&self, key: SessionKey, now: Instant, millihertz: u32) -> bool {
        if !self.capture_credit(key, now) {
            return false;
        }
        let Some(window) = self.feedback.get(&key) else {
            return true;
        };
        let period = Duration::from_nanos(1_000_000_000_000 / u64::from(millihertz.max(24_000)));
        // A newly received image is always young, even on a saturated GPU.
        // Consult the previous acquire before granting speculative work.
        window.pending.iter().all(|(_, received, prepared)| {
            let age = now.saturating_duration_since(*received);
            *prepared
                || (window.last_prepare < period && age < period)
                || age >= Duration::from_secs(2)
        })
    }

    fn release_hidden_surfaces(&mut self, presented: u64) {
        self.feedback.retain(|key, _| key.tab == presented);
        self.frames.retain(|key, event| {
            key.tab == presented || !matches!(event, PageEvent::Surface { .. })
        });
    }
    pub(crate) fn has_frame(&self, key: SessionKey) -> bool {
        self.frames.contains_key(&key)
    }

    pub(crate) fn push(&mut self, event: PageEvent) {
        let key = event.key();
        if self
            .closed
            .get(&key.tab)
            .is_some_and(|closed| key.generation <= *closed)
        {
            return;
        }
        if matches!(event, PageEvent::Error { .. } | PageEvent::Failed { .. }) {
            self.frames.remove(&key);
            self.feedback.remove(&key);
            self.events.retain(|e| e.key() != key);
            self.terminal
                .retain(|k, _| k.tab != key.tab || k.generation >= key.generation);
            if self.terminal.len() < genez_application::MAX_TABS {
                self.terminal.entry(key).or_insert(event);
            }
            return;
        }
        if self.terminal.contains_key(&key) {
            return;
        }
        if matches!(event, PageEvent::DocumentStarted { .. }) {
            self.frames.remove(&key);
            self.feedback.remove(&key);
            self.events.retain(|previous| {
                previous.key() != key
                    || !matches!(
                        previous,
                        PageEvent::RootScroll { .. }
                            | PageEvent::Cursor { .. }
                            | PageEvent::ScriptDelayed { .. }
                            | PageEvent::Favicon { .. }
                    )
            });
        }
        if let PageEvent::MediaStatus { key, status } = &event {
            self.events.retain(|previous| !matches!(previous,
                PageEvent::MediaStatus { key: previous_key, status: previous_status }
                    if previous_key == key && std::mem::discriminant(previous_status) == std::mem::discriminant(status)
            ));
        }
        if matches!(event, PageEvent::Frame { .. } | PageEvent::Surface { .. }) {
            if self
                .frames
                .keys()
                .any(|old| old.tab == key.tab && old.generation > key.generation)
            {
                return;
            }
            // A tab has one current presentation credit even across generation
            // replacement. Old actors cannot evict another tab's credit.
            self.frames
                .retain(|old, _| old.tab != key.tab || old.generation >= key.generation);
            if !self.frames.contains_key(&key) && self.frames.len() == MAX_PAGES {
                if let Some(old) = self.frames.keys().next().copied() {
                    self.frames.remove(&old);
                }
            }
            self.frames.insert(key, event);
            return;
        }
        if matches!(
            event,
            PageEvent::Title { .. }
                | PageEvent::Favicon { .. }
                | PageEvent::DocumentStarted { .. }
                | PageEvent::RootScroll { .. }
                | PageEvent::Cursor { .. }
                | PageEvent::Capabilities { .. }
                | PageEvent::ScriptDelayed { .. }
                | PageEvent::Load { .. }
                | PageEvent::Storage { .. }
                | PageEvent::LocationCommitted { .. }
                | PageEvent::History { .. }
        ) {
            self.events.retain(|old| {
                old.key() != event.key()
                    || std::mem::discriminant(old) != std::mem::discriminant(&event)
            });
        }
        if self.events.len() == EVENT_CAPACITY {
            // An audit burst must never displace a pending page result.
            if let Some(index) = self
                .events
                .iter()
                .position(|old| matches!(old, PageEvent::Audit { .. }))
            {
                self.events.remove(index);
            } else if matches!(event, PageEvent::Audit { .. }) {
                return;
            } else {
                // Losing the single recovery event would leave a healthy
                // document permanently unable to receive input.
                let index = self
                    .events
                    .iter()
                    .position(|old| {
                        !matches!(
                            old,
                            PageEvent::ScriptDelayed { .. } | PageEvent::DocumentStarted { .. }
                        )
                    })
                    .unwrap_or(0);
                self.events.remove(index);
            }
        }
        self.events.push_back(event);
    }

    fn can_remove(&self, key: SessionKey) -> bool {
        self.closed.contains_key(&key.tab) || self.closed.len() < MAX_GENERATIONS
    }

    fn remove(&mut self, key: SessionKey) {
        // Callers validate the bound while holding this same lock, before
        // changing actor state. Never discard an old tombstone to make room.
        assert!(self.can_remove(key));
        let closed = self
            .closed
            .entry(key.tab)
            .and_modify(|generation| *generation = (*generation).max(key.generation))
            .or_insert(key.generation);
        self.terminal
            .retain(|old, _| old.tab != key.tab || old.generation > *closed);
        self.feedback
            .retain(|old, _| old.tab != key.tab || old.generation > *closed);
        self.frames
            .retain(|old, _| old.tab != key.tab || old.generation > *closed);
        self.events
            .retain(|event| event.key().tab != key.tab || event.key().generation > *closed);
    }
}

pub struct ServoPageRuntime {
    config: ProcessConfig,
    network: Arc<dyn NetworkPort>,
    state: Mutex<State>,
    output: Arc<Mutex<Output>>,
    active: Arc<AtomicUsize>,
    shutdown: Arc<AtomicBool>,
    // No messages. Disconnection covers every supervisor, even after close()
    // or a navigation has removed its generation from the actor map.
    supervisors: Option<mpsc::SyncSender<Infallible>>,
    drained: Mutex<mpsc::Receiver<Infallible>>,
}

/// Keep the GUI, CLI and Servo in the same installation. A development Cargo
/// build in another profile must not silently change the worker used at runtime.
fn production_layout(host: &std::path::Path) -> Option<(PathBuf, PathBuf)> {
    let dir = host.parent()?;
    // The Debian package keeps the process and its private MSE library together.
    // Reuse the sandbox's exact library suffix even when testing an extracted package.
    let libraries = "servo-sysroot/usr/lib/x86_64-linux-gnu";
    if dir.file_name()? == "genez-explorer" {
        return Some((dir.join("genez-servo"), dir.join(libraries)));
    }
    let target = dir.parent()?;
    if target.file_name()? != "target" {
        return None;
    }
    let profile = dir.file_name()?;
    if profile != "debug" && profile != "browser" {
        return None;
    }
    let tooling = target.parent()?.join(".tooling");
    Some((
        tooling
            .join("servo-target")
            .join(profile)
            .join("genez-servo"),
        tooling.join(libraries),
    ))
}

fn installed_layout() -> Option<(PathBuf, PathBuf)> {
    production_layout(&std::env::current_exe().ok()?)
}

#[test]
fn production_worker_follows_the_launched_copy() {
    for profile in ["debug", "browser"] {
        let host = PathBuf::from("/project/target").join(profile).join("genez");
        let (worker, libraries) = production_layout(&host).unwrap();
        assert_eq!(
            worker,
            PathBuf::from("/project/.tooling/servo-target")
                .join(profile)
                .join("genez-servo")
        );
        assert_eq!(
            libraries,
            PathBuf::from("/project/.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu")
        );
    }
    for command in ["genez", "genez-inspect"] {
        let dir = PathBuf::from("/usr/lib/genez-explorer");
        let (worker, libraries) = production_layout(&dir.join(command)).unwrap();
        assert_eq!(worker, dir.join("genez-servo"));
        assert_eq!(
            libraries,
            dir.join("servo-sysroot/usr/lib/x86_64-linux-gnu")
        );
    }
    assert!(production_layout(std::path::Path::new("/project/versions/1/genez")).is_none());
}

pub(crate) fn servo_executable() -> PathBuf {
    if crate::worker_launcher::PRODUCTION {
        return installed_layout()
            .map(|(worker, _)| worker)
            .unwrap_or_else(|| {
                // A staged release has its own sibling, never a developer override.
                std::env::current_exe()
                    .map(|path| path.with_file_name("genez-servo"))
                    .unwrap_or_default()
            });
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::var_os("GENEZ_SERVO_EXECUTABLE")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe().ok().and_then(|path| {
                let sibling = path.parent()?.join("genez-servo");
                sibling.is_file().then_some(sibling)
            })
        })
        .unwrap_or_else(|| {
            [
                ".tooling/servo-target/browser/genez-servo",
                "engines/genez-servo/target/browser/genez-servo",
                ".tooling/servo-target/release/genez-servo",
                "engines/genez-servo/target/release/genez-servo",
                ".tooling/servo-target/debug/genez-servo",
                "engines/genez-servo/target/debug/genez-servo",
            ]
            .into_iter()
            .map(|path| root.join(path))
            .find(|path| path.is_file())
            .unwrap_or_else(|| root.join(".tooling/servo-target/debug/genez-servo"))
        })
}
pub(crate) fn servo_libraries() -> Option<PathBuf> {
    if crate::worker_launcher::PRODUCTION {
        return installed_layout().map(|(_, libraries)| libraries);
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::var_os("GENEZ_SERVO_LIBRARY_PATH")
        .map(PathBuf::from)
        .or_else(|| {
            let path = root.join(".tooling/servo-sysroot/usr/lib/x86_64-linux-gnu");
            path.is_dir().then_some(path)
        })
}

impl ServoPageRuntime {
    pub fn new(network: Arc<dyn NetworkPort>) -> Result<Self, String> {
        let executable = servo_executable();
        if !crate::worker_launcher::protection().permits_navigation() {
            // Keep the profile shell usable even while Servo itself is missing.
            return Self::configured(executable, network);
        }
        Self::with_executable(executable, network)
    }

    pub fn with_executable(
        executable: PathBuf,
        network: Arc<dyn NetworkPort>,
    ) -> Result<Self, String> {
        let executable = executable.canonicalize().map_err(|_| "Le moteur Servo est absent. Construire engines/genez-servo avant de lancer ce mode.".to_owned())?;
        if !executable.is_file() {
            return Err("L’exécutable Servo doit être un fichier.".into());
        }
        Self::configured(executable, network)
    }
    fn configured(executable: PathBuf, network: Arc<dyn NetworkPort>) -> Result<Self, String> {
        let library_path = servo_libraries();
        let (supervisors, drained) = mpsc::sync_channel(0);
        Ok(Self {
            config: ProcessConfig {
                desktop: false,
                tiled: false,
                budget: Default::default(),
                memory: Default::default(),
                cookies: Default::default(),
                executable,
                library_path,
                fonts: Arc::new(crate::native_fonts::NativeFonts::default()),
                broker_pool: Arc::default(),
                connections: Arc::default(),
                presented_tab: Arc::new(AtomicU64::new(u64::MAX)),
                presentation_epoch: Default::default(),
            },
            network,
            state: Mutex::new(State::default()),
            output: Arc::new(Mutex::new(Output::default())),
            active: Arc::new(AtomicUsize::new(0)),
            shutdown: Arc::new(AtomicBool::new(false)),
            supervisors: Some(supervisors),
            drained: Mutex::new(drained),
        })
    }

    /// The desktop consumes immutable surfaces and re-captures on visibility.
    pub fn with_desktop_surfaces(mut self) -> Self {
        self.config.desktop = true;
        self.config.presented_tab.store(0, Ordering::Release);
        self.config.tiled =
            std::env::var_os("GENEZ_CPU_TILES").as_deref() != Some(std::ffi::OsStr::new("0"));
        self
    }

    pub fn active_sessions(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }
}

impl PagePort for ServoPageRuntime {
    fn resource_usage(&self) -> Option<genez_application::ResourceUsage> {
        let mut usage = self.config.memory.snapshot(self.config.desktop);
        usage.active = self.active_sessions();
        usage.cpu_pool = self.config.budget.retained();
        usage.gpu_pool = self.config.budget.gpu_bytes();
        Some(usage)
    }
    fn cookie_store(&self) -> Option<Arc<Mutex<genez_application::site_cookies::CookieStore>>> {
        Some(self.config.cookies.clone())
    }
    fn open(&self, request: PageOpen) -> Result<(), String> {
        crate::worker_launcher::require_navigation()?;
        request.settings.validate()?;
        if request.settings.cookies == genez_domain::security::CookiePolicy::SessionFirstParty {
            return Err(
                "Le filtrage des cookies propriétaires seuls n’est pas disponible avec Servo."
                    .into(),
            );
        }
        if request.settings.cookies == genez_domain::security::CookiePolicy::Session
            && !request.settings.profile.native_network()
        {
            return Err(
                "Le partage des cookies entre onglets nécessite le profil Standard ou Équilibré."
                    .into(),
            );
        }
        if request.native_navigation
            && (!request.settings.profile.native_network() || request.local)
        {
            return Err(
                "La navigation native nécessite le profil Standard ou Équilibré et une page réseau.".into(),
            );
        }
        if request.html.len() > 2 * 1024 * 1024
            || request
                .original_html
                .as_ref()
                .is_some_and(|body| body.len() > 2 * 1024 * 1024)
            || request.headers.len() > 128
            || request
                .headers
                .iter()
                .map(|(k, v)| k.len() + v.len())
                .sum::<usize>()
                > 64 * 1024
            || request.url.as_str().len() > 8_192
        {
            return Err("Document Servo ou en-têtes trop volumineux.".into());
        }
        if request.width == 0
            || request.height == 0
            || request.width > 4096
            || request.height > 4096
            || u64::from(request.width) * u64::from(request.height) > 8_388_608
        {
            return Err("Dimensions de page Servo invalides.".into());
        }
        if request.cancelled.load(Ordering::Acquire) || self.shutdown.load(Ordering::Acquire) {
            return Err("Page arrêtée.".into());
        }
        if serde_json::to_vec(&request.settings)
            .map_err(|_| "Configuration Servo invalide.")?
            .len()
            > 16 * 1024
        {
            return Err("Configuration du processus Servo supérieure à 16 Kio.".into());
        }
        let mut state = self.state.lock().map_err(|_| "État Servo indisponible.")?;
        state
            .actors
            .retain(|_, actor| !actor.done.load(Ordering::Acquire));
        let key = request.key;
        if state
            .closed
            .get(&key.tab)
            .is_some_and(|generation| key.generation <= *generation)
            || state
                .latest
                .get(&key.tab)
                .is_some_and(|generation| key.generation <= *generation)
        {
            return Err("Génération Servo périmée ou déjà ouverte.".into());
        }
        if !state.latest.contains_key(&key.tab) && state.latest.len() == MAX_GENERATIONS {
            return Err("Limite de générations Servo atteinte ; recréer le runtime.".into());
        }
        let mut output = self
            .output
            .lock()
            .map_err(|_| "Sortie Servo indisponible.")?;
        if state
            .actors
            .keys()
            .any(|old| old.tab == key.tab && !output.can_remove(*old))
        {
            return Err("Limite de générations Servo atteinte ; recréer le runtime.".into());
        }
        state.actors.retain(|old, actor| {
            if old.tab == key.tab {
                actor.stop.store(true, Ordering::Release);
                actor.input.wake();
                output.remove(*old);
                false
            } else {
                true
            }
        });
        drop(output);
        let limit = self.config.memory.snapshot(self.config.desktop).limit;
        if state.actors.len() >= limit {
            return Err(format!(
                "Capacité atteinte ({limit} pages). Fermez une page avant de réessayer."
            ));
        }
        let inputs = Arc::new(InputMailbox::default());
        let receiver = inputs.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let actor_stop = stop.clone();
        let actor_done = done.clone();
        let config = self.config.clone();
        let output = self.output.clone();
        let network = self.network.clone();
        let shutdown = self.shutdown.clone();
        let active = self.active.clone();
        let supervisor = self.supervisors.clone();
        let spawned = thread::Builder::new()
            .name("genez-servo-page".into())
            .spawn(move || {
                // Release this only after the child has been killed and reaped.
                let _supervisor = supervisor;
                // Wait off the UI thread for replaced children to release a
                // permit, preserving the actual four-process upper bound.
                let waiting = Instant::now();
                loop {
                    if actor_stop.load(Ordering::Acquire)
                        || shutdown.load(Ordering::Acquire)
                        || request.cancelled.load(Ordering::Acquire)
                    {
                        actor_done.store(true, Ordering::Release);
                        return;
                    }
                    let count = active.load(Ordering::Acquire);
                    if count < limit
                        && active
                            .compare_exchange(count, count + 1, Ordering::AcqRel, Ordering::Acquire)
                            .is_ok()
                    {
                        break;
                    }
                    if waiting.elapsed() > Duration::from_secs(2) {
                        emit(
                            &output,
                            PageEvent::Failed {
                                key,
                                cause: genez_application::PageFailure::Capacity,
                                message: "Capacité des processus Servo indisponible.".into(),
                            },
                        );
                        actor_done.store(true, Ordering::Release);
                        return;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                let _permit = ProcessPermit {
                    active,
                    done: actor_done,
                };
                run_page(
                    config, request, receiver, actor_stop, shutdown, output, network,
                );
            });
        if spawned.is_err() {
            return Err("Impossible de créer l’acteur Servo.".into());
        }
        state.latest.insert(key.tab, key.generation);
        state.actors.insert(
            key,
            Actor {
                input: inputs,
                stop,
                done,
            },
        );
        Ok(())
    }

    fn input(&self, key: SessionKey, input: PageInput) -> Result<(), String> {
        validate_input(&input)?;
        let state = self.state.lock().map_err(|_| "État Servo indisponible.")?;
        let actor = state
            .actors
            .get(&key)
            .filter(|actor| {
                !actor.done.load(Ordering::Acquire) && !actor.stop.load(Ordering::Acquire)
            })
            .ok_or("Aucune page Servo active pour cette génération.")?;
        actor.input.push(input)
    }

    fn close(&self, key: SessionKey) {
        if let Ok(mut state) = self.state.lock() {
            let Ok(mut output) = self.output.lock() else {
                return;
            };
            if (!state.closed.contains_key(&key.tab) && state.closed.len() == MAX_GENERATIONS)
                || !output.can_remove(key)
            {
                self.shutdown.store(true, Ordering::Release);
                for actor in state.actors.values() {
                    actor.stop.store(true, Ordering::Release);
                    actor.input.wake();
                }
                drop(output);
                emit(
                    &self.output,
                    PageEvent::Error {
                        key,
                        message: "Limite de générations Servo atteinte ; recréer le runtime."
                            .into(),
                    },
                );
                return;
            }
            state
                .closed
                .entry(key.tab)
                .and_modify(|generation| *generation = (*generation).max(key.generation))
                .or_insert(key.generation);
            output.remove(key);
            if let Some(actor) = state.actors.remove(&key) {
                actor.stop.store(true, Ordering::Release);
                actor.input.wake();
            }
        }
    }

    fn poll(&self) -> Vec<PageEvent> {
        let (events, frame_start) = {
            let Ok(mut output) = self.output.lock() else {
                return Vec::new();
            };
            let mut events = Vec::with_capacity(
                output.terminal.len() + output.events.len() + output.frames.len(),
            );
            events.extend(output.terminal.drain().map(|(_, e)| e));
            events.extend(output.events.drain(..));
            if output.frames.is_empty() {
                return events;
            }
            let frame_start = events.len();
            events.extend(output.frames.drain().map(|(_, frame)| frame));
            if self.config.desktop && crate::gpu_presentation::tick().enabled {
                for event in &events[frame_start..] {
                    if let PageEvent::Surface { key, surface } = event {
                        output
                            .feedback
                            .entry(*key)
                            .or_default()
                            .receive(surface.revision(), Instant::now());
                        crate::render_metrics::record(
                            *key,
                            surface.revision(),
                            crate::render_metrics::Stage::Received,
                            Duration::ZERO,
                            0,
                        );
                    }
                }
            }
            (events, frame_start)
        };
        // Release the output lock before taking actor state. Keep neither lock
        // when notifying. Only the exact consumed generations receive credits.
        let wake = self.state.lock().map(|state| {
            WakeBatch::new(events[frame_start..].iter().filter_map(|frame| {
                state
                    .actors
                    .get(&frame.key())
                    .map(|actor| actor.input.clone())
            }))
        });
        if let Ok(wake) = wake {
            wake.notify();
        }
        events
    }
    fn set_waker(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut output) = self.output.lock() {
            output.waker = Some(wake);
        }
    }
    fn supports_wakeups(&self) -> bool {
        true
    }
    fn presentation_feedback(&self, key: SessionKey, revision: u64, stage: PresentationStage) {
        use crate::render_metrics::{record, Stage};
        let Some((elapsed, dropped, wake)) = self.output.lock().ok().and_then(|mut output| {
            let window = output.feedback.get_mut(&key)?;
            let (elapsed, dropped) = window.ack(revision, stage, Instant::now())?;
            Some((
                elapsed,
                dropped,
                std::mem::take(&mut window.waiting_for_credit),
            ))
        }) else {
            return;
        };
        if stage == PresentationStage::Presented {
            self.config.memory.presented(key, revision, Instant::now());
        }
        let marker = match stage {
            PresentationStage::Received => Stage::Received,
            PresentationStage::Prepared => Stage::Prepared,
            PresentationStage::Presented => Stage::AfterSwap,
            PresentationStage::Discarded => Stage::Discarded,
        };
        record(key, revision, marker, elapsed, 0);
        for _ in 0..dropped {
            record(key, revision, Stage::Discarded, Duration::ZERO, 0);
        }
        if wake {
            if let Some(input) = self
                .state
                .lock()
                .ok()
                .and_then(|state| state.actors.get(&key).map(|actor| actor.input.clone()))
            {
                input.wake();
            }
        }
    }

    fn release_hidden_images(&self) -> bool {
        self.config.desktop
    }
    fn set_presented(&self, tab: Option<u64>) {
        let tab = tab.unwrap_or(0);
        let previous = self.config.presented_tab.swap(tab, Ordering::AcqRel);
        if previous == tab {
            return;
        }
        // Preserve even a hide/show pair that finishes between two actor wakes.
        self.config
            .presentation_epoch
            .fetch_add(1, Ordering::Release);
        if let Ok(mut output) = self.output.lock() {
            output.release_hidden_surfaces(tab);
        }
        if let Ok(state) = self.state.lock() {
            for (key, actor) in &state.actors {
                if key.tab == tab {
                    actor.input.1.selected.store(true, Ordering::Release);
                }
                actor.input.wake();
            }
        }
    }
}

impl Drop for ServoPageRuntime {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        let state = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        for actor in state.actors.values() {
            actor.stop.store(true, Ordering::Release);
            actor.input.wake();
        }
        // One deadline for the entire runtime, never a wait on individual tab
        // closure. Linux still stops the children if the host exits first.
        drop(self.supervisors.take());
        let drained = self.drained.get_mut().unwrap_or_else(|e| e.into_inner());
        let _ = drained.recv_timeout(SUPERVISOR_GRACE);
    }
}

pub(crate) fn emit(output: &Mutex<Output>, event: PageEvent) {
    let wake = if let Ok(mut output) = output.lock() {
        output.push(event);
        output.waker.clone()
    } else {
        None
    };
    if let Some(wake) = wake {
        wake();
    }
}

/// Use the same output lock as set_presented: a late capture cannot retain an
/// external image after a minimize/switch has already drained hidden frames.
pub(crate) fn emit_presented_surface(
    output: &Mutex<Output>,
    presented: &AtomicU64,
    key: SessionKey,
    surface: genez_application::PageSurface,
) {
    let wake = if let Ok(mut output) = output.lock() {
        if presented.load(Ordering::Acquire) != key.tab {
            return;
        }
        output.push(PageEvent::Surface { key, surface });
        output.waker.clone()
    } else {
        None
    };
    if let Some(wake) = wake {
        wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use genez_application::PageFrame;

    fn test_frame(key: SessionKey) -> PageEvent {
        PageEvent::Frame {
            key,
            frame: Arc::new(PageFrame {
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 255],
                revision: 1,
                damage: None,
            }),
        }
    }

    #[derive(Debug)]
    struct SurfaceLease;
    impl genez_application::PageSurfaceResource for SurfaceLease {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }
    fn test_surface(lease: Arc<SurfaceLease>) -> genez_application::PageSurface {
        genez_application::PageSurface::External(Arc::new(genez_application::PageExternalFrame {
            width: 1,
            height: 1,
            revision: 1,
            epoch: 1,
            slot: 0,
            frame_id: 1,
            resource: lease,
        }))
    }

    #[test]
    fn slow_gpu_waits_for_acquire_before_admitting_another_capture() {
        let mut output = Output::default();
        let key = SessionKey {
            tab: 1,
            generation: 2,
        };
        let start = Instant::now();
        output.feedback.entry(key).or_default().receive(12, start);
        assert!(output.gpu_credit(key, start, 144_000));
        let late = start + Duration::from_millis(8);
        assert!(!output.gpu_credit(key, late, 144_000));
        assert!(output.gpu_credit(key, late, 60_000));
        assert!(output.gpu_credit(key, start + Duration::from_secs(2), 144_000));
        output
            .feedback
            .get_mut(&key)
            .unwrap()
            .ack(12, PresentationStage::Prepared, late);
        assert!(output.gpu_credit(key, late, 144_000));
        let window = output.feedback.get_mut(&key).unwrap();
        window.ack(12, PresentationStage::Presented, late);
        window.receive(13, late);
        assert!(!output.gpu_credit(key, late, 144_000));
        assert!(output.gpu_credit(key, late, 60_000));
        let fast = late + Duration::from_millis(3);
        let window = output.feedback.get_mut(&key).unwrap();
        window.ack(13, PresentationStage::Prepared, fast);
        window.ack(13, PresentationStage::Presented, fast);
        window.receive(14, fast);
        assert!(output.gpu_credit(key, fast, 144_000));
    }

    #[test]
    fn stale_swaps_and_preparation_cannot_release_an_unrelated_credit() {
        let mut window = PresentationWindow::default();
        let now = Instant::now();
        window.receive(3, now);
        window.receive(4, now);
        assert!(window.blocked(now));
        assert!(window.ack(2, PresentationStage::Presented, now).is_none());
        window.ack(3, PresentationStage::Prepared, now).unwrap();
        assert!(window.blocked(now));
        assert!(!window.blocked(now + Duration::from_secs(1)));
        assert_eq!(
            window.ack(4, PresentationStage::Presented, now).unwrap().1,
            1
        );
        assert!(window.pending.is_empty());
        assert!(window.ack(3, PresentationStage::Presented, now).is_none());
    }

    #[test]
    fn wheel_precision_is_preserved_and_scroll_actions_do_not_merge_with_it() {
        let mailbox = InputMailbox::default();
        for (dy, smooth) in [(0.125, false), (0.25, false), (-0.5, false), (-96., true)] {
            mailbox
                .push(PageInput::Wheel {
                    x: 3.,
                    y: 4.,
                    dx: 0.,
                    dy,
                    smooth,
                })
                .unwrap();
        }
        mailbox
            .push(PageInput::Scroll {
                x: 3.,
                y: 4.,
                dx: 0.,
                dy: -0.75,
            })
            .unwrap();
        assert!(matches!(
            mailbox.pop(),
            Some(PageInput::Wheel { dy: 0.375, .. })
        ));
        assert!(matches!(
            mailbox.pop(),
            Some(PageInput::Wheel { dy: -0.5, .. })
        ));
        assert!(matches!(
            mailbox.pop(),
            Some(PageInput::Wheel {
                dy: -96.,
                smooth: true,
                ..
            })
        ));
        assert!(matches!(
            mailbox.pop(),
            Some(PageInput::Scroll { dy: -0.75, .. })
        ));
    }

    #[test]
    fn hiding_a_page_releases_queued_external_images_and_rejects_late_captures() {
        let output = Mutex::new(Output::default());
        let key = SessionKey {
            tab: 1,
            generation: 1,
        };
        let cpu_key = SessionKey {
            tab: 2,
            generation: 1,
        };
        let presented = AtomicU64::new(1);
        let lease = Arc::new(SurfaceLease);
        emit_presented_surface(&output, &presented, key, test_surface(lease.clone()));
        assert_eq!(Arc::strong_count(&lease), 2);
        output.lock().unwrap().push(test_frame(cpu_key));
        output.lock().unwrap().release_hidden_surfaces(1);
        assert_eq!(
            Arc::strong_count(&lease),
            2,
            "The visible image remains owned"
        );
        presented.store(0, Ordering::Release);
        output.lock().unwrap().release_hidden_surfaces(0);
        assert_eq!(
            Arc::strong_count(&lease),
            1,
            "Minimizing releases queued GPU ownership"
        );
        assert!(
            output.lock().unwrap().has_frame(cpu_key),
            "CPU snapshots remain cached"
        );
        emit_presented_surface(&output, &presented, key, test_surface(lease.clone()));
        assert_eq!(
            Arc::strong_count(&lease),
            1,
            "Late external captures must be dropped"
        );
        assert!(!output.lock().unwrap().has_frame(key));
    }

    struct Offline;
    impl NetworkPort for Offline {
        fn fetch(
            &self,
            _: &genez_application::FetchRequest,
        ) -> Result<genez_application::FetchResponse, String> {
            Err("offline test".into())
        }
    }

    #[test]
    fn presentation_feedback_wakes_a_credit_waiter_once_and_never_for_a_stale_revision() {
        let runtime =
            ServoPageRuntime::with_executable(std::env::current_exe().unwrap(), Arc::new(Offline))
                .unwrap();
        let key = SessionKey {
            tab: 1,
            generation: 2,
        };
        let input = Arc::new(InputMailbox::default());
        runtime.state.lock().unwrap().actors.insert(
            key,
            Actor {
                input: input.clone(),
                stop: Arc::new(AtomicBool::new(false)),
                done: Arc::new(AtomicBool::new(false)),
            },
        );
        let now = Instant::now();
        {
            let mut output = runtime.output.lock().unwrap();
            output.feedback.entry(key).or_default().receive(3, now);
            assert!(output.request_credit(key, now, Some(144_000)));
        }
        runtime.presentation_feedback(key, 3, PresentationStage::Prepared);
        assert_eq!(input.wake_generation(), 0);
        {
            let mut output = runtime.output.lock().unwrap();
            output.feedback.get_mut(&key).unwrap().receive(4, now);
            assert!(!output.request_credit(key, now, Some(144_000)));
        }
        runtime.presentation_feedback(key, 2, PresentationStage::Presented);
        assert_eq!(input.wake_generation(), 0);
        runtime.presentation_feedback(key, 3, PresentationStage::Presented);
        assert_eq!(input.wake_generation(), 1);
        runtime.presentation_feedback(key, 4, PresentationStage::Prepared);
        assert_eq!(input.wake_generation(), 1);
        assert!(runtime
            .output
            .lock()
            .unwrap()
            .request_credit(key, now, None));
    }

    #[test]
    fn consuming_frames_wakes_only_their_exact_session_generation() {
        let runtime =
            ServoPageRuntime::with_executable(std::env::current_exe().unwrap(), Arc::new(Offline))
                .unwrap();
        let stale = SessionKey {
            tab: 1,
            generation: 1,
        };
        let current = SessionKey {
            tab: 1,
            generation: 2,
        };
        let other = SessionKey {
            tab: 2,
            generation: 1,
        };
        let current_input = Arc::new(InputMailbox::default());
        let other_input = Arc::new(InputMailbox::default());
        for (key, input) in [
            (current, current_input.clone()),
            (other, other_input.clone()),
        ] {
            runtime.state.lock().unwrap().actors.insert(
                key,
                Actor {
                    input,
                    stop: Arc::new(AtomicBool::new(false)),
                    done: Arc::new(AtomicBool::new(false)),
                },
            );
        }
        {
            let mut output = runtime.output.lock().unwrap();
            output.push(test_frame(stale));
            output.push(test_frame(other));
            output.push(PageEvent::Title {
                key: current,
                title: "metadata does not return a capture credit".into(),
            });
        }
        assert_eq!(runtime.poll().len(), 3);
        assert_eq!(
            current_input.wake_generation(),
            0,
            "a previous generation must not wake its replacement"
        );
        assert_eq!(other_input.wake_generation(), 1);
        assert!(runtime.poll().is_empty());
        assert_eq!(other_input.wake_generation(), 1);
        runtime.output.lock().unwrap().push(test_frame(current));
        runtime.poll();
        assert_eq!(current_input.wake_generation(), 1);
        assert_eq!(other_input.wake_generation(), 1);
    }

    #[test]
    fn frame_consumption_releases_output_before_waiting_for_actor_state() {
        let runtime = Arc::new(
            ServoPageRuntime::with_executable(std::env::current_exe().unwrap(), Arc::new(Offline))
                .unwrap(),
        );
        let key = SessionKey {
            tab: 1,
            generation: 1,
        };
        runtime.output.lock().unwrap().push(test_frame(key));
        let state = runtime.state.lock().unwrap();
        let consumer = runtime.clone();
        let (finished, done) = std::sync::mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            finished.send(consumer.poll().len()).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if runtime
                .output
                .try_lock()
                .is_ok_and(|output| !output.has_frame(key))
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "poll kept output locked while waiting for state"
            );
            thread::yield_now();
        }
        drop(state);
        assert_eq!(done.recv_timeout(Duration::from_secs(1)).unwrap(), 1);
        worker.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn stalled_presentation_stops_captures_but_keeps_input_and_health_responsive() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("worker");
        let activity = directory.path().join("activity");
        // A protocol fixture, not a renderer: exercise the production actor,
        // pipe reader/writer, credit and wake machinery without requiring Servo.
        let script = r#"#!/bin/sh
printf '{"event":"ready","protocol":3,"raw_frames":true}\n'
while IFS= read -r line; do
  id=${line#*\"id\":}
  id=${id%%,*}
  id=${id%%\}*}
  case "$line" in
    *'"command":"open"'*)
      printf '{"event":"accepted","id":1}\n{"event":"load","tab":1,"status":"Complete"}\n{"event":"frame","tab":1}\n'
      ;;
    *'"command":"snapshot_raw"'*)
      printf 'capture\n' >> '__ACTIVITY__'
      printf '{"event":"frame_raw","id":%s,"tab":1,"width":1,"height":1,"byte_len":4,"format":"rgba8"}\n' "$id"
      printf '\000\000\000\377'
      printf '{"event":"frame","tab":1}\n'
      ;;
    *'"command":"evaluate"'*)
      printf 'evaluation\n' >> '__ACTIVITY__'
      printf '{"event":"evaluation","id":%s,"tab":1,"value":{"String":"responsive"}}\n' "$id"
      ;;
    *'"command":"ping"'*)
      printf 'ping\n' >> '__ACTIVITY__'
      printf '{"event":"pong","id":%s}\n' "$id"
      ;;
    *'"command":"shutdown"'*) exit 0 ;;
    *) printf '{"event":"accepted","id":%s}\n' "$id" ;;
  esac
done
"#.replace("__ACTIVITY__", activity.to_str().unwrap());
        std::fs::write(&executable, script).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let runtime = ServoPageRuntime::with_executable(executable, Arc::new(Offline)).unwrap();
        let key = SessionKey {
            tab: 1,
            generation: 1,
        };
        runtime.set_presented(Some(key.tab));
        runtime
            .open(PageOpen {
                key,
                url: "https://fixture.test/".parse().unwrap(),
                native_navigation: false,
                html: "<!doctype html><p>Fixture</p>".into(),
                original_html: None,
                headers: Vec::new(),
                settings: genez_domain::security::SecuritySettings::default(),
                width: 1,
                height: 1,
                local: false,
                cancelled: Arc::new(AtomicBool::new(false)),
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let wait = |predicate: &dyn Fn() -> bool| {
            while !predicate() {
                assert!(
                    Instant::now() < deadline,
                    "stalled presentation regression timed out"
                );
                thread::sleep(Duration::from_millis(2));
            }
        };
        let capture_count = || {
            std::fs::read_to_string(&activity)
                .unwrap_or_default()
                .lines()
                .filter(|line| *line == "capture")
                .count()
        };
        wait(&|| runtime.output.lock().unwrap().has_frame(key));
        assert_eq!(capture_count(), 1);
        runtime
            .input(
                key,
                PageInput::Evaluate {
                    script: "'responsive'".into(),
                },
            )
            .unwrap();
        wait(&|| {
            runtime
                .output
                .lock()
                .unwrap()
                .events
                .iter()
                .any(|event| matches!(event, PageEvent::Evaluation { .. }))
        });
        // The automatic health probe must still reach the process while no GUI
        // poll returns a capture credit. In particular, an expired frame deadline
        // cannot turn this wait into a capture/polling loop.
        wait(&|| {
            std::fs::read_to_string(&activity)
                .unwrap_or_default()
                .lines()
                .any(|line| line == "ping")
        });
        assert_eq!(capture_count(), 1);
        assert!(!runtime
            .output
            .lock()
            .unwrap()
            .events
            .iter()
            .any(|event| matches!(event, PageEvent::Error { .. })));
        let actor_input = runtime.state.lock().unwrap().actors[&key].input.clone();
        let before = actor_input.wake_generation();
        let events = runtime.poll();
        assert!(events.iter().any(
            |event| matches!(event, PageEvent::Frame { key: event_key, .. } if *event_key == key)
        ));
        assert!(actor_input.wake_generation() > before);
        wait(&|| runtime.output.lock().unwrap().has_frame(key));
        assert_eq!(
            capture_count(),
            2,
            "consumption must resume one capture, not a burst"
        );
        thread::sleep(Duration::from_millis(40));
        assert_eq!(capture_count(), 2);
        runtime.close(key);
        wait(&|| runtime.active_sessions() == 0);
    }

    #[test]
    fn empty_delta_frames_return_capture_credit_without_publishing_or_advancing_ui_revision() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("delta-worker");
        let activity = directory.path().join("activity");
        let script = r#"#!/bin/sh
printf '{"event":"ready","protocol":3,"raw_frames":true,"delta_frames":true}\n'
frame=0
while IFS= read -r line; do
  id=${line#*\"id\":}
  id=${id%%,*}
  id=${id%%\}*}
  case "$line" in
    *'"command":"open"'*)
      printf '{"event":"accepted","id":1}\n{"event":"frame","tab":1}\n' ;;
    *'"command":"snapshot_delta"'*)
      frame=$((frame+1))
      printf '%s\n' "$line" >> '__ACTIVITY__'
      case "$frame" in
        1)
          printf '{"event":"frame_delta","id":%s,"tab":1,"width":2,"height":1,"frame_id":1,"base_id":null,"byte_len":8,"format":"rgba8","rects":[{"x":0,"y":0,"width":2,"height":1}]}\n' "$id"
          printf '\021\021\021\021\021\021\021\021' ;;
        2)
          printf '{"event":"frame_delta","id":%s,"tab":1,"width":2,"height":1,"frame_id":2,"base_id":1,"byte_len":0,"format":"rgba8","rects":[]}\n' "$id" ;;
        3)
          printf '{"event":"frame_delta","id":%s,"tab":1,"width":2,"height":1,"frame_id":3,"base_id":2,"byte_len":4,"format":"rgba8","rects":[{"x":1,"y":0,"width":1,"height":1}]}\n' "$id"
          printf '\001\002\003\200' ;;
        4)
          printf '{"event":"frame_delta","id":%s,"tab":1,"width":2,"height":1,"frame_id":4,"base_id":null,"byte_len":8,"format":"rgba8","rects":[{"x":0,"y":0,"width":2,"height":1}]}\n' "$id"
          printf '\021\021\021\021\001\002\003\200' ;;
      esac ;;
    *'"command":"evaluate"'*)
      printf '{"event":"evaluation","id":%s,"tab":1,"value":{"String":"responsive"}}\n' "$id" ;;
    *'"command":"ping"'*) printf '{"event":"pong","id":%s}\n' "$id" ;;
    *'"command":"shutdown"'*) exit 0 ;;
    *) printf '{"event":"accepted","id":%s}\n' "$id" ;;
  esac
done
"#.replace("__ACTIVITY__", activity.to_str().unwrap());
        std::fs::write(&executable, script).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let runtime = ServoPageRuntime::with_executable(executable, Arc::new(Offline)).unwrap();
        let key = SessionKey {
            tab: 1,
            generation: 9,
        };
        runtime.set_presented(Some(key.tab));
        runtime
            .open(PageOpen {
                key,
                url: "https://fixture.test/".parse().unwrap(),
                native_navigation: false,
                html: "<!doctype html><p>Protocol fixture</p>".into(),
                original_html: None,
                headers: Vec::new(),
                settings: Default::default(),
                width: 2,
                height: 1,
                local: false,
                cancelled: Arc::new(AtomicBool::new(false)),
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let wait = |predicate: &dyn Fn() -> bool| {
            while !predicate() {
                assert!(
                    Instant::now() < deadline,
                    "delta actor regression timed out"
                );
                thread::sleep(Duration::from_millis(2));
            }
        };
        let captures = || {
            std::fs::read_to_string(&activity)
                .unwrap_or_default()
                .lines()
                .count()
        };
        let wait_for_frame = || {
            wait(&|| runtime.output.lock().unwrap().has_frame(key));
            runtime
                .poll()
                .into_iter()
                .find_map(|event| match event {
                    PageEvent::Frame { frame, .. } => Some(frame),
                    _ => None,
                })
                .unwrap()
        };
        let base = wait_for_frame();
        assert_eq!(base.revision, 1);
        runtime.input(key, PageInput::Snapshot).unwrap();
        wait(&|| captures() == 2);
        // This ordered response proves the actor consumed the empty delta.
        runtime
            .input(
                key,
                PageInput::Evaluate {
                    script: "'responsive'".into(),
                },
            )
            .unwrap();
        wait(&|| {
            runtime
                .output
                .lock()
                .unwrap()
                .events
                .iter()
                .any(|event| matches!(event, PageEvent::Evaluation { .. }))
        });
        assert!(!runtime
            .poll()
            .iter()
            .any(|event| matches!(event, PageEvent::Frame { .. } | PageEvent::Error { .. })));
        thread::sleep(Duration::from_millis(40));
        assert_eq!(
            captures(),
            2,
            "No invalidation means no next capture, even after an empty delta"
        );
        runtime.input(key, PageInput::Snapshot).unwrap();
        let next = wait_for_frame();
        assert_eq!(
            next.revision, 2,
            "An empty delta must not advance the UI revision"
        );
        assert_eq!(next.rgba, [17, 17, 17, 17, 1, 2, 3, 128]);
        assert_eq!(base.rgba, [17; 8]);
        assert!(next.damage.as_ref().unwrap().matches(&base, &next));
        runtime.input(key, PageInput::FullSnapshot).unwrap();
        let export = wait_for_frame();
        assert_eq!(export.revision, 3);
        assert_eq!(export.rgba, next.rgba);
        assert!(export.damage.is_none());
        let commands: Vec<serde_json::Value> = std::fs::read_to_string(activity)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(commands[2]["base_id"], 2);
        assert_eq!(commands[3].get("base_id"), Some(&serde_json::Value::Null));
        runtime.close(key);
        let active = runtime.active.clone();
        drop(runtime);
        assert_eq!(active.load(Ordering::Acquire), 0);
    }

    #[test]
    fn input_and_response_wakes_survive_the_check_to_sleep_race() {
        for enqueue_input in [true, false] {
            let mailbox = Arc::new(InputMailbox::default());
            let owner = mailbox.clone();
            let (checked, ready) = std::sync::mpsc::sync_channel(1);
            let (finished, done) = std::sync::mpsc::sync_channel(1);
            let worker = thread::spawn(move || {
                let observed = owner.wake_generation();
                checked.send(()).unwrap();
                owner.wait_for_work(observed, Duration::from_secs(5));
                finished.send(owner.pop()).unwrap();
            });
            ready.recv_timeout(Duration::from_secs(1)).unwrap();
            if enqueue_input {
                mailbox.push(PageInput::Snapshot).unwrap();
            } else {
                // A decoded frame or a shutdown wakes an empty inbox too.
                mailbox.wake();
            }
            let result = done.recv_timeout(Duration::from_secs(1)).unwrap();
            assert_eq!(result.is_some(), enqueue_input);
            worker.join().unwrap();
        }
    }

    #[test]
    fn publishing_wakes_the_gui_after_releasing_the_output_lock() {
        let output = Arc::new(Mutex::new(Output::default()));
        let weak = Arc::downgrade(&output);
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = calls.clone();
        output.lock().unwrap().waker = Some(Arc::new(move || {
            assert!(weak.upgrade().unwrap().try_lock().is_ok());
            observed.fetch_add(1, Ordering::SeqCst);
        }));
        emit(
            &output,
            PageEvent::Title {
                key: SessionKey {
                    tab: 1,
                    generation: 1,
                },
                title: "Ready".into(),
            },
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(output.lock().unwrap().events.len(), 1);
    }

    #[test]
    fn root_scroll_replaces_only_adjacent_seeks() {
        let mailbox = InputMailbox::default();
        for position in [0.25, 0.75] {
            mailbox.push(PageInput::SeekRoot { position }).unwrap();
        }
        mailbox.push(PageInput::Focus { focused: false }).unwrap();
        mailbox.push(PageInput::SeekRoot { position: 1.0 }).unwrap();
        assert!(matches!(
            mailbox.pop(),
            Some(PageInput::SeekRoot { position: 0.75 })
        ));
        assert!(matches!(
            mailbox.pop(),
            Some(PageInput::Focus { focused: false })
        ));
        assert!(matches!(
            mailbox.pop(),
            Some(PageInput::SeekRoot { position: 1.0 })
        ));
        assert!(!mailbox.has_pending());
    }

    #[test]
    fn root_document_replacement_drops_pending_old_pixels_and_scroll_only_for_its_session() {
        let mut output = Output::default();
        let key = SessionKey {
            tab: 1,
            generation: 1,
        };
        let sibling = SessionKey {
            tab: 2,
            generation: 1,
        };
        for key in [key, sibling] {
            output.push(test_frame(key));
            output.push(PageEvent::RootScroll { key, scroll: None });
        }
        let now = Instant::now();
        for revision in 1..=2 {
            output
                .feedback
                .entry(key)
                .or_default()
                .receive(revision, now);
        }
        output.push(PageEvent::DocumentStarted { key });
        assert!(output.capture_credit(key, now));
        output.push(PageEvent::Load {
            key,
            complete: true,
        });
        assert!(!output.has_frame(key));
        assert!(output.has_frame(sibling));
        assert!(
            matches!(output.events.front(),Some(PageEvent::RootScroll {key,..}) if *key==sibling)
        );
        assert!(matches!(
            output.events.get(1),
            Some(PageEvent::DocumentStarted { .. })
        ));
        assert_eq!(output.events.len(), 3);
    }

    #[test]
    fn stalled_startup_coalesces_mouse_and_viewport_without_losing_clicks_or_keys() {
        let inputs = InputMailbox::default();
        inputs
            .push(PageInput::Pointer {
                x: 11.0,
                y: 12.0,
                action: PointerAction::Down,
            })
            .unwrap();
        inputs
            .push(PageInput::Key {
                key: "Enter".into(),
                down: true,
            })
            .unwrap();
        for index in 0..10_000 {
            inputs
                .push(PageInput::Pointer {
                    x: index as f32,
                    y: 20.0,
                    action: PointerAction::Move,
                })
                .unwrap();
            inputs
                .push(PageInput::Resize {
                    width: 800 + index % 100,
                    height: 600,
                })
                .unwrap();
            inputs.push(PageInput::Snapshot).unwrap();
        }
        inputs
            .push(PageInput::Pointer {
                x: 21.0,
                y: 22.0,
                action: PointerAction::Up,
            })
            .unwrap();
        inputs
            .push(PageInput::Key {
                key: "Enter".into(),
                down: false,
            })
            .unwrap();
        let mut discrete = Vec::new();
        let mut viewport = Vec::new();
        let mut count = 0;
        while let Some(input) = inputs.pop() {
            count += 1;
            match input {
                PageInput::Pointer { action, x, y } if action != PointerAction::Move => {
                    discrete.push(format!("{action:?}:{x}:{y}"));
                }
                PageInput::Key { key, down } => discrete.push(format!("{key}:{down}")),
                PageInput::Resize { width, height } => viewport.push((width, height)),
                _ => {}
            }
        }
        assert!(count <= INPUT_CAPACITY);
        assert_eq!(viewport, [(899, 600)]);
        assert_eq!(
            discrete,
            ["Down:11:12", "Enter:true", "Up:21:22", "Enter:false"]
        );
    }

    #[test]
    fn discrete_overload_is_bounded_and_never_silently_discards_input() {
        let inputs = InputMailbox::default();
        for index in 0..INPUT_CAPACITY {
            inputs
                .push(PageInput::Text {
                    text: index.to_string(),
                })
                .unwrap();
        }
        assert!(inputs.push(PageInput::Reload).is_err());
        for index in 0..INPUT_CAPACITY {
            assert!(
                matches!(inputs.pop(), Some(PageInput::Text { text }) if text == index.to_string())
            );
        }
        assert!(inputs.pop().is_none());
        inputs.push(PageInput::Reload).unwrap();

        let inputs = InputMailbox::default();
        for _ in 0..7 {
            inputs
                .push(PageInput::Evaluate {
                    script: "x".repeat(256 * 1024),
                })
                .unwrap();
        }
        assert!(inputs
            .push(PageInput::Evaluate {
                script: "x".repeat(256 * 1024),
            })
            .is_err());
    }

    #[test]
    fn wheel_bursts_keep_the_complete_delta_and_click_boundaries() {
        let inputs = InputMailbox::default();
        for _ in 0..1_000 {
            inputs
                .push(PageInput::Scroll {
                    x: 30.0,
                    y: 40.0,
                    dx: 0.0,
                    dy: 12.0,
                })
                .unwrap();
        }
        inputs
            .push(PageInput::Pointer {
                x: 30.0,
                y: 40.0,
                action: PointerAction::Down,
            })
            .unwrap();
        inputs
            .push(PageInput::Scroll {
                x: 30.0,
                y: 40.0,
                dx: 0.0,
                dy: -12.0,
            })
            .unwrap();
        assert!(matches!(
            inputs.pop(),
            Some(PageInput::Scroll { dy: 12000.0, .. })
        ));
        assert!(matches!(
            inputs.pop(),
            Some(PageInput::Pointer {
                action: PointerAction::Down,
                ..
            })
        ));
        assert!(matches!(
            inputs.pop(),
            Some(PageInput::Scroll { dy: -12.0, .. })
        ));
        assert!(inputs.pop().is_none());
    }

    #[test]
    fn resize_context_before_a_click_survives_later_window_resizing() {
        let inputs = InputMailbox::default();
        inputs
            .push(PageInput::Resize {
                width: 800,
                height: 600,
            })
            .unwrap();
        inputs
            .push(PageInput::Pointer {
                x: 790.0,
                y: 10.0,
                action: PointerAction::Down,
            })
            .unwrap();
        inputs
            .push(PageInput::Resize {
                width: 900,
                height: 600,
            })
            .unwrap();
        inputs
            .push(PageInput::Resize {
                width: 1000,
                height: 600,
            })
            .unwrap();
        inputs
            .push(PageInput::Pointer {
                x: 990.0,
                y: 10.0,
                action: PointerAction::Up,
            })
            .unwrap();
        assert!(matches!(
            inputs.pop(),
            Some(PageInput::Resize { width: 800, .. })
        ));
        assert!(matches!(
            inputs.pop(),
            Some(PageInput::Pointer {
                action: PointerAction::Down,
                x: 790.0,
                ..
            })
        ));
        assert!(matches!(
            inputs.pop(),
            Some(PageInput::Resize { width: 1000, .. })
        ));
        assert!(matches!(
            inputs.pop(),
            Some(PageInput::Pointer {
                action: PointerAction::Up,
                x: 990.0,
                ..
            })
        ));
        assert!(inputs.pop().is_none());
    }

    #[test]
    fn close_and_shutdown_bypass_a_full_input_mailbox_without_waiting_for_servo() {
        struct Offline;
        impl NetworkPort for Offline {
            fn fetch(
                &self,
                _: &genez_application::FetchRequest,
            ) -> Result<genez_application::FetchResponse, String> {
                Err("offline test".into())
            }
        }
        let runtime =
            ServoPageRuntime::with_executable(std::env::current_exe().unwrap(), Arc::new(Offline))
                .unwrap();
        let key = SessionKey {
            tab: 9,
            generation: 2,
        };
        let inputs = Arc::new(InputMailbox::default());
        for index in 0..INPUT_CAPACITY {
            inputs
                .push(PageInput::Text {
                    text: index.to_string(),
                })
                .unwrap();
        }
        let stop = Arc::new(AtomicBool::new(false));
        let shutdown = runtime.shutdown.clone();
        runtime.state.lock().unwrap().actors.insert(
            key,
            Actor {
                input: inputs.clone(),
                stop: stop.clone(),
                done: Arc::new(AtomicBool::new(false)),
            },
        );
        let (completed, completion) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            runtime.close(key);
            assert!(runtime.input(key, PageInput::Reload).is_err());
            drop(runtime);
            completed.send(()).unwrap();
        });
        completion
            .recv_timeout(Duration::from_secs(1))
            .expect("close waited for a full native input queue");
        worker.join().unwrap();
        assert!(stop.load(Ordering::Acquire));
        assert!(shutdown.load(Ordering::Acquire));
        assert_eq!(inputs.0.lock().unwrap().len(), INPUT_CAPACITY);
    }

    #[test]
    fn closed_generations_reject_late_events_and_keep_newer_sessions_alive() {
        let mut output = Output::default();
        let closed = SessionKey {
            tab: 7,
            generation: 4,
        };
        let next = SessionKey {
            tab: 7,
            generation: 5,
        };
        output.push(test_frame(closed));
        output.remove(closed);
        for generation in 0..=closed.generation {
            let old = SessionKey {
                tab: closed.tab,
                generation,
            };
            output.push(test_frame(old));
            output.push(PageEvent::Title {
                key: old,
                title: "late title".into(),
            });
            output.push(PageEvent::Error {
                key: old,
                message: "late worker error".into(),
            });
        }
        assert!(output.frames.is_empty());
        assert!(output.events.is_empty());
        output.push(test_frame(next));
        output.push(PageEvent::Title {
            key: next,
            title: "current".into(),
        });
        output.remove(SessionKey {
            tab: 7,
            generation: 2,
        });
        assert!(
            output.has_frame(next),
            "closing an older session must preserve its replacement"
        );
        assert_eq!(output.closed[&7], 4);
        assert_eq!(output.events.len(), 1);

        let mut bounded = Output::default();
        for tab in 0..MAX_GENERATIONS as u64 {
            bounded.remove(SessionKey { tab, generation: 1 });
        }
        assert_eq!(bounded.closed.len(), MAX_GENERATIONS);
        assert!(!bounded.can_remove(SessionKey {
            tab: MAX_GENERATIONS as u64,
            generation: 1
        }));
        bounded.remove(SessionKey {
            tab: 0,
            generation: 2,
        });
        assert_eq!(bounded.closed.len(), MAX_GENERATIONS);
        assert_eq!(bounded.closed[&0], 2);
    }

    #[test]
    fn newer_frames_replace_only_the_same_tab_and_late_frames_cannot_evict_a_credit() {
        let mut output = Output::default();
        for tab in 1..=MAX_PAGES as u64 {
            output.push(test_frame(SessionKey { tab, generation: 1 }));
        }
        let old = SessionKey {
            tab: 1,
            generation: 1,
        };
        let next = SessionKey {
            tab: 1,
            generation: 2,
        };
        output.push(test_frame(next));
        output.push(test_frame(old));
        assert_eq!(output.frames.len(), MAX_PAGES);
        assert!(!output.has_frame(old));
        assert!(output.has_frame(next));
        for tab in 2..=MAX_PAGES as u64 {
            assert!(output.has_frame(SessionKey { tab, generation: 1 }));
        }
    }

    #[test]
    fn a_script_recovery_survives_event_pressure_until_the_document_changes() {
        let mut output = Output::default();
        let key = SessionKey {
            tab: 1,
            generation: 1,
        };
        for delayed in [true, false] {
            output.push(PageEvent::ScriptDelayed { key, delayed });
        }
        for _ in 0..EVENT_CAPACITY * 2 {
            output.push(PageEvent::Evaluation {
                key,
                value: "true".into(),
            });
        }
        assert_eq!(output.events.len(), EVENT_CAPACITY);
        assert!(matches!(
            output.events.front(),
            Some(PageEvent::ScriptDelayed { delayed: false, .. })
        ));
        output.push(PageEvent::DocumentStarted { key });
        assert!(!output
            .events
            .iter()
            .any(|e| matches!(e, PageEvent::ScriptDelayed { .. })));
    }

    #[test]
    fn bounds_frames_across_closed_generations_when_presentation_stalls() {
        let mut output = Output::default();
        for generation in 0..1_000 {
            let key = SessionKey { tab: 1, generation };
            output.push(PageEvent::Frame {
                key,
                frame: Arc::new(PageFrame {
                    width: 1,
                    height: 1,
                    rgba: vec![0, 0, 0, 255],
                    revision: generation,
                    damage: None,
                }),
            });
            output.push(PageEvent::Title {
                key,
                title: "Title".into(),
            });
        }
        assert_eq!(
            output.frames.len(),
            1,
            "only the latest generation of one tab retains a credit"
        );
        assert_eq!(output.events.len(), EVENT_CAPACITY);
        let key = SessionKey {
            tab: 1,
            generation: 999,
        };
        output.push(PageEvent::Title {
            key,
            title: "New title".into(),
        });
        assert_eq!(
            output
                .events
                .iter()
                .filter(|event| event.key() == key)
                .count(),
            1
        );
    }

    #[test]
    fn audit_bursts_never_displace_pending_page_results() {
        use genez_domain::analysis::{AnalysisEvent, EventKind, EventOutcome};
        let key = SessionKey {
            tab: 1,
            generation: 1,
        };
        let audit = || PageEvent::Audit {
            key,
            event: AnalysisEvent {
                sequence: 0,
                tab_id: key.tab,
                domain: "example.test".into(),
                kind: EventKind::Request,
                outcome: EventOutcome::Observed,
                resource: String::new(),
                detail: String::new(),
                bytes: 0,
            },
        };
        let mut out = Output::default();
        for n in 0..EVENT_CAPACITY {
            out.push(PageEvent::Evaluation {
                key,
                value: n.to_string(),
            });
        }
        for _ in 0..EVENT_CAPACITY {
            out.push(audit());
        }
        assert_eq!(out.events.len(), EVENT_CAPACITY);
        for (n, event) in out.events.iter().enumerate() {
            assert!(
                matches!(event, PageEvent::Evaluation { value, .. } if value == &n.to_string())
            );
        }
        out.events.pop_back();
        out.push(audit());
        out.push(PageEvent::Title {
            key,
            title: "latest".into(),
        });
        assert!(matches!(out.events.back(), Some(PageEvent::Title { .. })));
        assert!(!out
            .events
            .iter()
            .any(|e| matches!(e, PageEvent::Audit { .. })));
    }

    #[test]
    fn terminal_errors_survive_a_saturated_event_queue() {
        let key = SessionKey {
            tab: 1,
            generation: 1,
        };
        let mut out = Output::default();
        out.push(test_frame(key));
        out.push(PageEvent::Error {
            key,
            message: "crash".into(),
        });
        for generation in 0..500 {
            out.push(PageEvent::Title {
                key: SessionKey { tab: 2, generation },
                title: "flood".into(),
            });
        }
        out.push(test_frame(key));
        assert!(out.terminal.contains_key(&key));
        assert!(!out.frames.contains_key(&key));
        out.remove(key);
        assert!(out.terminal.is_empty());
    }
}
