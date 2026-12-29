#![cfg(unix)]
//! Real JSON storage and the production I/O worker; no desktop session or HOME.
use crate::profile_service::{Command, Event, ProfileService};
use genez_application::profiles::{
    BrowserProfile, PatternSecret, ProfileCatalog, ProfileDeletion, ProfileId, ProfileProtection,
    ProfileStore, SessionSnapshot, SessionTab,
};
use genez_infrastructure::JsonProfileStore;
use std::{
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

static TEMPORARY_ID: AtomicU64 = AtomicU64::new(0);
struct TestDirectory(PathBuf);
impl TestDirectory {
    fn new() -> Self {
        use std::os::unix::fs::DirBuilderExt;
        for _ in 0..64 {
            let id = TEMPORARY_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("genez-profile-service-{}-{id}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("temporary profile directory: {error}"),
            }
        }
        panic!("could not allocate a private temporary profile directory");
    }
    fn store(&self) -> Arc<JsonProfileStore> {
        Arc::new(JsonProfileStore::for_test(self.0.join("genez")).unwrap())
    }
}

#[test]
fn worker_protects_unlocks_restores_and_relocks_a_pattern_profile_when_switching() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let mut service = worker(store.clone());
    let profile = catalog(&service).profiles.remove(0);
    let id = profile.id.clone();
    service
        .send(Command::Protect {
            profile,
            default: true,
            secret: Some(PatternSecret::new(vec![0, 1, 2, 3, 7, 11, 15]).unwrap()),
        })
        .unwrap();
    let protected = catalog(&service).profile(&id).unwrap().clone();
    assert_eq!(protected.protection, ProfileProtection::Pattern);
    launch(&service, protected, false);
    let mut expected = snapshot("https://private.example.test/profile-tabs", 1);
    expected.groups.push(genez_application::SessionGroup {
        start: 0,
        count: 2,
        name: "Dossier confidentiel".into(),
        color: [25, 171, 209],
        collapsed: true,
    });
    service.checkpoint(id.clone(), expected.clone());
    service.shutdown().unwrap();
    let mut service = worker(store.clone());
    let locked = catalog(&service);
    assert!(locked.profile(&id).unwrap().locked);
    service
        .send(Command::Save {
            profile: locked.profile(&id).unwrap().clone(),
            default: false,
            launch: true,
        })
        .unwrap();
    assert!(matches!(next(&service), Event::Error(_)));
    service
        .send(Command::Unlock {
            id: id.clone(),
            secret: PatternSecret::new(vec![0, 1, 2, 3, 7, 11, 15]).unwrap(),
        })
        .unwrap();
    let unlocked = catalog(&service);
    assert!(!unlocked.profile(&id).unwrap().locked);
    let (_, _, restored) = launch(&service, unlocked.profile(&id).unwrap().clone(), false);
    assert_eq!(restored, expected);
    service
        .send(Command::Create("Other profile".into()))
        .unwrap();
    let profiles = catalog(&service);
    let other = profiles
        .profiles
        .iter()
        .find(|p| p.id != id)
        .unwrap()
        .clone();
    let (profiles, _, _) = launch(&service, other, false);
    assert!(profiles.profile(&id).unwrap().locked);
    assert!(store.lock_profile(&id).is_err());
    service.shutdown().unwrap();
}
impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn worker(store: Arc<JsonProfileStore>) -> ProfileService {
    ProfileService::new(store, Arc::new(|| {}), Default::default()).unwrap()
}
fn next(service: &ProfileService) -> Event {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(event) = service.poll() {
            return event;
        }
        assert!(Instant::now() < deadline, "profile worker did not reply");
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn catalog(service: &ProfileService) -> ProfileCatalog {
    match next(service) {
        Event::Catalog(catalog) => catalog,
        Event::Error(error) => panic!("profile worker error: {error}"),
        _ => panic!("expected a catalog result"),
    }
}
fn launched(service: &ProfileService) -> (ProfileCatalog, BrowserProfile, SessionSnapshot) {
    match next(service) {
        Event::Launched {
            catalog,
            profile,
            session,
            ..
        } => (catalog, *profile, session),
        Event::Error(error) => panic!("profile launch error: {error}"),
        _ => panic!("expected a launched profile"),
    }
}
fn launch(
    service: &ProfileService,
    profile: BrowserProfile,
    default: bool,
) -> (ProfileCatalog, BrowserProfile, SessionSnapshot) {
    service
        .send(Command::Save {
            profile,
            default,
            launch: true,
        })
        .unwrap();
    launched(service)
}
fn deleted(service: &ProfileService, id: &ProfileId) -> ProfileDeletion {
    service.send(Command::Delete { id: id.clone() }).unwrap();
    match next(service) {
        Event::Deleted {
            id: deleted,
            outcome,
        } => {
            assert_eq!(&deleted, id);
            outcome
        }
        Event::Error(error) => panic!("profile deletion error: {error}"),
        _ => panic!("expected a profile deletion result"),
    }
}
fn snapshot(address: &str, active_index: usize) -> SessionSnapshot {
    SessionSnapshot::new(
        vec![SessionTab::Home, SessionTab::from_address(address)],
        active_index,
    )
    .unwrap()
}

#[test]
fn worker_creates_saves_selects_default_and_restores_after_restart() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let mut service = worker(store.clone());
    let initial = catalog(&service);
    assert_eq!(initial.profiles.len(), 1);
    assert_eq!(initial.profiles[0].name, "Personnel");
    service.send(Command::Create("Travail".into())).unwrap();
    let created = catalog(&service);
    let mut profile = created
        .profiles
        .iter()
        .find(|profile| profile.id != initial.default_profile)
        .unwrap()
        .clone();
    profile.name = "Travail quotidien".into();
    service
        .send(Command::Save {
            profile: profile.clone(),
            default: true,
            launch: false,
        })
        .unwrap();
    let saved = catalog(&service);
    assert_eq!(saved.default_profile, profile.id);
    assert_eq!(store.load_catalog().unwrap(), saved);
    let (_, active, restored) = launch(&service, profile.clone(), false);
    assert_eq!(restored, SessionSnapshot::default());
    assert!(
        store.lock_profile(&active.id).is_err(),
        "the worker must retain the lease after launch"
    );
    let expected = snapshot("https://example.org/search?q=rust&page=2", 1);
    service.checkpoint(active.id.clone(), expected.clone());
    service.shutdown().unwrap();

    let mut restarted = worker(directory.store());
    let reloaded = catalog(&restarted);
    assert_eq!(reloaded.default_profile, active.id);
    let (_, reopened, restored) = launch(
        &restarted,
        reloaded.profile(&active.id).unwrap().clone(),
        false,
    );
    assert_eq!(reopened.name, "Travail quotidien");
    assert_eq!(restored, expected);
    restarted.shutdown().unwrap();
    assert!(store.lock_profile(&active.id).is_ok());
}

#[test]
fn tab_layout_is_independent_of_session_restore_and_survives_stale_profile_forms() {
    use genez_application::{TabLayoutPreferences, TabPlacement};
    let directory = TestDirectory::new();
    let mut service = worker(directory.store());
    let first = catalog(&service).profiles.remove(0);
    service.send(Command::Create("Second".into())).unwrap();
    let other = catalog(&service)
        .profiles
        .into_iter()
        .find(|p| p.id != first.id)
        .unwrap();
    let (_, mut draft, _) = launch(&service, first, false);
    let id = draft.id.clone();
    let layout = TabLayoutPreferences {
        placement: TabPlacement::Right,
        width: 312,
        collapsed: true,
    };
    for (profile, setting) in [
        (other.id.clone(), layout),
        (
            id.clone(),
            TabLayoutPreferences {
                width: 900,
                ..layout
            },
        ),
    ] {
        service.send(Command::TabLayout(profile, setting)).unwrap();
        assert!(matches!(next(&service), Event::Error(_)));
    }
    service
        .send(Command::TabLayout(id.clone(), layout))
        .unwrap();
    assert!(matches!(next(&service), Event::LayoutSaved(p, saved) if p == id && saved == layout));
    service.checkpoint(id.clone(), snapshot("https://example.test/work", 1));
    draft.restore_tabs = false;
    service
        .send(Command::Save {
            profile: draft,
            default: false,
            launch: false,
        })
        .unwrap();
    let saved = catalog(&service);
    assert_eq!(saved.profile(&id).unwrap().tab_layout, layout);
    assert_eq!(
        saved.profile(&other.id).unwrap().tab_layout,
        TabLayoutPreferences::default()
    );
    service.shutdown().unwrap();

    let mut restarted = worker(directory.store());
    let profile = catalog(&restarted).profile(&id).unwrap().clone();
    let (_, active, restored) = launch(&restarted, profile, false);
    assert_eq!(active.tab_layout, layout);
    assert!(!active.restore_tabs);
    assert_eq!(restored, SessionSnapshot::default());
    restarted.shutdown().unwrap();
}

#[test]
fn switching_profiles_flushes_the_old_checkpoint_and_isolates_late_checkpoints() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let mut service = worker(store.clone());
    let first = catalog(&service).profiles.remove(0);
    service
        .send(Command::Create("Autre espace".into()))
        .unwrap();
    let created = catalog(&service);
    let second = created
        .profiles
        .iter()
        .find(|profile| profile.id != first.id)
        .unwrap()
        .clone();
    launch(&service, first.clone(), false);
    let expected_first = snapshot("https://first.example/path", 1);
    service.checkpoint(first.id.clone(), expected_first.clone());
    launch(&service, second.clone(), true);
    {
        let lease = store.lock_profile(&first.id).unwrap();
        assert_eq!(lease.read_session().unwrap(), Some(expected_first.clone()));
    }
    // An old Browser completion arriving after the switch must not write into
    // either the new profile or the previous profile's already saved session.
    service.checkpoint(first.id.clone(), snapshot("https://late.example/", 0));
    service.send(Command::Load).unwrap();
    catalog(&service);
    let expected_second = snapshot("https://second.example/private", 0);
    service.checkpoint(second.id.clone(), expected_second.clone());
    service.shutdown().unwrap();
    assert_eq!(
        store
            .lock_profile(&first.id)
            .unwrap()
            .read_session()
            .unwrap(),
        Some(expected_first)
    );
    assert_eq!(
        store
            .lock_profile(&second.id)
            .unwrap()
            .read_session()
            .unwrap(),
        Some(expected_second)
    );
}

#[test]
fn disabling_restore_clears_saved_addresses_and_reenabling_starts_from_home() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let mut service = worker(store.clone());
    let profile = catalog(&service).profiles.remove(0);
    launch(&service, profile.clone(), false);
    service.checkpoint(
        profile.id.clone(),
        snapshot("https://private.example/old", 1),
    );
    let mut disabled = profile.clone();
    disabled.restore_tabs = false;
    service
        .send(Command::Save {
            profile: disabled.clone(),
            default: false,
            launch: false,
        })
        .unwrap();
    assert!(!catalog(&service).profile(&profile.id).unwrap().restore_tabs);
    let path = store
        .root_path()
        .join("profiles")
        .join(profile.id.as_str())
        .join("session.xgen");
    assert!(!path.exists());
    service.checkpoint(
        profile.id.clone(),
        snapshot("https://private.example/late", 1),
    );
    service.send(Command::Load).unwrap();
    catalog(&service);
    assert!(
        !path.exists(),
        "a disabled profile cannot be recreated by a later autosave"
    );
    let (_, _, restored) = launch(&service, profile.clone(), false);
    assert_eq!(restored, SessionSnapshot::default());
    let expected = snapshot("https://private.example/new", 0);
    service.checkpoint(profile.id.clone(), expected.clone());
    service.shutdown().unwrap();
    assert_eq!(
        store
            .lock_profile(&profile.id)
            .unwrap()
            .read_session()
            .unwrap(),
        Some(expected)
    );
}

#[test]
fn latest_pending_checkpoint_is_flushed_before_shutdown_acknowledges() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let mut service = worker(store.clone());
    let profile = catalog(&service).profiles.remove(0);
    launch(&service, profile.clone(), false);
    for index in 0..128 {
        service.checkpoint(
            profile.id.clone(),
            snapshot(&format!("https://example.org/tab/{index}"), index % 2),
        );
    }
    service.shutdown().unwrap();
    let saved = store
        .lock_profile(&profile.id)
        .unwrap()
        .read_session()
        .unwrap()
        .unwrap();
    assert_eq!(saved, snapshot("https://example.org/tab/127", 1));
}

#[test]
fn competing_workers_refuse_an_active_profile_and_can_use_separate_profiles() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let mut first_service = worker(store.clone());
    let first = catalog(&first_service).profiles.remove(0);
    launch(&first_service, first.clone(), false);
    let mut second_service = worker(directory.store());
    catalog(&second_service);
    second_service
        .send(Command::Save {
            profile: first.clone(),
            default: false,
            launch: true,
        })
        .unwrap();
    assert!(
        matches!(next(&second_service), Event::Error(_)),
        "a second worker cannot acquire the same profile"
    );
    assert!(store.lock_profile(&first.id).is_err());
    second_service
        .send(Command::Create("Indépendant".into()))
        .unwrap();
    let created = catalog(&second_service);
    let second = created
        .profiles
        .iter()
        .find(|profile| profile.id != first.id)
        .unwrap()
        .clone();
    launch(&second_service, second.clone(), false);
    let a = snapshot("https://one.example/", 1);
    let b = snapshot("https://two.example/", 0);
    first_service.checkpoint(first.id.clone(), a.clone());
    second_service.checkpoint(second.id.clone(), b.clone());
    second_service.shutdown().unwrap();
    assert!(
        store.lock_profile(&first.id).is_err(),
        "stopping one worker must not unlock the other profile"
    );
    first_service.shutdown().unwrap();
    assert_eq!(
        store
            .lock_profile(&first.id)
            .unwrap()
            .read_session()
            .unwrap(),
        Some(a)
    );
    assert_eq!(
        store
            .lock_profile(&second.id)
            .unwrap()
            .read_session()
            .unwrap(),
        Some(b)
    );
}

#[test]
fn failed_launch_of_busy_profile_cannot_change_settings_or_erase_its_session() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let mut first_service = worker(store.clone());
    let profile = catalog(&first_service).profiles.remove(0);
    launch(&first_service, profile.clone(), false);
    let expected = snapshot("https://first.example/keep-these-tabs", 1);
    first_service.checkpoint(profile.id.clone(), expected.clone());
    first_service.send(Command::Load).unwrap();
    catalog(&first_service);

    let mut contender = worker(directory.store());
    catalog(&contender);
    let mut draft = profile.clone();
    draft.name = "Uncommitted contender".into();
    draft.restore_tabs = false;
    contender
        .send(Command::Save {
            profile: draft,
            default: true,
            launch: true,
        })
        .unwrap();
    assert!(matches!(next(&contender), Event::Error(_)));
    assert_eq!(
        store.load_catalog().unwrap().profile(&profile.id),
        Some(&profile),
        "a rejected launch must not persist its draft before checking the lease"
    );
    contender.shutdown().unwrap();
    first_service.shutdown().unwrap();
    assert_eq!(
        store
            .lock_profile(&profile.id)
            .unwrap()
            .read_session()
            .unwrap(),
        Some(expected)
    );
}

#[test]
fn corrupt_restore_reports_an_error_preserves_bytes_and_releases_its_lease() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let profile = store.load_catalog().unwrap().profiles.remove(0);
    {
        let lease = store.lock_profile(&profile.id).unwrap();
        lease.write_session(&SessionSnapshot::default()).unwrap();
    }
    let path = store
        .root_path()
        .join("profiles")
        .join(profile.id.as_str())
        .join("session.xgen");
    fs::write(&path, b"broken session fixture").unwrap();
    let mut service = worker(store.clone());
    catalog(&service);
    service
        .send(Command::Save {
            profile: profile.clone(),
            default: false,
            launch: true,
        })
        .unwrap();
    assert!(matches!(next(&service), Event::Error(_)));
    assert_eq!(fs::read(&path).unwrap(), b"broken session fixture");
    {
        let lease = store.lock_profile(&profile.id).unwrap();
        assert!(lease.read_session().is_err());
        lease.clear_session().unwrap();
    }
    let (_, _, restored) = launch(&service, profile, false);
    assert_eq!(restored, SessionSnapshot::default());
    service.shutdown().unwrap();
}

#[test]
fn shutdown_reports_a_repeated_flush_failure_after_the_ui_consumed_its_autosave_error() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let mut service = worker(store.clone());
    let profile = catalog(&service).profiles.remove(0);
    launch(&service, profile.clone(), false);
    service.checkpoint(profile.id.clone(), snapshot("https://example.org/saved", 1));
    // A normal command flushes the checkpoint before returning its catalog.
    service.send(Command::Load).unwrap();
    catalog(&service);
    let path = store
        .root_path()
        .join("profiles")
        .join(profile.id.as_str())
        .join("session.xgen");
    let corrupted = b"corrupted while browser remains open";
    fs::write(&path, corrupted).unwrap();
    service.checkpoint(
        profile.id.clone(),
        snapshot("https://example.org/not-yet-saved", 1),
    );
    let autosave_error = match next(&service) {
        Event::Error(error) => error,
        _ => panic!("the corrupt session must produce an autosave error"),
    };
    assert_eq!(fs::read(&path).unwrap(), corrupted);
    // The error above has been consumed by the UI. Dedupe must not turn the
    // identical failed final flush into a successful shutdown acknowledgement.
    let closing_error = service
        .shutdown()
        .expect_err("the final checkpoint was not written");
    assert_eq!(closing_error, autosave_error);
    assert_eq!(fs::read(&path).unwrap(), corrupted);
    let lease = store.lock_profile(&profile.id).unwrap();
    assert!(
        lease.read_session().is_err(),
        "the failed close must preserve corrupt bytes and release the profile lock"
    );
}

#[test]
fn worker_deletes_an_inactive_default_without_interrupting_the_running_profile() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let mut service = worker(store.clone());
    let original = catalog(&service).profiles.remove(0);
    let original_session = snapshot("https://old-default.example/private", 1);
    {
        let lease = store.lock_profile(&original.id).unwrap();
        lease.write_session(&original_session).unwrap();
    }
    service.send(Command::Create("En cours".into())).unwrap();
    let created = catalog(&service);
    let running = created
        .profiles
        .iter()
        .find(|profile| profile.id != original.id)
        .unwrap()
        .clone();
    launch(&service, running.clone(), false);
    let expected = snapshot("https://active.example/keep-navigation", 1);
    service.checkpoint(running.id.clone(), expected.clone());
    let original_directory = store
        .root_path()
        .join("profiles")
        .join(original.id.as_str());
    assert!(original_directory.join("session.xgen").is_file());
    let outcome = deleted(&service, &original.id);
    assert!(outcome.warning.is_none());
    assert_eq!(outcome.catalog.profiles, vec![running.clone()]);
    assert_eq!(outcome.catalog.default_profile, running.id);
    assert!(
        !original_directory.join("session.xgen").exists(),
        "the deleted profile's saved addresses must be removed"
    );
    assert_eq!(store.load_catalog().unwrap(), outcome.catalog);
    assert!(
        store.lock_profile(&running.id).is_err(),
        "the active lease must stay held"
    );
    // The same browser can checkpoint immediately after its neighbour was
    // deleted. No relaunch, lease transfer or session reset is performed.
    let later = snapshot("https://active.example/after-deletion", 0);
    service.checkpoint(running.id.clone(), later.clone());
    service.shutdown().unwrap();
    assert_eq!(
        store
            .lock_profile(&running.id)
            .unwrap()
            .read_session()
            .unwrap(),
        Some(later)
    );
    let mut restarted = worker(directory.store());
    let reloaded = catalog(&restarted);
    assert_eq!(reloaded, outcome.catalog);
    restarted.shutdown().unwrap();
}

#[test]
fn worker_refuses_its_active_profile_and_preserves_all_sessions() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let mut service = worker(store.clone());
    let active = catalog(&service).profiles.remove(0);
    service.send(Command::Create("Voisin".into())).unwrap();
    let before = catalog(&service);
    let neighbour = before
        .profiles
        .iter()
        .find(|profile| profile.id != active.id)
        .unwrap()
        .clone();
    let neighbour_session = snapshot("https://neighbour.example/untouched", 1);
    {
        let lease = store.lock_profile(&neighbour.id).unwrap();
        lease.write_session(&neighbour_session).unwrap();
    }
    let neighbour_path = store
        .root_path()
        .join("profiles")
        .join(neighbour.id.as_str())
        .join("session.xgen");
    let neighbour_bytes = fs::read(&neighbour_path).unwrap();
    launch(&service, active.clone(), false);
    let active_session = snapshot("https://active.example/keep", 1);
    service.checkpoint(active.id.clone(), active_session.clone());
    service
        .send(Command::Delete {
            id: active.id.clone(),
        })
        .unwrap();
    match next(&service) {
        Event::Error(error) => assert!(error.contains("actif"), "{error}"),
        _ => panic!("the worker must refuse its active profile"),
    }
    assert_eq!(store.load_catalog().unwrap(), before);
    assert_eq!(fs::read(neighbour_path).unwrap(), neighbour_bytes);
    assert!(store.lock_profile(&active.id).is_err());
    service.shutdown().unwrap();
    assert_eq!(
        store
            .lock_profile(&active.id)
            .unwrap()
            .read_session()
            .unwrap(),
        Some(active_session)
    );
    assert_eq!(
        store
            .lock_profile(&neighbour.id)
            .unwrap()
            .read_session()
            .unwrap(),
        Some(neighbour_session)
    );
}

#[test]
fn worker_requires_unlock_before_deleting_a_protected_inactive_profile() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let mut service = worker(store.clone());
    let protected = catalog(&service).profiles.remove(0);
    {
        let lease = store.lock_profile(&protected.id).unwrap();
        lease
            .write_session(&snapshot("https://secret.example/delete-me", 1))
            .unwrap();
    }
    service
        .send(Command::Protect {
            profile: protected.clone(),
            default: true,
            secret: Some(PatternSecret::new(vec![0, 1, 2, 3, 7, 11, 15]).unwrap()),
        })
        .unwrap();
    catalog(&service);
    service.send(Command::Create("Conservé".into())).unwrap();
    let before = catalog(&service);
    let neighbour = before
        .profiles
        .iter()
        .find(|profile| profile.id != protected.id)
        .unwrap()
        .clone();
    let neighbour_session = snapshot("https://other.example/keep", 1);
    {
        let lease = store.lock_profile(&neighbour.id).unwrap();
        lease.write_session(&neighbour_session).unwrap();
    }
    service.shutdown().unwrap();
    let store = directory.store();
    let mut restarted = worker(store.clone());
    let locked = catalog(&restarted);
    assert!(locked.profile(&protected.id).unwrap().locked);
    let protected_path = store
        .root_path()
        .join("profiles")
        .join(protected.id.as_str());
    let session_path = protected_path.join("session.xgen");
    let private_bytes = fs::read(&session_path).unwrap();
    restarted
        .send(Command::Delete {
            id: protected.id.clone(),
        })
        .unwrap();
    match next(&restarted) {
        Event::Error(error) => assert!(error.contains("verrouillez"), "{error}"),
        _ => panic!("a locked protected profile must be refused"),
    }
    assert_eq!(store.load_catalog().unwrap(), locked);
    assert_eq!(fs::read(&session_path).unwrap(), private_bytes);
    restarted
        .send(Command::Unlock {
            id: protected.id.clone(),
            secret: PatternSecret::new(vec![0, 1, 2, 3, 7, 11, 15]).unwrap(),
        })
        .unwrap();
    let unlocked = catalog(&restarted);
    assert!(!unlocked.profile(&protected.id).unwrap().locked);
    let outcome = deleted(&restarted, &protected.id);
    assert!(outcome.warning.is_none());
    assert!(!session_path.exists());
    assert_eq!(outcome.catalog.profiles, vec![neighbour.clone()]);
    assert_eq!(outcome.catalog.default_profile, neighbour.id);
    assert_eq!(
        store
            .lock_profile(&neighbour.id)
            .unwrap()
            .read_session()
            .unwrap(),
        Some(neighbour_session)
    );
    restarted.shutdown().unwrap();
    assert_eq!(directory.store().load_catalog().unwrap(), outcome.catalog);
}

#[test]
fn worker_refuses_the_last_profile_and_a_profile_leased_by_another_worker() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let mut first_service = worker(store.clone());
    let first = catalog(&first_service).profiles.remove(0);
    first_service
        .send(Command::Delete {
            id: first.id.clone(),
        })
        .unwrap();
    match next(&first_service) {
        Event::Error(error) => assert!(error.contains("dernier"), "{error}"),
        _ => panic!("the last profile must be retained"),
    }
    first_service.send(Command::Create("Autre".into())).unwrap();
    let before = catalog(&first_service);
    launch(&first_service, first.clone(), false);
    let expected = snapshot("https://first-window.example/keep", 1);
    first_service.checkpoint(first.id.clone(), expected.clone());
    first_service.send(Command::Load).unwrap();
    catalog(&first_service);
    let session_path = store
        .root_path()
        .join("profiles")
        .join(first.id.as_str())
        .join("session.xgen");
    let bytes = fs::read(&session_path).unwrap();
    let mut contender = worker(directory.store());
    catalog(&contender);
    contender
        .send(Command::Delete {
            id: first.id.clone(),
        })
        .unwrap();
    assert!(
        matches!(next(&contender), Event::Error(_)),
        "a competing lease must prevent deletion"
    );
    assert_eq!(store.load_catalog().unwrap(), before);
    assert_eq!(fs::read(session_path).unwrap(), bytes);
    assert!(store.lock_profile(&first.id).is_err());
    contender.shutdown().unwrap();
    first_service.shutdown().unwrap();
    assert_eq!(
        store
            .lock_profile(&first.id)
            .unwrap()
            .read_session()
            .unwrap(),
        Some(expected)
    );
}

#[test]
fn disabling_history_invalidates_pending_snapshots_and_survives_restart() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let mut service = worker(store.clone());
    let initial = catalog(&service);
    let (_, mut profile, _) = launch(&service, initial.profiles[0].clone(), false);
    let secret = snapshot("https://example.test/never-restore", 1);
    service.checkpoint(profile.id.clone(), secret.clone());
    profile.settings.history_disabled = true;
    service
        .send(Command::Save {
            profile: profile.clone(),
            default: false,
            launch: false,
        })
        .unwrap();
    let current = catalog(&service);
    assert!(
        current
            .profile(&profile.id)
            .unwrap()
            .settings
            .history_disabled
    );
    service.checkpoint(profile.id.clone(), secret);
    service.shutdown().unwrap();
    let mut service = worker(store);
    let current = catalog(&service);
    let (_, active, session) = launch(&service, current.profiles[0].clone(), false);
    assert!(active.settings.history_disabled);
    assert_eq!(session, SessionSnapshot::default());
    assert!(!directory
        .0
        .join("genez/profiles")
        .join(active.id.as_str())
        .join("session.xgen")
        .exists());
    service.shutdown().unwrap();
}

#[test]
fn route_overrides_survive_encrypted_restore_without_secrets_in_snapshot() {
    use genez_domain::network::{Route, RouteKind, Secret};
    let directory = TestDirectory::new();
    let store = directory.store();
    let mut service = worker(store.clone());
    let mut profile = catalog(&service).profiles.remove(0);
    let id = "f".repeat(32);
    profile.network.routes.push(Route {
        id: id.clone(),
        name: "Proxy".into(),
        kind: RouteKind::HttpConnect,
        host: "127.0.0.1".into(),
        port: 8080,
        user: Secret("proxy-user".into()),
        password: Secret("test-only-password".into()),
    });
    profile.network.default_route = Some(id.clone());
    let (_, active, _) = launch(&service, profile, false);
    let snapshot = SessionSnapshot::new(
        vec![SessionTab::Routed {
            route: id,
            url: Some("https://example.test/".into()),
        }],
        0,
    )
    .unwrap();
    service.checkpoint(active.id, snapshot.clone());
    service.shutdown().unwrap();
    let bytes = fs::read(store.root_path().join("profiles.xgen")).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("test-only-password"));
    let mut service = worker(store);
    let profile = catalog(&service).profiles.remove(0);
    let (_, profile, restored) = launch(&service, profile, false);
    assert_eq!(restored, snapshot);
    assert_eq!(
        profile.network.resolve(None).unwrap().unwrap().password.0,
        "test-only-password"
    );
    assert!(!serde_json::to_string(&restored)
        .unwrap()
        .contains("proxy-user"));
    service.shutdown().unwrap();
}

#[test]
fn reset_worker_arms_restart_before_the_window_polls_and_drops_pending_state() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let primary = || PatternSecret::new(vec![0, 1, 2, 3, 7, 11, 15]).unwrap();
    let reset = || PatternSecret::new(vec![0, 4, 8, 12, 13, 14, 15]).unwrap();
    let profile = store.load_catalog().unwrap().profiles.remove(0);
    let id = profile.id.clone();
    store.protect_profile(profile, Some(&primary())).unwrap();
    let other = store
        .create_profile("Autre")
        .unwrap()
        .profiles
        .pop()
        .unwrap();
    store
        .configure_reset(&[(id.clone(), primary())], Some(&reset()))
        .unwrap();
    assert!(store
        .delete_profile(&id)
        .unwrap_err()
        .contains("effacement global"));
    store.forget_unlocked_profiles();
    let restart = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let service = ProfileService::new(store.clone(), Arc::new(|| {}), restart.clone()).unwrap();
    assert!(catalog(&service).profile(&id).unwrap().locked);
    launch(&service, other.clone(), false);
    service.checkpoint(other.id.clone(), snapshot("https://pending.test/", 0));
    service
        .send(Command::Unlock {
            id,
            secret: reset(),
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(12);
    while !restart.load(Ordering::Acquire) {
        assert!(
            Instant::now() < deadline,
            "restart must not depend on polling Event::Reset"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(matches!(next(&service), Event::Reset));
    assert!(!directory
        .0
        .join("genez/profiles")
        .join(other.id.as_str())
        .join("session.xgen")
        .exists());
    assert!(store.load_catalog().is_err());
}

#[test]
fn protecting_active_profile_applies_cookie_policy_to_new_runtime() {
    let directory = TestDirectory::new();
    let mut service = worker(directory.store());
    let initial = catalog(&service);
    let (_, mut profile, _) = launch(&service, initial.profiles[0].clone(), false);
    profile.settings.cookies = genez_domain::security::CookiePolicy::Session;
    service
        .send(Command::Protect {
            profile,
            default: false,
            secret: Some(PatternSecret::new(vec![0, 1, 2, 3, 7, 11, 15]).unwrap()),
        })
        .unwrap();
    let (_, actual, _) = launched(&service);
    assert_eq!(actual.protection, ProfileProtection::Pattern);
    assert_eq!(
        actual.settings.cookies,
        genez_domain::security::CookiePolicy::Session
    );
    service.shutdown().unwrap();
}

#[test]
fn explicit_flush_confirms_both_favorites_and_session_before_lock() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let mut service = worker(store.clone());
    let profile = catalog(&service).profiles.remove(0);
    launch(&service, profile.clone(), false);
    let tabs = snapshot("https://genez.test/last", 1);
    service.checkpoint(profile.id.clone(), tabs.clone());
    service.checkpoint_favorites(profile.id.clone(), Vec::new());
    service.send(Command::Flush(27)).unwrap();
    assert!(matches!(next(&service), Event::Flushed(27, Ok(()))));
    service.send(Command::Lock).unwrap();
    let _ = catalog(&service);
    let lease = store.lock_profile(&profile.id).unwrap();
    assert!(lease
        .read_favorites()
        .unwrap()
        .is_some_and(|items| items.is_empty()));
    assert_eq!(lease.read_session().unwrap(), Some(tabs));
    assert!(!lease.begin_session().unwrap());
    service.shutdown().unwrap();
}

#[test]
fn clearing_private_widgets_retains_global_appearance() {
    let ctx = eframe::egui::Context::default();
    let key = eframe::egui::Id::new("temporary_query");
    crate::theme::set_reduced_motion(&ctx, true);
    ctx.data_mut(|d| d.insert_temp(key, "private".to_owned()));
    crate::theme::clear_profile_data(&ctx);
    assert!(ctx.data(|d| d.get_temp::<String>(key)).is_none());
    assert!(crate::theme::reduced_motion(&ctx));
}

#[test]
fn closing_the_recovery_chooser_does_not_authorize_an_automatic_restore() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let profile = store.load_catalog().unwrap().profiles.remove(0);
    {
        let lease = store.lock_profile(&profile.id).unwrap();
        lease
            .write_session(&snapshot("https://genez.test/restore", 1))
            .unwrap();
        assert!(!lease.begin_session().unwrap());
    }
    for (expected, choose) in [(true, false), (true, true), (false, false)] {
        let mut service = worker(store.clone());
        let _ = catalog(&service);
        service
            .send(Command::Save {
                profile: profile.clone(),
                default: false,
                launch: true,
            })
            .unwrap();
        let Event::Launched { recover, .. } = next(&service) else {
            panic!("missing profile")
        };
        assert_eq!(recover, expected);
        if choose {
            service.checkpoint(profile.id.clone(), snapshot("https://genez.test/chosen", 1));
        }
        service.shutdown().unwrap();
    }
}

#[test]
fn passphrase_worker_forgets_keys_in_the_launcher_and_after_a_browser_lock() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let mut service = worker(store.clone());
    let profile = catalog(&service).profiles.remove(0);
    let id = profile.id.clone();
    let phrase = || {
        genez_application::profiles::ProfileSecret::passphrase("brise du soir sur la mer".into())
            .unwrap()
    };
    service
        .send(Command::Protect {
            profile,
            default: true,
            secret: Some(phrase()),
        })
        .unwrap();
    let protected = catalog(&service).profiles.remove(0);
    assert_eq!(protected.lock_minutes, 5);
    assert_eq!(protected.protection, ProfileProtection::Passphrase);
    for running in [false, true] {
        service.send(Command::Lock).unwrap();
        assert!(catalog(&service).profile(&id).unwrap().locked);
        assert!(store.lock_profile(&id).is_err());
        service
            .send(Command::Unlock {
                id: id.clone(),
                secret: phrase(),
            })
            .unwrap();
        let profile = catalog(&service).profiles.remove(0);
        assert!(!profile.locked);
        if !running {
            launch(&service, profile, false);
        }
    }
    service.shutdown().unwrap();
}
