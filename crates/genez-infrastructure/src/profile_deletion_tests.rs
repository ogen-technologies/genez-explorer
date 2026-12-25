//! Real XGEN files, profile leases and deletion commit/cleanup boundaries.
use super::*;
use genez_application::profiles::SessionTab;
use std::os::unix::fs::{symlink, MetadataExt};

fn setup() -> (tempfile::TempDir, JsonProfileStore, ProfileId, ProfileId) {
    let directory = tempfile::tempdir().unwrap();
    let store = JsonProfileStore::for_test(directory.path().join("genez")).unwrap();
    let first = store.load_catalog().unwrap().default_profile;
    let second = store
        .create_profile("Travail")
        .unwrap()
        .profiles
        .last()
        .unwrap()
        .id
        .clone();
    (directory, store, first, second)
}

fn snapshot() -> SessionSnapshot {
    SessionSnapshot::new(
        vec![SessionTab::from_address(
            "https://example.test/private-tabs",
        )],
        0,
    )
    .unwrap()
}

fn saved_session(store: &JsonProfileStore, id: &ProfileId) -> PathBuf {
    let lease = store.lock_profile(id).unwrap();
    lease.write_session(&snapshot()).unwrap();
    store.profile_directory(id).unwrap().join("session.xgen")
}

#[test]
fn deletion_rejects_unknown_locked_and_last_profiles_without_rewriting_private_data() {
    let (_directory, store, first, second) = setup();
    let path = saved_session(&store, &second);
    let original_session = fs::read(&path).unwrap();
    let unknown = ProfileId::parse("ffffffffffffffffffffffffffffffff").unwrap();
    let catalog_path = store.root_path().join("profiles.xgen");
    let original_catalog = fs::read(&catalog_path).unwrap();
    assert!(store.delete_profile(&unknown).is_err());
    assert_eq!(fs::read(&catalog_path).unwrap(), original_catalog);

    let profile = store
        .load_catalog()
        .unwrap()
        .profile(&second)
        .unwrap()
        .clone();
    let pattern = PatternSecret::new(vec![0, 1, 2, 3, 7, 11, 15]).unwrap();
    store.protect_profile(profile, Some(&pattern)).unwrap();
    store.forget_profile_key(&second);
    assert!(
        store
            .load_catalog()
            .unwrap()
            .profile(&second)
            .unwrap()
            .locked
    );
    let protected_catalog = fs::read(&catalog_path).unwrap();
    assert!(store.delete_profile(&second).is_err());
    assert_eq!(fs::read(&catalog_path).unwrap(), protected_catalog);
    assert_eq!(fs::read(&path).unwrap(), original_session);
    assert!(!store.keys.lock().unwrap().contains_key(&second));

    store.unlock_profile(&second, &pattern).unwrap();
    let deleted = store.delete_profile(&second).unwrap();
    assert!(deleted.warning.is_none());
    assert_eq!(deleted.catalog.default_profile, first);
    let last_catalog = fs::read(&catalog_path).unwrap();
    assert!(store.delete_profile(&first).is_err());
    assert_eq!(fs::read(&catalog_path).unwrap(), last_catalog);
}

#[test]
fn deletion_respects_another_stores_live_lease_and_keeps_the_lock_inode() {
    let (_directory, store, _first, second) = setup();
    let other = JsonProfileStore::for_test(store.root_path().to_path_buf()).unwrap();
    let lease = other.lock_profile(&second).unwrap();
    lease.write_session(&snapshot()).unwrap();
    let profile_directory = store.profile_directory(&second).unwrap();
    let lock_path = profile_directory.join("profile.lock");
    let inode = fs::metadata(&lock_path).unwrap().ino();
    let session = fs::read(profile_directory.join("session.xgen")).unwrap();
    let catalog_path = store.root_path().join("profiles.xgen");
    let catalog = fs::read(&catalog_path).unwrap();
    assert!(store.delete_profile(&second).is_err());
    assert_eq!(fs::read(&catalog_path).unwrap(), catalog);
    assert_eq!(
        fs::read(profile_directory.join("session.xgen")).unwrap(),
        session
    );
    drop(lease);

    let deletion = store.delete_profile(&second).unwrap();
    assert!(deletion.warning.is_none());
    assert!(deletion.catalog.profile(&second).is_none());
    assert_eq!(fs::metadata(&lock_path).unwrap().ino(), inode);
    assert!(store.lock_profile(&second).is_err());
    assert!(!profile_directory.join("session.xgen").exists());
}

#[test]
fn deleting_the_default_removes_its_sessions_and_key_without_resealing_other_profiles() {
    let (_directory, store, first, second) = setup();
    let first_session = saved_session(&store, &first);
    let second_session = saved_session(&store, &second);
    let second_bytes = fs::read(&second_session).unwrap();
    let legacy_session = first_session.with_file_name("session.json");
    write_document(&legacy_session, &snapshot(), MAX_SESSION_BYTES).unwrap();
    let before = store.load_stored().unwrap();
    assert!(store.keys.lock().unwrap().contains_key(&first));

    let deletion = store.delete_profile(&first).unwrap();
    assert!(deletion.warning.is_none());
    assert_eq!(deletion.catalog.default_profile, second);
    assert!(deletion.catalog.profile(&first).is_none());
    assert!(!first_session.exists() && !legacy_session.exists());
    assert!(!store.keys.lock().unwrap().contains_key(&first));
    assert_eq!(fs::read(&second_session).unwrap(), second_bytes);
    let after = store.load_stored().unwrap();
    assert!(before.entry(&second).unwrap() == after.entry(&second).unwrap());

    let reopened = JsonProfileStore::for_test(store.root_path().to_path_buf()).unwrap();
    assert_eq!(reopened.load_catalog().unwrap(), deletion.catalog);
    assert!(reopened.lock_profile(&first).is_err());
    assert_eq!(
        reopened
            .lock_profile(&second)
            .unwrap()
            .read_session()
            .unwrap(),
        Some(snapshot())
    );
}

#[test]
fn a_failed_deletion_before_catalog_replacement_preserves_session_and_cached_key() {
    let (_directory, store, _first, second) = setup();
    let path = saved_session(&store, &second);
    let session = fs::read(&path).unwrap();
    let catalog_path = store.root_path().join("profiles.xgen");
    let catalog = fs::read(&catalog_path).unwrap();
    let result = store.delete_profile_with_writer(&second, |_store, _catalog| {
        Err("Écriture interrompue avant le remplacement.".into())
    });
    assert!(result.is_err());
    assert_eq!(fs::read(&catalog_path).unwrap(), catalog);
    assert_eq!(fs::read(&path).unwrap(), session);
    assert!(store.keys.lock().unwrap().contains_key(&second));
    assert!(store.load_catalog().unwrap().profile(&second).is_some());
    assert!(store.delete_profile(&second).unwrap().warning.is_none());
}

#[test]
fn authenticated_readback_recognizes_a_committed_deletion_after_a_lost_write_acknowledgement() {
    let (_directory, store, _first, second) = setup();
    let session = saved_session(&store, &second);
    // Persist through the real atomic XGEN writer, then emulate an error
    // reported after rename (for example the final directory fsync).
    let deletion = store
        .delete_profile_with_writer(&second, |store, catalog| {
            store.save_stored(catalog)?;
            Err("Synchronisation interrompue après le remplacement.".into())
        })
        .unwrap();
    assert!(
        deletion.warning.is_none(),
        "The retrying directory sync succeeded"
    );
    assert!(deletion.catalog.profile(&second).is_none());
    assert_eq!(store.load_catalog().unwrap(), deletion.catalog);
    assert!(!session.exists());
    assert!(!store.keys.lock().unwrap().contains_key(&second));
}

#[test]
fn unverified_readback_never_acknowledges_deletion_or_erases_the_session() {
    let (_directory, store, _first, second) = setup();
    let path = saved_session(&store, &second);
    let session = fs::read(&path).unwrap();
    let catalog_path = store.root_path().join("profiles.xgen");
    let catalog = fs::read(&catalog_path).unwrap();
    let result = store.delete_profile_with_writer(&second, |store, _catalog| {
        fs::write(
            store.root_path().join("profiles.xgen"),
            b"unauthenticated data",
        )
        .unwrap();
        Err("Le remplacement n’a pas pu être confirmé.".into())
    });
    assert!(result.is_err());
    assert_eq!(fs::read(&path).unwrap(), session);
    assert!(store.keys.lock().unwrap().contains_key(&second));
    // The test deliberately damaged only its temporary catalog. Restore the
    // authenticated bytes to verify that the pre-existing profile survives.
    fs::write(&catalog_path, catalog).unwrap();
    assert!(store.load_catalog().unwrap().profile(&second).is_some());
}

#[test]
fn cleanup_failure_returns_the_committed_catalog_and_erases_the_key_without_following_symlinks() {
    let (directory, store, _first, second) = setup();
    let path = saved_session(&store, &second);
    let external = directory.path().join("outside-profile");
    fs::write(&external, b"must remain untouched").unwrap();
    fs::remove_file(&path).unwrap();
    symlink(&external, &path).unwrap();

    let deletion = store.delete_profile(&second).unwrap();
    assert!(deletion.warning.is_some());
    assert!(deletion.catalog.profile(&second).is_none());
    assert_eq!(store.load_catalog().unwrap(), deletion.catalog);
    assert!(!store.keys.lock().unwrap().contains_key(&second));
    assert!(fs::symlink_metadata(&path)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read(&external).unwrap(), b"must remain untouched");
}

#[test]
fn favorites_are_private_and_recovery_only_follows_unclean_exit() {
    use genez_application::profiles::Favorite;
    let (_directory, store, first, second) = setup();
    let lease = store.lock_profile(&second).unwrap();
    assert!(lease.read_favorites().unwrap().is_none());
    assert!(!lease.begin_session().unwrap());
    let saved = vec![Favorite {
        title: "Private name".into(),
        tags: vec!["Private category".into()],
        favicon: Some(vec![122; 4096].into()),
        url: "https://private.test/".into(),
    }];
    lease.write_favorites(&saved).unwrap();
    drop(lease);
    let path = store
        .profile_directory(&second)
        .unwrap()
        .join("favorites.xgen");
    assert!(!String::from_utf8_lossy(&fs::read(&path).unwrap()).contains("private.test"));
    let other = store.lock_profile(&first).unwrap();
    assert!(other.read_favorites().unwrap().is_none());
    fs::copy(
        &path,
        store
            .profile_directory(&first)
            .unwrap()
            .join("favorites.xgen"),
    )
    .unwrap();
    assert!(other.read_favorites().is_err());
    let lease = store.lock_profile(&second).unwrap();
    assert!(lease.begin_session().unwrap());
    assert!(lease.read_favorites().unwrap().unwrap() == saved);
    lease.write_favorites(&[]).unwrap();
    lease.finish_session().unwrap();
    assert!(lease.read_favorites().unwrap().unwrap().is_empty());
    assert!(!lease.begin_session().unwrap());
    drop(lease);
    store.delete_profile(&second).unwrap();
    assert!(!path.exists() && !path.with_file_name("running.xgen").exists());
}
