//! Serial disk worker. Frames only replace a bounded, coalesced session slot.
use genez_application::profiles::{
    BrowserProfile, Favorite, ProfileCatalog, ProfileDeletion, ProfileId, ProfileLease,
    ProfileSecret, ProfileStore, SessionSnapshot,
};
use genez_application::site_cookies::SavedCookies;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

pub enum Command {
    Flush(u64),
    Lock,
    Checkpoint,
    TabLayout(ProfileId, genez_application::TabLayoutPreferences),
    Load,
    Create(String),
    Delete {
        id: ProfileId,
    },
    Save {
        profile: BrowserProfile,
        default: bool,
        launch: bool,
    },
    Unlock {
        id: ProfileId,
        secret: ProfileSecret,
    },
    ConfigureReset {
        proofs: Vec<(ProfileId, ProfileSecret)>,
        pattern: Option<ProfileSecret>,
    },
    Protect {
        profile: BrowserProfile,
        default: bool,
        secret: Option<ProfileSecret>,
    },
    Shutdown,
}
impl Command {
    /// Changes to the network or protection settings retire the active runtime.
    /// The history switch is applied live and must keep its current session.
    pub fn starts_browser(&self, active: Option<&BrowserProfile>) -> bool {
        match self {
            Self::Save { launch: true, .. } => true,
            Self::Save { profile, .. } | Self::Protect { profile, .. } => active.is_some_and(|p| {
                if p.id != profile.id {
                    return false;
                }
                let mut current = p.settings.clone();
                current.history_disabled = profile.settings.history_disabled;
                p.network != profile.network || current != profile.settings
            }),
            _ => false,
        }
    }
}

pub enum Event {
    Flushed(u64, Result<(), String>),
    Catalog(ProfileCatalog),
    LayoutSaved(ProfileId, genez_application::TabLayoutPreferences),
    Deleted {
        id: ProfileId,
        outcome: ProfileDeletion,
    },
    Launched {
        catalog: ProfileCatalog,
        profile: Box<BrowserProfile>,
        session: SessionSnapshot,
        cookies: SavedCookies,
        favorites: Vec<Favorite>,
        recover: bool,
    },
    Error(String),
    Stopped,
    Reset,
}
type FavoritePending = Arc<Mutex<Option<(ProfileId, Vec<Favorite>)>>>;
type CookiePending = Arc<Mutex<Option<(ProfileId, SavedCookies)>>>;
type Pending = Arc<Mutex<Option<(ProfileId, SessionSnapshot)>>>;
pub struct ProfileService {
    commands: mpsc::SyncSender<Command>,
    events: mpsc::Receiver<Event>,
    pending: Pending,
    cookie_pending: CookiePending,
    favorite_pending: FavoritePending,
    checkpoint_queued: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl ProfileService {
    pub fn new(
        store: Arc<dyn ProfileStore>,
        wake: Arc<dyn Fn() + Send + Sync>,
        restart: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        let (commands, rx) = mpsc::sync_channel(16);
        let (tx, events) = mpsc::channel();
        let pending: Pending = Arc::new(Mutex::new(None));
        let slot = pending.clone();
        let cookie_pending: CookiePending = Default::default();
        let cookie_slot = cookie_pending.clone();
        let favorite_pending: FavoritePending = Default::default();
        let favorite_slot = favorite_pending.clone();
        let checkpoint_queued = Arc::new(AtomicBool::new(false));
        let queued = checkpoint_queued.clone();
        let worker = std::thread::Builder::new()
            .name("genez-profile-io".into())
            .spawn(move || {
                ProfileWorker {
                    store,
                    wake,
                    rx,
                    tx,
                    slot,
                    cookie_slot,
                    favorite_slot,
                    queued,
                    restart,
                }
                .run()
            })
            .map_err(|error| error.to_string())?;
        let service = Self {
            commands,
            events,
            pending,
            cookie_pending,
            favorite_pending,
            checkpoint_queued,
            worker: Some(worker),
        };
        service.send(Command::Load)?;
        Ok(service)
    }
    pub fn send(&self, command: Command) -> Result<(), String> {
        self.commands
            .try_send(command)
            .map_err(|_| "Le service de profils est occupé ou arrêté. Réessayez.".into())
    }
    pub fn poll(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }
    pub fn stopped(&self) -> bool {
        self.worker
            .as_ref()
            .is_none_or(|worker| worker.is_finished())
    }
    pub fn checkpoint(&self, id: ProfileId, session: SessionSnapshot) {
        if let Ok(mut pending) = self.pending.lock() {
            *pending = Some((id, session));
            drop(pending);
            if !self.checkpoint_queued.swap(true, Ordering::AcqRel)
                && self.commands.try_send(Command::Checkpoint).is_err()
            {
                // A full queue already contains work that will flush the slot.
                self.checkpoint_queued.store(false, Ordering::Release);
            }
        }
    }
    pub fn checkpoint_cookies(&self, id: ProfileId, cookies: SavedCookies) {
        if let Ok(mut slot) = self.cookie_pending.lock() {
            *slot = Some((id, cookies));
            drop(slot);
            if !self.checkpoint_queued.swap(true, Ordering::AcqRel)
                && self.commands.try_send(Command::Checkpoint).is_err()
            {
                self.checkpoint_queued.store(false, Ordering::Release);
            }
        }
    }
    pub fn checkpoint_favorites(&self, id: ProfileId, items: Vec<Favorite>) {
        if let Ok(mut slot) = self.favorite_pending.lock() {
            *slot = Some((id, items));
            drop(slot);
            if !self.checkpoint_queued.swap(true, Ordering::AcqRel)
                && self.commands.try_send(Command::Checkpoint).is_err()
            {
                self.checkpoint_queued.store(false, Ordering::Release);
            }
        }
    }
    pub fn discard_pending(&self) {
        if let Ok(mut pending) = self.favorite_pending.lock() {
            pending.take();
        }
        if let Ok(mut pending) = self.cookie_pending.lock() {
            pending.take();
        }
        if let Ok(mut pending) = self.pending.lock() {
            pending.take();
        }
    }
    pub fn shutdown(&mut self) -> Result<(), String> {
        self.send(Command::Shutdown)?;
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let mut failure = None;
        while let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) {
            match self.events.recv_timeout(remaining) {
                Ok(Event::Stopped | Event::Reset) => {
                    if let Some(worker) = self.worker.take() {
                        let _ = worker.join();
                    }
                    return failure.map_or(Ok(()), Err);
                }
                Ok(Event::Error(error)) => {
                    failure.get_or_insert(error);
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        Err(failure
            .unwrap_or_else(|| "La dernière sauvegarde de session n’a pas été confirmée.".into()))
    }
}
impl Drop for ProfileService {
    fn drop(&mut self) {
        let _ = self.commands.try_send(Command::Shutdown);
        // Never block the UI on a potentially stalled filesystem.
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.is_finished())
        {
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }
}

type ActiveProfile = Option<(BrowserProfile, Box<dyn ProfileLease>)>;

struct ProfileWorker {
    store: Arc<dyn ProfileStore>,
    wake: Arc<dyn Fn() + Send + Sync>,
    rx: mpsc::Receiver<Command>,
    tx: mpsc::Sender<Event>,
    slot: Pending,
    cookie_slot: CookiePending,
    favorite_slot: FavoritePending,
    queued: Arc<AtomicBool>,
    restart: Arc<AtomicBool>,
}

impl ProfileWorker {
    fn run(self) {
        let Self {
            store,
            wake,
            rx,
            tx,
            slot,
            cookie_slot,
            favorite_slot,
            queued,
            restart,
        } = self;
        let mut active: ActiveProfile = None;
        let mut last_error = None;
        let mut recovery_pending = false;
        loop {
            // Sleep indefinitely while idle. Only a changed address
            // wakes this worker; a short debounce coalesces redirects.
            let command = match rx.recv() {
                Ok(Command::Checkpoint) => {
                    let deadline = std::time::Instant::now() + Duration::from_millis(300);
                    loop {
                        if std::time::Instant::now() >= deadline {
                            break None;
                        }
                        let remaining =
                            deadline.saturating_duration_since(std::time::Instant::now());
                        match rx.recv_timeout(remaining) {
                            Ok(Command::Checkpoint) => continue,
                            Ok(command) => break Some(command),
                            Err(mpsc::RecvTimeoutError::Timeout) => break None,
                            Err(mpsc::RecvTimeoutError::Disconnected) => {
                                break Some(Command::Shutdown)
                            }
                        }
                    }
                }
                Ok(command) => Some(command),
                Err(_) => Some(Command::Shutdown),
            };
            // Reset before taking the slot: a checkpoint arriving
            // during disk I/O must enqueue the next wake, not get lost.
            queued.store(false, Ordering::Release);
            let purge = matches!(&command, Some(Command::Save { profile, .. })
                if profile.settings.history_disabled
                    && active.as_ref().is_some_and(|(p, _)| p.id == profile.id));
            if purge {
                if let Ok(mut pending) = slot.lock() {
                    pending.take();
                }
            }
            let flush_result = if matches!(&command, Some(Command::Unlock { .. })) {
                Ok(())
            } else {
                flush_all(
                    &slot,
                    &cookie_slot,
                    &favorite_slot,
                    &active,
                    &mut recovery_pending,
                )
            };
            if let Some(Command::Flush(rev)) = &command {
                let _ = tx.send(Event::Flushed(*rev, flush_result));
                wake();
                continue;
            }
            if let Err(error) = &flush_result {
                if last_error.as_ref() != Some(error) {
                    let _ = tx.send(Event::Error(error.clone()));
                    wake();
                    last_error = Some(error.clone());
                }
            } else {
                last_error = None;
            }
            let Some(command) = command else { continue };
            if matches!(command, Command::Checkpoint) {
                continue;
            }
            let launching = command.starts_browser(active.as_ref().map(|(p, _)| p));
            let forgetting_current = matches!(&command, Command::Save { profile, .. }
                        if !profile.restore_tabs && active.as_ref().is_some_and(|(current, _)| current.id == profile.id));
            if launching && flush_result.is_err() && !forgetting_current {
                let _ = tx.send(Event::Error("Relance annulée : les derniers onglets n’ont pas pu être sauvegardés. Vérifiez le stockage avant de réessayer.".into()));
                wake();
                continue;
            }
            if matches!(command, Command::Lock) && flush_result.is_err() {
                // Keep the unclean marker for recovery, but never retain the key
                // merely because the disk is unavailable.
                drop(active.take());
                store.forget_unlocked_profiles();
                if let Ok(mut slot) = slot.lock() {
                    slot.take();
                }
                if let Ok(mut slot) = cookie_slot.lock() {
                    slot.take();
                }
                if let Ok(mut slot) = favorite_slot.lock() {
                    slot.take();
                }
                if let Ok(catalog) = store.load_catalog() {
                    let _ = tx.send(Event::Catalog(catalog));
                }
                let _ = tx.send(Event::Error(
                    "Profil verrouillé. La dernière sauvegarde a échoué.".into(),
                ));
                wake();
                continue;
            }
            // Closing the chooser or locking before a choice must not turn
            // an interrupted session into an automatic restore on next launch.
            if recovery_pending && matches!(command, Command::Lock | Command::Shutdown) {
                drop(active.take());
            }
            if matches!(command, Command::Shutdown) {
                // Closing must report its own final flush even when
                // the UI already consumed the identical autosave error.
                if let Err(error) = flush_result {
                    let _ = tx.send(Event::Error(error));
                } else if let Some((_, lease)) = &active {
                    if let Err(e) = lease.finish_session() {
                        let _ = tx.send(Event::Error(e));
                    }
                }
                drop(active.take());
                store.forget_unlocked_profiles();
                let _ = tx.send(Event::Stopped);
                wake();
                break;
            }
            let was_unlock = matches!(&command, Command::Unlock { .. });
            let result = apply_command(command, &mut active, store.as_ref());
            if let Ok(Event::Launched { recover, .. }) = &result {
                recovery_pending = *recover;
            }
            if matches!(result, Ok(Event::Reset)) {
                // The window can see the authenticated request before it polls the event.
                // Only the worker which authorized it may relaunch this installation.
                restart.store(true, Ordering::Release);
                if let Ok(mut pending) = cookie_slot.lock() {
                    pending.take();
                }
                store.forget_unlocked_profiles();
                if let Ok(mut pending) = slot.lock() {
                    pending.take();
                }
                drop(active.take());
                let _ = tx.send(Event::Reset);
                wake();
                break;
            }
            if was_unlock {
                if let Err(error) = flush_all(
                    &slot,
                    &cookie_slot,
                    &favorite_slot,
                    &active,
                    &mut recovery_pending,
                ) {
                    let _ = tx.send(Event::Error(error));
                }
            }
            let _ = tx.send(result.unwrap_or_else(Event::Error));
            wake();
        }
    }
}
fn apply_command(
    command: Command,
    active: &mut ActiveProfile,
    store: &dyn ProfileStore,
) -> Result<Event, String> {
    match command {
        Command::Lock => {
            let finished = active
                .take()
                .map(|(_, lease)| lease.finish_session())
                .transpose();
            store.forget_unlocked_profiles();
            finished?;
            Ok(Event::Catalog(store.load_catalog()?))
        }
        Command::Load => Ok(Event::Catalog(store.load_catalog()?)),
        Command::TabLayout(id, layout) => {
            layout.validate()?;
            let (current, _) = active
                .as_mut()
                .filter(|(p, _)| p.id == id)
                .ok_or("Le profil actif a changé.")?;
            let mut profile = current.clone();
            profile.tab_layout = layout;
            store.update_profile(profile)?;
            current.tab_layout = layout;
            Ok(Event::LayoutSaved(id, layout))
        }
        Command::Create(name) => Ok(Event::Catalog(store.create_profile(&name)?)),
        Command::Delete { id } => {
            if active.as_ref().is_some_and(|(profile, _)| profile.id == id) {
                return Err("Le profil actif ne peut pas être supprimé. Lancez un autre profil avant de le supprimer.".into());
            }
            // Re-read disk state: a placeholder received by
            // an older UI frame cannot authorize deletion.
            let catalog = store.load_catalog()?;
            let profile = catalog.profile(&id).ok_or("Profil inconnu.")?;
            if profile.locked {
                return Err("Déverrouillez ce profil avant de le supprimer.".into());
            }
            // The store atomically owns the target lease
            // and catalogue transaction. Taking another
            // lease here would self-conflict with deletion.
            let outcome = store.delete_profile(&id)?;
            Ok(Event::Deleted { id, outcome })
        }
        Command::Unlock { id, secret } => match store.submit_unlock(&id, &secret)? {
            genez_application::profiles::UnlockOutcome::Unlocked(c) => Ok(Event::Catalog(c)),
            genez_application::profiles::UnlockOutcome::Reset => Ok(Event::Reset),
        },
        Command::ConfigureReset { proofs, pattern } => Ok(Event::Catalog(
            store.configure_reset(&proofs, pattern.as_ref())?,
        )),
        ref update @ (Command::Protect {
            ref profile,
            default,
            ..
        }
        | Command::Save {
            ref profile,
            default,
            ..
        }) => {
            let launch = update.starts_browser(active.as_ref().map(|(profile, _)| profile));
            let same = active
                .as_ref()
                .is_some_and(|(current, _)| current.id == profile.id);
            // Editing must also respect the profile lease: a
            // failed launch must never clear another window's session.
            let target = if same {
                None
            } else {
                Some(store.lock_profile(&profile.id)?)
            };
            // The profile form may have been drafted before the last resize.
            let mut submitted = profile.clone();
            if let Some((current, _)) = active.as_ref().filter(|(p, _)| p.id == profile.id) {
                submitted.tab_layout = current.tab_layout;
            }
            let mut catalog = if let Command::Protect { secret, .. } = update {
                store.protect_profile(submitted, secret.as_ref())?
            } else {
                store.update_profile(submitted)?
            };
            if default {
                catalog = store.set_default_profile(&profile.id)?;
            }
            let profile = catalog
                .profile(&profile.id)
                .ok_or("Profil indisponible.")?
                .clone();
            if launch {
                let lease = target
                    .as_ref()
                    .map(|lease| lease.as_ref())
                    .or_else(|| active.as_ref().map(|(_, lease)| lease.as_ref()))
                    .ok_or("Verrou du profil indisponible.")?;
                let favorites = lease.read_favorites()?.unwrap_or_else(Favorite::defaults);
                let cookies = lease.read_cookies()?;
                let session = if profile.restore_tabs && !profile.settings.history_disabled {
                    lease.read_session()?.unwrap_or_default()
                } else {
                    lease.clear_session()?;
                    SessionSnapshot::default()
                };
                let recover = lease.begin_session()?
                    && !same
                    && session.tabs.iter().any(|tab| tab.address().is_some());
                if !same {
                    if let Some((_, previous)) = active.as_ref() {
                        previous.finish_session()?;
                    }
                }
                let lease = match target {
                    Some(lease) => lease,
                    None => active.take().ok_or("Profil actif indisponible.")?.1,
                };
                let old = active.replace((profile.clone(), lease));
                if let Some((previous, old_lease)) = old {
                    drop(old_lease);
                    if previous.id != profile.id {
                        store.forget_profile_key(&previous.id);
                        catalog = store.load_catalog()?;
                    }
                }
                Ok(Event::Launched {
                    catalog,
                    profile: Box::new(profile),
                    session,
                    cookies,
                    favorites,
                    recover,
                })
            } else {
                if let Some((current, lease)) = active.as_mut() {
                    if current.id == profile.id {
                        if profile.restore_tabs
                            && !profile.settings.history_disabled
                            && (!current.restore_tabs || current.settings.history_disabled)
                        {
                            lease.begin_session()?;
                        }
                        *current = profile;
                    }
                }
                Ok(Event::Catalog(catalog))
            }
        }
        Command::Flush(_) | Command::Checkpoint | Command::Shutdown => unreachable!(),
    }
}

fn flush_all(
    slot: &Pending,
    cookies: &CookiePending,
    favorites: &FavoritePending,
    active: &ActiveProfile,
    recovery_pending: &mut bool,
) -> Result<(), String> {
    let items = favorites
        .lock()
        .map_err(|_| "Favoris indisponibles.")?
        .take();
    if let (Some((id, items)), Some((profile, lease))) = (items, active) {
        if profile.id == id {
            if let Err(error) = lease.write_favorites(&items) {
                if let Ok(mut pending) = favorites.lock() {
                    pending.get_or_insert((id, items));
                }
                return Err(error);
            }
        }
    }
    let tabs = flush(slot, active, recovery_pending);
    let pending = cookies.lock().map_err(|_| "Cookies indisponibles.")?.take();
    if let (Some((id, saved)), Some((profile, lease))) = (pending, active) {
        if profile.id == id {
            if let Err(error) = lease.write_cookies(&saved) {
                if let Ok(mut slot) = cookies.lock() {
                    slot.get_or_insert((id, saved));
                }
                return Err(error);
            }
        }
    }
    tabs
}
fn flush(
    slot: &Pending,
    active: &ActiveProfile,
    recovery_pending: &mut bool,
) -> Result<(), String> {
    let pending = slot
        .lock()
        .map_err(|_| "Sauvegarde de session indisponible.".to_string())?
        .take();
    if let (Some((id, session)), Some((profile, lease))) = (pending, active) {
        if id == profile.id && profile.restore_tabs && !profile.settings.history_disabled {
            if let Err(error) = lease.checkpoint_session(&session) {
                let mut pending = slot
                    .lock()
                    .map_err(|_| "Sauvegarde de session indisponible.".to_string())?;
                if pending.is_none() {
                    *pending = Some((id, session));
                }
                return Err(error);
            }
            *recovery_pending = false;
        }
    }
    Ok(())
}
