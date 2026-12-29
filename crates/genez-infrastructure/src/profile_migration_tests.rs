//! Frozen ciphertexts created with the unmodified v3 Genez profile store.
//! The key, identities, test URLs and gesture are all synthetic.
use super::*;

const CATALOG: &[u8] = include_bytes!("../tests/fixtures/xgen-v3/profiles.xgen");
const SESSIONS: [&[u8]; 2] = [
    include_bytes!("../tests/fixtures/xgen-v3/session-0.xgen"),
    include_bytes!("../tests/fixtures/xgen-v3/session-1.xgen"),
];

fn install(store: &JsonProfileStore) -> [ProfileId; 2] {
    let root = store.root_path();
    private_directory(root).unwrap();
    atomic_write(&root.join("vault.key"), &(1u8..=64).collect::<Vec<_>>()).unwrap();
    atomic_write(&root.join("profiles.xgen"), CATALOG).unwrap();
    let plain = store
        .vault
        .open_v3_for_migration(CATALOG, CATALOG_CONTEXT, MAX_CATALOG_BYTES)
        .unwrap();
    let stored: StoredCatalog = serde_json::from_slice(&plain).unwrap();
    std::array::from_fn(|i| {
        let id = stored.profiles[i].id.clone();
        atomic_write(&session_path(store, &id), SESSIONS[i]).unwrap();
        id
    })
}

fn session_path(store: &JsonProfileStore, id: &ProfileId) -> PathBuf {
    store.profile_directory(id).unwrap().join("session.xgen")
}

fn check_session(store: &JsonProfileStore, id: &ProfileId, index: usize) {
    let bytes = fs::read(session_path(store, id)).unwrap();
    assert!(bytes.starts_with(xgen::HEADER));
    let lease = store.lock_profile(id).unwrap();
    let session = lease.read_session().unwrap().unwrap();
    assert_eq!(
        session.tabs,
        [SessionTab::from_address(&format!(
            "https://example.test/ancien-{index}"
        ))]
    );
}

#[test]
fn genuine_v3_migrates_all_layers_and_defers_protected_data_until_unlock() {
    let (_temp, store) = setup();
    let [device, protected] = install(&store);
    let path = store.root_path().join("profiles.xgen");
    let protected_session = session_path(&store, &protected);
    let catalog = store.load_catalog().unwrap();
    assert_eq!(catalog.default_profile, device);
    assert_eq!(catalog.profile(&device).unwrap().name, "Personnel v3");
    assert!(catalog.profile(&protected).unwrap().locked);
    assert!(store.lock_profile(&protected).is_err());
    check_session(&store, &device, 0);
    assert_eq!(fs::read(&protected_session).unwrap(), SESSIONS[1]);
    let migrated = fs::read(&path).unwrap();
    assert!(migrated.starts_with(xgen::HEADER));
    let stored = store.load_stored().unwrap();
    assert!(matches!(
        stored.entry(&protected).unwrap().protection,
        KeyProtection::PatternV3(_)
    ));
    assert!(store.unlock_profile(&protected, &wrong()).is_err());
    assert_eq!(fs::read(&path).unwrap(), migrated);
    assert_eq!(fs::read(&protected_session).unwrap(), SESSIONS[1]);

    // Saving another profile must preserve the pending entry, not its placeholder.
    let mut profile = catalog.profile(&device).unwrap().clone();
    profile.name = "Renommé".into();
    store.update_profile(profile).unwrap();
    let store = JsonProfileStore::for_test(store.root_path().to_owned()).unwrap();
    let unlocked = store.unlock_profile(&protected, &pattern()).unwrap();
    let profile = unlocked.profile(&protected).unwrap();
    assert!(!profile.locked);
    assert_eq!(profile.name, "Verrouillé v3");
    assert_eq!(profile.pattern_input, ProfilePatternInput::NormalizedGrid);
    check_session(&store, &protected, 1);
    for entry in store.load_stored().unwrap().profiles {
        let wrap = match entry.protection {
            KeyProtection::Device(bytes) if entry.id == device => bytes,
            KeyProtection::Pattern(slot) if entry.id == protected => slot.wrapped_key_b64,
            _ => panic!("unexpected protection after migration"),
        };
        for field in [wrap, entry.document] {
            assert!(BASE64.decode(field).unwrap().starts_with(xgen::HEADER));
        }
    }
    let committed = fs::read(&path).unwrap();
    let fresh = JsonProfileStore::for_test(store.root_path().to_owned()).unwrap();
    let catalog = fresh.load_catalog().unwrap();
    assert_eq!(catalog.profile(&device).unwrap().name, "Renommé");
    assert!(catalog.profile(&protected).unwrap().locked);
    fresh.unlock_profile(&protected, &pattern()).unwrap();
    check_session(&fresh, &protected, 1);
    assert_eq!(fs::read(path).unwrap(), committed);
}

#[test]
fn missing_or_incorrect_installation_key_cannot_replace_a_v3_store() {
    let (_temp, store) = setup();
    let [device, _] = install(&store);
    let root = store.root_path();
    let path = root.join("vault.key");
    fs::remove_file(&path).unwrap();
    let open = || {
        JsonProfileStore::for_test(root.to_owned())
            .unwrap()
            .load_catalog()
    };
    assert!(open().is_err());
    assert!(!path.exists());
    let wrong_key = (65u8..=128).collect::<Vec<_>>();
    atomic_write(&path, &wrong_key).unwrap();
    assert!(open().is_err());
    assert_eq!(fs::read(path).unwrap(), wrong_key);
    assert_eq!(fs::read(root.join("profiles.xgen")).unwrap(), CATALOG);
    assert_eq!(
        fs::read(session_path(&store, &device)).unwrap(),
        SESSIONS[0]
    );
}

#[test]
fn invalid_catalog_or_busy_profile_prevents_conversion_and_never_uses_json() {
    let (_temp, store) = setup();
    let [device, _] = install(&store);
    let path = store.root_path().join("profiles.xgen");
    let session = session_path(&store, &device);
    let _lease = store.profile_lock(&device).unwrap();
    assert!(store.load_catalog().is_err());
    assert_eq!(fs::read(&path).unwrap(), CATALOG);
    drop(_lease);
    let clear = path.with_extension("json");
    let profile = BrowserProfile::new(device, "Repli interdit").unwrap();
    write_document(
        &clear,
        &ProfileCatalog::new(profile).unwrap(),
        MAX_CATALOG_BYTES,
    )
    .unwrap();
    for offset in [7, CATALOG.len() - 1] {
        let mut bad = CATALOG.to_vec();
        bad[offset] ^= 1;
        atomic_write(&path, &bad).unwrap();
        assert!(store.load_catalog().is_err());
        assert!(clear.exists());
        assert_eq!(fs::read(&path).unwrap(), bad);
        assert_eq!(fs::read(&session).unwrap(), SESSIONS[0]);
    }
}

#[test]
fn damaged_sessions_do_not_commit_partial_profiles_or_cache_a_protected_key() {
    let (_temp, store) = setup();
    let [device, protected] = install(&store);
    let path = store.root_path().join("profiles.xgen");
    let direct = session_path(&store, &device);
    let locked = session_path(&store, &protected);
    // A real, valid file from another profile must still be rejected.
    atomic_write(&direct, SESSIONS[1]).unwrap();
    assert!(store.load_catalog().is_err());
    assert_eq!(fs::read(&path).unwrap(), CATALOG);
    assert_eq!(fs::read(&direct).unwrap(), SESSIONS[1]);
    atomic_write(&direct, SESSIONS[0]).unwrap();
    store.load_catalog().unwrap();
    let before = fs::read(&path).unwrap();
    let truncated = &SESSIONS[1][..SESSIONS[1].len() - 1];
    atomic_write(&locked, truncated).unwrap();
    assert!(store.unlock_profile(&protected, &pattern()).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read(&locked).unwrap(), truncated);
    assert!(!store.keys.lock().unwrap().contains_key(&protected));
    assert!(store.lock_profile(&protected).is_err());
}

#[test]
fn interrupted_session_first_commit_resumes_but_completed_store_rejects_old_sessions() {
    let (_temp, store) = setup();
    let [device, _] = install(&store);
    let path = store.root_path().join("profiles.xgen");
    let session = session_path(&store, &device);
    store.load_catalog().unwrap();
    let upgraded = fs::read(&session).unwrap();
    atomic_write(&path, CATALOG).unwrap();
    let reopened = JsonProfileStore::for_test(store.root_path().to_owned()).unwrap();
    reopened.load_catalog().unwrap();
    check_session(&reopened, &device, 0);
    assert_eq!(fs::read(&session).unwrap(), upgraded);
    atomic_write(&session, SESSIONS[0]).unwrap();
    let lease = reopened.lock_profile(&device).unwrap();
    assert!(lease.read_session().is_err());
    assert!(lease.write_session(&snapshot()).is_err());
    assert_eq!(fs::read(session).unwrap(), SESSIONS[0]);
}
