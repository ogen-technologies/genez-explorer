//! Temporary stores only: no HOME, browser network, real profiles or keychain.
use super::*;
use genez_application::profiles::SessionTab;
use std::os::unix::fs::PermissionsExt;

#[path = "profile_migration_tests.rs"]
mod migration_tests;

fn setup() -> (tempfile::TempDir, JsonProfileStore) {
    let temp = tempfile::tempdir().unwrap();
    let store = JsonProfileStore::for_test(temp.path().join("genez")).unwrap();
    (temp, store)
}
fn snapshot() -> SessionSnapshot {
    SessionSnapshot::new(
        vec![SessionTab::from_address(
            "https://private.example.test/unique-sensitive-path",
        )],
        0,
    )
    .unwrap()
}
fn pattern() -> PatternSecret {
    PatternSecret::new(vec![0, 1, 2, 3, 7, 11, 15]).unwrap()
}
fn wrong() -> PatternSecret {
    PatternSecret::new(vec![0, 1, 2, 3, 6, 10, 14]).unwrap()
}

#[test]
fn cached_keys_are_bound_to_the_wrapping_used_by_the_current_catalog() {
    let (_temp, first) = setup();
    let profile = first.load_catalog().unwrap().profiles.remove(0);
    let id = profile.id.clone();
    let second = JsonProfileStore::for_test(first.root_path().to_owned()).unwrap();
    let protected = second.protect_profile(profile, Some(&pattern())).unwrap();
    assert!(first.load_catalog().unwrap().profile(&id).unwrap().locked);
    assert!(!first.keys.lock().unwrap().contains_key(&id));
    assert!(first.lock_profile(&id).is_err());
    first.unlock_profile(&id, &pattern()).unwrap();

    let replacement = PatternSecret::new(vec![0, 4, 8, 12, 13, 14, 15]).unwrap();
    second
        .protect_profile(protected.profile(&id).unwrap().clone(), Some(&replacement))
        .unwrap();
    assert!(first.lock_profile(&id).is_err());
    assert!(first.load_catalog().unwrap().profile(&id).unwrap().locked);
    assert!(
        !first
            .unlock_profile(&id, &replacement)
            .unwrap()
            .profile(&id)
            .unwrap()
            .locked
    );
}

#[test]
fn saving_a_profile_only_reseals_changed_documents() {
    let (_temp, store) = setup();
    let mut profile = store.load_catalog().unwrap().profiles.remove(0);
    let catalog = store.create_profile("Autre").unwrap();
    let other = &catalog.profiles[1].id;
    let path = store.root_path().join("profiles.xgen");
    let bytes = fs::read(&path).unwrap();
    let before = store.load_stored().unwrap();
    store.update_profile(profile.clone()).unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    profile.name = "Nom modifié".into();
    store.update_profile(profile.clone()).unwrap();
    let after = store.load_stored().unwrap();
    assert!(before.entry(other).unwrap() == after.entry(other).unwrap());
    assert_ne!(
        before.entry(&profile.id).unwrap().document,
        after.entry(&profile.id).unwrap().document
    );
    assert_eq!(store.load_catalog().unwrap().profiles[0], profile);
}

#[test]
fn every_profile_and_session_is_fresh_authenticated_ciphertext_with_a_private_local_key() {
    let (_temp, store) = setup();
    let mut profile = store.load_catalog().unwrap().profiles.remove(0);
    profile.name = "Unique private identity marker".into();
    profile.settings.user_agent = "GenezUniquePrivateAgent/42".into();
    store.update_profile(profile.clone()).unwrap();
    let lease = store.lock_profile(&profile.id).unwrap();
    lease.write_session(&snapshot()).unwrap();
    for path in [
        store.root_path().join("profiles.xgen"),
        store
            .profile_directory(&profile.id)
            .unwrap()
            .join("session.xgen"),
    ] {
        let bytes = fs::read(&path).unwrap();
        assert!(bytes.starts_with(xgen::HEADER));
        for marker in [
            "Unique private identity",
            "GenezUniquePrivateAgent",
            "private.example.test",
        ] {
            assert!(!bytes
                .windows(marker.len())
                .any(|part| part == marker.as_bytes()));
        }
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let path = store
        .profile_directory(&profile.id)
        .unwrap()
        .join("session.xgen");
    let first = fs::read(&path).unwrap();
    lease.write_session(&snapshot()).unwrap();
    assert_ne!(first, fs::read(&path).unwrap());
    let slot = fs::read(store.root_path().join("vault.key")).unwrap();
    assert!(slot.len() > 64 && slot.starts_with(b"GENEZ-KEYRING-2"));
    assert_eq!(
        fs::metadata(store.root_path().join("vault.key"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(!store.root_path().join("profiles.json").exists());
    assert!(!path.with_extension("json").exists());
}

#[test]
fn pattern_profiles_require_their_gesture_after_restart_and_never_retain_device_wrapping() {
    let (_temp, store) = setup();
    let mut profile = store.load_catalog().unwrap().profiles.remove(0);
    profile.name = "Protected identity".into();
    store.update_profile(profile.clone()).unwrap();
    let lease = store.lock_profile(&profile.id).unwrap();
    lease.write_session(&snapshot()).unwrap();
    drop(lease);
    let catalog = store
        .protect_profile(profile.clone(), Some(&pattern()))
        .unwrap();
    assert_eq!(catalog.profiles[0].protection, ProfileProtection::Pattern);
    assert_eq!(
        catalog.profiles[0].pattern_input,
        ProfilePatternInput::NormalizedGrid
    );
    assert!(!catalog.profiles[0].locked);
    assert!(matches!(
        store.load_stored().unwrap().profiles[0].protection,
        KeyProtection::Pattern(_)
    ));
    let root = store.root_path().to_path_buf();
    drop(store);
    let reopened = JsonProfileStore::for_test(root.clone()).unwrap();
    let locked = reopened.load_catalog().unwrap().profiles.remove(0);
    assert!(locked.locked);
    assert_eq!(locked.pattern_input, ProfilePatternInput::NormalizedGrid);
    assert_ne!(locked.name, profile.name);
    assert!(reopened.lock_profile(&profile.id).is_err());
    assert!(reopened.update_profile(profile.clone()).is_err());
    let before = fs::read(root.join("profiles.xgen")).unwrap();
    assert!(reopened.unlock_profile(&profile.id, &wrong()).is_err());
    assert_eq!(before, fs::read(root.join("profiles.xgen")).unwrap());
    let reopened = JsonProfileStore::for_test(root.clone()).unwrap();
    let unlocked = reopened.unlock_profile(&profile.id, &pattern()).unwrap();
    let open = unlocked.profile(&profile.id).unwrap();
    assert!(!open.locked);
    assert_eq!(open.name, profile.name);
    let lease = reopened.lock_profile(&profile.id).unwrap();
    assert_eq!(lease.read_session().unwrap(), Some(snapshot()));
    drop(lease);
    reopened.protect_profile(open.clone(), None).unwrap();
    drop(reopened);
    let normal = JsonProfileStore::for_test(root)
        .unwrap()
        .load_catalog()
        .unwrap();
    assert_eq!(normal.profiles[0].protection, ProfileProtection::Device);
    assert!(!normal.profiles[0].locked);
}

#[test]
fn absent_input_metadata_preserves_legacy_unlock_and_only_protect_can_adopt_a_new_mode() {
    let (_temp, store) = setup();
    let mut profile = store.load_catalog().unwrap().profiles.remove(0);
    let mut stored = store.load_stored().unwrap();
    let key = store.entry_key(&stored.profiles[0]).unwrap();
    profile.protection = ProfileProtection::Pattern;
    profile.pattern_input = ProfilePatternInput::LegacyPixels;

    // Build a genuinely old encrypted document and catalog entry: neither
    // JSON object contains the newly introduced field, even with its default.
    let mut document = serde_json::to_value(&profile).unwrap();
    document.as_object_mut().unwrap().remove("pattern_input");
    assert!(document.get("pattern_input").is_none());
    stored.profiles[0].document = BASE64.encode(
        encode_json(
            &LocalCipher::new(key.as_ref()).unwrap(),
            &document,
            &context("profile", &profile.id),
            MAX_CATALOG_BYTES,
        )
        .unwrap(),
    );
    stored.profiles[0].protection = KeyProtection::Pattern(
        wrap_key(
            pattern().as_bytes(),
            key.as_ref(),
            context("pattern-key", &profile.id),
        )
        .unwrap(),
    );
    let mut legacy = serde_json::to_value(&stored).unwrap();
    legacy["profiles"][0]
        .as_object_mut()
        .unwrap()
        .remove("pattern_input");
    assert!(legacy["profiles"][0].get("pattern_input").is_none());
    let path = store.root_path().join("profiles.xgen");
    let bytes = encode_json(
        &store.catalog_cipher().unwrap(),
        &legacy,
        CATALOG_CONTEXT,
        MAX_CATALOG_BYTES,
    )
    .unwrap();
    atomic_write(&path, &bytes).unwrap();
    let root = store.root_path().to_path_buf();
    drop(store);

    let reopened = JsonProfileStore::for_test(root.clone()).unwrap();
    let locked = reopened.load_catalog().unwrap().profiles.remove(0);
    assert!(locked.locked);
    assert_eq!(locked.pattern_input, ProfilePatternInput::LegacyPixels);
    assert_eq!(fs::read(&path).unwrap(), bytes);
    let mut unlocked = reopened
        .unlock_profile(&profile.id, &pattern())
        .unwrap()
        .profiles
        .remove(0);
    assert_eq!(unlocked, profile);
    assert_eq!(
        fs::read(&path).unwrap(),
        bytes,
        "Unlock must not migrate the mapping"
    );

    unlocked.pattern_input = ProfilePatternInput::NormalizedGrid;
    let updated = reopened
        .protect_profile(unlocked, Some(&pattern()))
        .unwrap();
    assert_eq!(
        updated.profiles[0].pattern_input,
        ProfilePatternInput::NormalizedGrid
    );
    let stored = reopened.load_stored().unwrap();
    assert_eq!(
        stored.profiles[0].pattern_input,
        ProfilePatternInput::NormalizedGrid
    );
    let key = reopened.entry_key(&stored.profiles[0]).unwrap();
    assert_eq!(
        reopened
            .profile_from_entry(&stored.profiles[0], key.as_ref())
            .unwrap()
            .pattern_input,
        ProfilePatternInput::NormalizedGrid
    );
    drop(reopened);
    let relocked = JsonProfileStore::for_test(root)
        .unwrap()
        .load_catalog()
        .unwrap()
        .profiles
        .remove(0);
    assert!(relocked.locked);
    assert_eq!(relocked.pattern_input, ProfilePatternInput::NormalizedGrid);
}

#[test]
fn ordinary_profile_saves_cannot_change_the_authenticated_input_mode() {
    let (_temp, store) = setup();
    let mut catalog = store.load_catalog().unwrap();
    let path = store.root_path().join("profiles.xgen");
    let before = fs::read(&path).unwrap();
    catalog.profiles[0].pattern_input = ProfilePatternInput::LegacyPixels;
    assert!(store.save_catalog(&catalog).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(store.update_profile(catalog.profiles.remove(0)).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(
        store.load_catalog().unwrap().profiles[0].pattern_input,
        ProfilePatternInput::NormalizedGrid
    );
}

#[test]
fn unknown_or_inconsistent_input_metadata_is_rejected_without_overwriting_ciphertext() {
    for unknown_mode in [false, true] {
        let (_temp, store) = setup();
        let profile = store.load_catalog().unwrap().profiles.remove(0);
        let cipher = store.catalog_cipher().unwrap();
        let mut catalog = serde_json::to_value(store.load_stored().unwrap()).unwrap();
        catalog["profiles"][0]["pattern_input"] = serde_json::json!(if unknown_mode {
            "future_input_mode"
        } else {
            // The encrypted document still authenticates NormalizedGrid.
            "legacy_pixels"
        });
        let bytes = encode_json(&cipher, &catalog, CATALOG_CONTEXT, MAX_CATALOG_BYTES).unwrap();
        let path = store.root_path().join("profiles.xgen");
        atomic_write(&path, &bytes).unwrap();
        let reopened = JsonProfileStore::for_test(store.root_path().to_path_buf()).unwrap();
        assert!(reopened.load_catalog().is_err());
        assert!(reopened
            .create_profile("Must not repair invalid metadata")
            .is_err());
        assert!(store.protect_profile(profile, Some(&pattern())).is_err());
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}

#[test]
fn profile_bound_aad_rejects_a_session_copied_from_another_profile() {
    let (_temp, store) = setup();
    let first = store.load_catalog().unwrap().default_profile;
    let second = store
        .create_profile("Other")
        .unwrap()
        .profiles
        .last()
        .unwrap()
        .id
        .clone();
    let first_lease = store.lock_profile(&first).unwrap();
    first_lease.write_session(&snapshot()).unwrap();
    let second_lease = store.lock_profile(&second).unwrap();
    second_lease
        .write_session(&SessionSnapshot::default())
        .unwrap();
    let bytes = fs::read(
        store
            .profile_directory(&first)
            .unwrap()
            .join("session.xgen"),
    )
    .unwrap();
    let path = store
        .profile_directory(&second)
        .unwrap()
        .join("session.xgen");
    fs::write(&path, &bytes).unwrap();
    assert!(second_lease.read_session().is_err());
    assert!(second_lease.write_session(&snapshot()).is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn valid_legacy_profiles_and_sessions_migrate_before_plaintext_is_removed() {
    let (_temp, store) = setup();
    private_directory(store.root_path()).unwrap();
    let profile = BrowserProfile::new(new_id().unwrap(), "Legacy identity").unwrap();
    let catalog = ProfileCatalog::new(profile.clone()).unwrap();
    let directory = store.profile_directory(&profile.id).unwrap();
    write_document(
        &store.root_path().join("profiles.json"),
        &catalog,
        MAX_CATALOG_BYTES,
    )
    .unwrap();
    write_document(
        &directory.join("session.json"),
        &snapshot(),
        MAX_SESSION_BYTES,
    )
    .unwrap();
    assert_eq!(store.load_catalog().unwrap(), catalog);
    assert!(!store.root_path().join("profiles.json").exists());
    assert!(!directory.join("session.json").exists());
    for path in [
        directory.join("session.xgen"),
        store.root_path().join("profiles.xgen"),
    ] {
        assert!(fs::read(path).unwrap().starts_with(xgen::HEADER));
    }
    assert_eq!(
        store
            .lock_profile(&profile.id)
            .unwrap()
            .read_session()
            .unwrap(),
        Some(snapshot())
    );
}

#[test]
fn failed_legacy_validation_does_not_commit_ciphertext_or_remove_the_originals() {
    let (_temp, store) = setup();
    private_directory(store.root_path()).unwrap();
    let catalog =
        ProfileCatalog::new(BrowserProfile::new(new_id().unwrap(), "Legacy").unwrap()).unwrap();
    let legacy = store.root_path().join("profiles.json");
    write_document(&legacy, &catalog, MAX_CATALOG_BYTES).unwrap();
    let bytes = fs::read(&legacy).unwrap();
    let session = store
        .profile_directory(&catalog.default_profile)
        .unwrap()
        .join("session.json");
    fs::write(&session, b"damaged legacy session").unwrap();
    assert!(store.load_catalog().is_err());
    assert_eq!(fs::read(&legacy).unwrap(), bytes);
    assert_eq!(fs::read(&session).unwrap(), b"damaged legacy session");
    assert!(!store.root_path().join("profiles.xgen").exists());
}

#[test]
fn losing_the_installation_key_never_reinitializes_encrypted_profiles() {
    let (_temp, store) = setup();
    let original = store.load_catalog().unwrap();
    let root = store.root_path().to_path_buf();
    let bytes = fs::read(root.join("profiles.xgen")).unwrap();
    drop(store);
    fs::remove_file(root.join("vault.key")).unwrap();
    let reopened = JsonProfileStore::for_test(root.clone()).unwrap();
    assert!(reopened.load_catalog().is_err());
    assert!(reopened.create_profile("Must not reset").is_err());
    assert!(!root.join("vault.key").exists());
    assert_eq!(fs::read(root.join("profiles.xgen")).unwrap(), bytes);
    assert!(!original.profiles.is_empty());
}

#[test]
fn a_warm_store_refuses_to_rewrite_anything_after_the_disk_key_changes_or_disappears() {
    let (_temp, store) = setup();
    let catalog = store.load_catalog().unwrap();
    let lease = store.lock_profile(&catalog.default_profile).unwrap();
    lease.write_session(&snapshot()).unwrap();
    let path = store.root_path().join("profiles.xgen");
    let catalog_bytes = fs::read(&path).unwrap();
    let session = store
        .profile_directory(&catalog.default_profile)
        .unwrap()
        .join("session.xgen");
    let session_bytes = fs::read(&session).unwrap();
    let key_path = store.root_path().join("vault.key");
    let mut key = fs::read(&key_path).unwrap();
    key[0] ^= 1;
    fs::write(&key_path, &key).unwrap();
    assert!(store.load_catalog().is_err());
    assert!(lease.write_session(&SessionSnapshot::default()).is_err());
    assert_eq!(fs::read(&path).unwrap(), catalog_bytes);
    assert_eq!(fs::read(&session).unwrap(), session_bytes);
    fs::remove_file(&key_path).unwrap();
    assert!(store.create_profile("Do not regenerate").is_err());
    assert!(!key_path.exists());
    assert_eq!(fs::read(&path).unwrap(), catalog_bytes);
}

#[test]
fn distinct_plaintext_left_beside_committed_ciphertext_is_preserved_instead_of_deleted() {
    let (_temp, store) = setup();
    let catalog = store.load_catalog().unwrap();
    let path = store.root_path().join("profiles.json");
    write_document(&path, &catalog, MAX_CATALOG_BYTES).unwrap();
    let bytes = fs::read(&path).unwrap();
    assert!(store.load_catalog().is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    fs::remove_file(path).unwrap();
    let lease = store.lock_profile(&catalog.default_profile).unwrap();
    lease.write_session(&SessionSnapshot::default()).unwrap();
    let path = store
        .profile_directory(&catalog.default_profile)
        .unwrap()
        .join("session.json");
    write_document(&path, &snapshot(), MAX_SESSION_BYTES).unwrap();
    let bytes = fs::read(&path).unwrap();
    assert!(lease.read_session().is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn global_reset_requires_every_proof_and_only_triggers_from_unlock() {
    let (temp, store) = setup();
    let first = store.load_catalog().unwrap().profiles.remove(0);
    let id = first.id.clone();
    store.protect_profile(first, Some(&pattern())).unwrap();
    let second = store
        .create_profile("Autre")
        .unwrap()
        .profiles
        .pop()
        .unwrap();
    let other = second.id.clone();
    store.protect_profile(second, Some(&wrong())).unwrap();
    let proofs = vec![(id.clone(), pattern()), (other.clone(), wrong())];
    let reset = PatternSecret::new(vec![0, 4, 8, 12, 13, 14, 15]).unwrap();
    assert!(store.configure_reset(&proofs[..1], Some(&reset)).is_err());
    assert!(store.configure_reset(&proofs, Some(&wrong())).is_err());
    let catalog = store.configure_reset(&proofs, Some(&reset)).unwrap();
    assert!(catalog.reset_enabled);
    assert!(store
        .protect_profile(catalog.profile(&id).unwrap().clone(), Some(&reset))
        .is_err());
    assert!(!store.vault.reset_requested());
    let lease = store.lock_profile(&id).unwrap();
    lease.write_session(&snapshot()).unwrap();
    drop(lease);
    let cfg = temp.path().join("config");
    fs::create_dir(&cfg).unwrap();
    fs::write(cfg.join("appearance.xgen"), b"appearance").unwrap();
    fs::write(cfg.join("appearance.json"), b"legacy").unwrap();
    fs::write(cfg.join("export.json"), b"personal").unwrap();
    fs::write(store.root_path().join("download"), b"personal").unwrap();
    let old_key = fs::read(store.root_path().join("vault.key")).unwrap();
    store.forget_unlocked_profiles();
    assert!(matches!(
        store.submit_unlock(&id, &pattern()).unwrap(),
        UnlockOutcome::Unlocked(_)
    ));
    assert!(matches!(
        store.submit_unlock(&other, &reset).unwrap(),
        UnlockOutcome::Reset
    ));
    assert!(store.vault.authenticated_reset().unwrap());
    assert!(store.load_catalog().is_err());
    // Simulate process replacement with a new vault, before the GUI is created.
    let vault = AppDataVault::for_test(store.root_path().to_owned()).unwrap();
    let _guard = crate::Installation::enter(&vault, &cfg.join("appearance.xgen")).unwrap();
    assert!(!store.root_path().join("profiles").exists());
    assert!(!store.root_path().join("profiles.xgen").exists());
    assert!(!store.root_path().join("vault.key").exists());
    assert!(!cfg.join("appearance.xgen").exists() && !cfg.join("appearance.json").exists());
    assert_eq!(fs::read(cfg.join("export.json")).unwrap(), b"personal");
    assert_eq!(
        fs::read(store.root_path().join("download")).unwrap(),
        b"personal"
    );
    let new = JsonProfileStore::with_vault(vault)
        .unwrap()
        .load_catalog()
        .unwrap();
    assert_eq!(new.profiles.len(), 1);
    assert_eq!(new.profiles[0].name, "Personnel");
    assert_ne!(new.default_profile, id);
    assert!(!new.reset_enabled);
    assert_ne!(
        fs::read(store.root_path().join("vault.key")).unwrap(),
        old_key
    );
}

#[test]
fn global_reset_invalid_intent_and_symlink_are_fail_closed_and_retryable() {
    use std::os::unix::fs::symlink;
    let (temp, store) = setup();
    store.load_catalog().unwrap();
    let catalog = store.root_path().join("profiles.xgen");
    let original = fs::read(&catalog).unwrap();
    let appearance = temp.path().join("cfg/appearance.xgen");
    fs::create_dir(appearance.parent().unwrap()).unwrap();
    let external = temp.path().join("personal");
    fs::write(&external, b"preserve").unwrap();
    symlink(&external, &appearance).unwrap();
    fs::write(store.root_path().join("reset.request"), b"invalid").unwrap();
    assert!(crate::Installation::enter(&store.vault, &appearance).is_err());
    assert_eq!(fs::read(&catalog).unwrap(), original);
    store.vault.request_reset_unlocked().unwrap();
    assert!(crate::Installation::enter(&store.vault, &appearance).is_err());
    assert!(store.vault.authenticated_reset().unwrap());
    assert_eq!(fs::read(&external).unwrap(), b"preserve");
    fs::remove_file(&appearance).unwrap();
    let _installation = crate::Installation::enter(&store.vault, &appearance).unwrap();
    assert!(!catalog.exists());
    assert!(!store.vault.reset_requested());
    assert_eq!(fs::read(&external).unwrap(), b"preserve");
}

#[test]
fn persistent_cookie_storage_is_profile_bound_and_independent_of_history() {
    use genez_application::site_cookies::{Access, CookieStore};
    let (_temp, store) = setup();
    let mut profile = store.load_catalog().unwrap().profiles.remove(0);
    let id = profile.id.clone();
    let url = url::Url::parse("https://private.example.test/").unwrap();
    let mut jar = CookieStore::default();
    let access = Access::resource(&profile.settings, &url, &url, true);
    assert!(jar.set(&access, "short=session; Path=/"));
    assert!(jar.set(&access, "sid=unique-secret; Max-Age=600; HttpOnly; Secure"));
    let lease = store.lock_profile(&id).unwrap();
    lease.write_cookies(&jar.snapshot()).unwrap();
    lease.write_session(&snapshot()).unwrap();
    let path = store.profile_directory(&id).unwrap().join("cookies.xgen");
    let ciphertext = fs::read(&path).unwrap();
    assert!(!String::from_utf8_lossy(&ciphertext).contains("unique-secret"));
    profile.settings.history_disabled = true;
    store.update_profile(profile.clone()).unwrap();
    assert!(lease.read_session().unwrap().is_none());
    lease.write_session(&snapshot()).unwrap();
    assert!(!store
        .profile_directory(&id)
        .unwrap()
        .join("session.xgen")
        .exists());
    jar.restore(lease.read_cookies().unwrap());
    assert_eq!(
        jar.header(&Access::resource(&profile.settings, &url, &url, true))
            .as_deref(),
        Some("sid=unique-secret")
    );
    let other = store
        .create_profile("Autre")
        .unwrap()
        .profiles
        .pop()
        .unwrap();
    let other_lease = store.lock_profile(&other.id).unwrap();
    fs::write(
        store
            .profile_directory(&other.id)
            .unwrap()
            .join("cookies.xgen"),
        ciphertext,
    )
    .unwrap();
    assert!(other_lease.read_cookies().is_err());
    profile.settings.cookies = genez_domain::security::CookiePolicy::Session;
    store.update_profile(profile).unwrap();
    assert!(!path.exists());
}

fn phrase() -> ProfileSecret {
    ProfileSecret::passphrase("nuages légers près du lac 27".into()).unwrap()
}

#[test]
fn passphrase_replaces_the_only_key_slot_without_losing_sessions() {
    let (_temp, store) = setup();
    let mut profile = store.load_catalog().unwrap().profiles.remove(0);
    let id = profile.id.clone();
    profile.lock_minutes = 0; // previous default for unprotected profiles
    store
        .lock_profile(&id)
        .unwrap()
        .write_session(&snapshot())
        .unwrap();
    let catalog = store.protect_profile(profile, Some(&phrase())).unwrap();
    assert_eq!(catalog.profiles[0].lock_minutes, 5);
    assert!(matches!(
        store.load_stored().unwrap().profiles[0].protection,
        KeyProtection::Passphrase(_)
    ));
    let restart = || JsonProfileStore::for_test(store.root_path().to_owned()).unwrap();
    let locked = restart().load_catalog().unwrap().profiles.remove(0);
    assert!(locked.locked);
    assert_eq!(locked.protection, ProfileProtection::Passphrase);
    assert!(restart().lock_profile(&id).is_err());
    assert!(restart().unlock_profile(&id, &pattern()).is_err());
    let bytes = fs::read(store.root_path().join("profiles.xgen")).unwrap();
    let original = phrase();
    assert!(!bytes
        .windows(original.as_bytes().len())
        .any(|w| w == original.as_bytes()));
    let other = ProfileSecret::passphrase("nuages légers près du lac 28".into()).unwrap();
    let reopened = restart();
    assert!(reopened.submit_unlock(&id, &other).is_err());
    assert!(reopened.submit_unlock(&id, &phrase()).is_err()); // backoff
    assert_eq!(
        fs::read(store.root_path().join("profiles.xgen")).unwrap(),
        bytes
    );
    let reopened = restart();
    let mut current = reopened
        .unlock_profile(&id, &phrase())
        .unwrap()
        .profiles
        .remove(0);
    current.lock_minutes = 0;
    reopened.update_profile(current.clone()).unwrap();
    assert_eq!(
        reopened.lock_profile(&id).unwrap().read_session().unwrap(),
        Some(snapshot())
    );
    reopened.protect_profile(current, Some(&pattern())).unwrap();
    assert!(store.load_catalog().unwrap().profiles[0].locked);
    assert!(restart().unlock_profile(&id, &phrase()).is_err());
    let reopened = restart();
    let current = reopened
        .unlock_profile(&id, &pattern())
        .unwrap()
        .profiles
        .remove(0);
    assert_eq!(current.lock_minutes, 0);
    reopened.protect_profile(current, Some(&phrase())).unwrap();
    assert!(restart().unlock_profile(&id, &pattern()).is_err());
    let reopened = restart();
    let profile = reopened
        .unlock_profile(&id, &phrase())
        .unwrap()
        .profiles
        .remove(0);
    assert_eq!(
        reopened.lock_profile(&id).unwrap().read_session().unwrap(),
        Some(snapshot())
    );
    reopened.protect_profile(profile, None).unwrap();
    assert_eq!(
        restart().load_catalog().unwrap().profiles[0].protection,
        ProfileProtection::Device
    );
}

// Control time without sleeping or depending on Argon2 speed on the test host.
fn set_retry_delay(store: &JsonProfileStore, id: &ProfileId, delay: Duration) {
    store.failures.lock().unwrap().get_mut(id).unwrap().1 = Instant::now() + delay;
}

#[test]
fn mixed_reset_requires_all_credentials_and_only_accepts_a_gesture_at_a_gesture_prompt() {
    let (_temp, store) = setup();
    let first = store.load_catalog().unwrap().profiles.remove(0);
    let id = first.id.clone();
    store
        .protect_profile(first.clone(), Some(&pattern()))
        .unwrap();
    let second = store
        .create_profile("Autre")
        .unwrap()
        .profiles
        .pop()
        .unwrap();
    let other = second.id.clone();
    store.protect_profile(second, Some(&phrase())).unwrap();
    let proofs = [(id.clone(), pattern()), (other.clone(), phrase())];
    assert!(store.configure_reset(&proofs[..1], Some(&wrong())).is_err());
    assert!(store.configure_reset(&proofs, Some(&phrase())).is_err());
    assert!(store
        .configure_reset(
            &[(id.clone(), pattern()), (other.clone(), wrong())],
            Some(&wrong())
        )
        .is_err());
    set_retry_delay(&store, &other, Duration::from_secs(60));
    assert!(store.configure_reset(&proofs, Some(&wrong())).is_err());
    set_retry_delay(&store, &other, Duration::ZERO);
    store.configure_reset(&proofs, Some(&wrong())).unwrap();
    assert!(store.protect_profile(first, Some(&phrase())).is_err());
    store.forget_unlocked_profiles();
    assert!(store.submit_unlock(&other, &wrong()).is_err());
    assert!(!store.vault.reset_requested());
    set_retry_delay(&store, &other, Duration::from_secs(60));
    assert!(store.configure_reset(&proofs, None).is_err());
    set_retry_delay(&store, &other, Duration::ZERO);
    assert!(!store.configure_reset(&proofs, None).unwrap().reset_enabled);
}

#[test]
fn failed_unlock_does_not_leave_a_key_when_another_document_is_invalid() {
    let (_temp, store) = setup();
    let profile = store.load_catalog().unwrap().profiles.remove(0);
    let id = profile.id.clone();
    store.protect_profile(profile, Some(&phrase())).unwrap();
    store.create_profile("Autre").unwrap();
    store.forget_unlocked_profiles();
    let mut stored = store.load_stored().unwrap();
    let document = std::mem::take(&mut stored.profiles[1].document);
    store.save_stored(&stored).unwrap();
    assert!(store.unlock_profile(&id, &phrase()).is_err());
    stored.profiles[1].document = document;
    store.save_stored(&stored).unwrap();
    assert!(store.load_catalog().unwrap().profile(&id).unwrap().locked);
    assert!(store.lock_profile(&id).is_err());
}

#[test]
fn failed_cleanup_after_protection_requires_unlock_again() {
    let (_temp, store) = setup();
    let mut profile = store.load_catalog().unwrap().profiles.remove(0);
    let id = profile.id.clone();
    profile.restore_tabs = false;
    let path = store.profile_directory(&id).unwrap().join("session.xgen");
    fs::create_dir(&path).unwrap();
    assert!(store.protect_profile(profile, Some(&phrase())).is_err());
    assert!(path.is_dir());
    fs::remove_dir(path).unwrap();
    assert!(store.load_catalog().unwrap().profile(&id).unwrap().locked);
    assert!(store.unlock_profile(&id, &phrase()).is_ok());
}

#[test]
fn missing_catalog_never_initializes_a_new_vault_over_old_data() {
    let (_temp, store) = setup();
    let original = store.load_catalog().unwrap();
    let root = store.root_path();
    let path = root.join("profiles.xgen");
    let bytes = fs::read(&path).unwrap();
    let slot = fs::read(root.join("vault.key")).unwrap();
    fs::remove_file(&path).unwrap();
    // An installation can have no saved sessions, including after clearing history.
    assert!(store.load_catalog().is_err());
    let reopened = JsonProfileStore::for_test(root.to_owned()).unwrap();
    assert!(reopened.create_profile("Replacement").is_err());
    assert!(!path.exists());
    write_document(&root.join("profiles.json"), &original, MAX_CATALOG_BYTES).unwrap();
    assert!(reopened.load_catalog().is_err());
    assert!(root.join("profiles.json").exists());
    assert!(!path.exists());
    assert_eq!(fs::read(root.join("vault.key")).unwrap(), slot);
    fs::remove_file(root.join("profiles.json")).unwrap();
    atomic_write(&path, &bytes).unwrap();
    assert_eq!(reopened.load_catalog().unwrap(), original);
}

#[test]
fn orphaned_private_files_block_creation_even_with_a_legacy_marker() {
    for name in [
        "cookies.xgen",
        "favorites.xgen",
        "running.xgen",
        "session.xgen",
        "session.json",
    ] {
        let (_temp, store) = setup();
        let id = new_id().unwrap();
        let path = store.profile_directory(&id).unwrap().join(name);
        atomic_write(&path, b"preserve").unwrap();
        assert!(store.load_catalog().is_err(), "{name}");
        assert!(!store.root_path().join("profiles.xgen").exists());
        assert!(!store.root_path().join("vault.key").exists());
        assert_eq!(fs::read(path).unwrap(), b"preserve");
    }
}

#[test]
fn reset_proofs_and_unlock_share_the_same_retry_delay() {
    let (_temp, store) = setup();
    let profile = store.load_catalog().unwrap().profiles.remove(0);
    let id = profile.id.clone();
    store.protect_profile(profile, Some(&phrase())).unwrap();
    store.forget_unlocked_profiles();
    let incorrect = ProfileSecret::passphrase("une autre phrase pour le test".into()).unwrap();
    assert!(store
        .configure_reset(&[(id.clone(), incorrect)], None)
        .is_err());
    assert_eq!(store.failures.lock().unwrap()[&id].0, 1);
    set_retry_delay(&store, &id, Duration::from_secs(60));
    assert!(store.unlock_profile(&id, &phrase()).is_err());
    assert!(store
        .configure_reset(&[(id.clone(), phrase())], None)
        .is_err());
    assert!(store.load_catalog().unwrap().profiles[0].locked);
    assert!(!store.vault.reset_requested());
}
