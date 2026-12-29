use super::*;
use crate::{keyring::MemoryKeyring, Installation};
use std::fs;

struct BrokenLookup;
impl Keyring for BrokenLookup {
    fn store(&self, _: &str, _: &SecretKey) -> Result<(), String> {
        Ok(())
    }
    fn lookup(&self, _: &str) -> Result<SecretKey, String> {
        random_key()
    }
    fn clear(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn legacy_key_is_migrated_only_after_authenticated_readback() {
    let dir = tempfile::tempdir().unwrap();
    let mut vault = AppDataVault::at(dir.path().join("vault")).unwrap();
    private_directory(&vault.root).unwrap();
    let path = vault.root.join("vault.key");
    let info = vault.root.join("vault.info");
    let legacy = random_key().unwrap();
    let context = b"fixture";
    let key = application_key(legacy.as_ref(), context).unwrap();
    let cipher = LocalCipher::new(key.as_ref()).unwrap();
    let sealed = cipher.seal(b"held across upgrade", context).unwrap();
    atomic_write(&path, legacy.as_ref()).unwrap();
    atomic_write(&info, V1).unwrap();
    vault.keyring = Arc::new(BrokenLookup);
    assert!(vault.open(&sealed, context).is_err());
    assert!(fs::read(&path).unwrap() == legacy.as_ref());
    assert_eq!(fs::read(&info).unwrap(), V1);
    vault.keyring = Arc::new(MemoryKeyring::default());
    assert_eq!(
        &**vault.open(&sealed, context).unwrap(),
        b"held across upgrade"
    );
    let slot = fs::read(&path).unwrap();
    assert!(slot.starts_with(MAGIC));
    assert!(!slot.windows(KEY_BYTES).any(|w| w == legacy.as_ref()));
    assert_eq!(fs::read(&info).unwrap(), V2);
    // Crash between the two renames: the slot is authoritative.
    atomic_write(&info, V1).unwrap();
    vault.detached().open(&sealed, context).unwrap();
    assert_eq!(fs::read(&info).unwrap(), V2);
    assert_eq!(fs::read(&path).unwrap(), slot);
    atomic_write(&path, legacy.as_ref()).unwrap();
    assert!(vault.detached().open(&sealed, context).is_err());
}

#[test]
fn missing_wrong_or_corrupt_keyring_binding_never_creates_a_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let mut vault = AppDataVault::at(dir.path().join("vault")).unwrap();
    let ring = Arc::new(MemoryKeyring::default());
    vault.keyring = Arc::new(BrokenLookup);
    let path = vault.root.join("vault.key");
    assert!(vault.seal(b"data", b"fixture").is_err());
    assert!(!path.exists());
    vault.keyring = ring.clone();
    vault.seal(b"data", b"fixture").unwrap();
    let original = fs::read(&path).unwrap();
    let id = slot_id(&original).unwrap();
    let key = ring.lookup(&id).unwrap();
    ring.clear(&id).unwrap();
    assert!(vault.detached().seal(b"new", b"fixture").is_err());
    assert!(ring.0.lock().unwrap().is_empty());
    ring.store(&id, &random_key().unwrap()).unwrap();
    assert!(vault.detached().seal(b"new", b"fixture").is_err());
    assert_eq!(fs::read(&path).unwrap(), original);
    ring.store(&id, &key).unwrap();
    let mut altered = original;
    *altered.last_mut().unwrap() ^= 1;
    atomic_write(&path, &altered).unwrap();
    assert!(vault.detached().seal(b"new", b"fixture").is_err());
    assert_eq!(fs::read(&path).unwrap(), altered);
}

fn exercise_keyring(provider: Arc<dyn Keyring>) {
    let dir = tempfile::tempdir().unwrap();
    let mut vault = AppDataVault::at(dir.path().join("vault")).unwrap();
    vault.keyring = provider.clone();
    let path = vault.root.join("vault.key");
    let sealed = vault.seal(b"test only", b"fixture").unwrap();
    let id = slot_id(&fs::read(&path).unwrap()).unwrap();
    let fresh = vault.detached();
    assert_eq!(&**fresh.open(&sealed, b"fixture").unwrap(), b"test only");
    fresh.request_reset_unlocked().unwrap();
    let appearance = dir.path().join("cfg/appearance.xgen");
    let _guard = Installation::enter(&vault.detached(), &appearance).unwrap();
    assert!(!path.exists());
    assert!(provider.lookup(&id).is_err());
}

#[test]
fn reset_retires_only_the_authenticated_keyring_entry() {
    let ring = Arc::new(MemoryKeyring::default());
    ring.store("unrelated", &random_key().unwrap()).unwrap();
    exercise_keyring(ring.clone());
    assert!(ring.lookup("unrelated").is_ok());
}

#[test]
fn existing_appearance_without_the_vault_prevents_reinitialization() {
    let dir = tempfile::tempdir().unwrap();
    let vault = AppDataVault::for_test(dir.path().join("vault")).unwrap();
    let appearance = dir.path().join("appearance.xgen");
    fs::write(&appearance, b"private").unwrap();
    assert!(Installation::enter(&vault, &appearance).is_err());
    assert!(!vault.root.join("vault.key").exists());
    assert_eq!(fs::read(appearance).unwrap(), b"private");
}

#[test]
#[ignore = "requires dbus-run-session, gnome-keyring-daemon and libsecret-tools"]
fn isolated_secret_service_roundtrip() {
    use std::{env, process::Command};
    const TEST: &str = "local_vault::tests::isolated_secret_service_roundtrip";
    let tool =
        env::var_os("GENEZ_TEST_SECRET_TOOL").unwrap_or_else(|| "/usr/bin/secret-tool".into());
    if let Some(phase) = env::var_os("GENEZ_TEST_KEYRING_PHASE") {
        let home = PathBuf::from(env::var_os("HOME").unwrap());
        assert!(home.join("disposable-keyring-test").is_file());
        let provider = Arc::new(SecretTool(tool.into()));
        let mut vault = AppDataVault::at(home.join("vault")).unwrap();
        vault.keyring = provider.clone();
        let path = vault.root.join("vault.key");
        let fixture = home.join("fixture.xgen");
        if phase == "create" {
            private_directory(&vault.root).unwrap();
            atomic_write(&path, random_key().unwrap().as_ref()).unwrap();
            let sealed = vault.seal(b"persistent fixture", b"fixture").unwrap();
            atomic_write(&fixture, &sealed).unwrap();
            assert!(fs::read(path).unwrap().starts_with(MAGIC));
        } else {
            assert_eq!(phase, "reopen");
            let id = slot_id(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(
                &**vault.open(&fs::read(fixture).unwrap(), b"fixture").unwrap(),
                b"persistent fixture"
            );
            vault.request_reset_unlocked().unwrap();
            let _guard =
                Installation::enter(&vault.detached(), &home.join("cfg/appearance.xgen")).unwrap();
            assert!(!path.exists());
            assert!(provider.lookup(&id).is_err());
        }
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    private_directory(dir.path()).unwrap();
    fs::write(dir.path().join("disposable-keyring-test"), []).unwrap();
    // Two independent desktop sessions. Only the disposable HOME survives.
    for phase in ["create", "reopen"] {
        let runtime = tempfile::tempdir().unwrap();
        private_directory(runtime.path()).unwrap();
        let status = Command::new("/usr/bin/dbus-run-session")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", dir.path())
            .env("XDG_RUNTIME_DIR", runtime.path())
            .env("GENEZ_TEST_SECRET_TOOL", &tool)
            .env("GENEZ_TEST_KEYRING_PHASE", phase)
            .args(["--", "sh", "-ec", r#"
                printf %s 'disposable fixture' | gnome-keyring-daemon --unlock --components=secrets --control-directory="$XDG_RUNTIME_DIR/keyring" >/dev/null
                exec "$1" --ignored --exact "$2"
            "#, "test"])
            .arg(env::current_exe().unwrap())
            .arg(TEST)
            .status().unwrap();
        assert!(status.success(), "isolated keyring phase {phase} failed");
    }
}
