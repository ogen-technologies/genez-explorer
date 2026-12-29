use super::*;

const PATTERN: [u8; 8] = [0, 1, 5, 9, 10, 6, 2, 3];
const OTHER_PATTERN: [u8; 8] = [0, 4, 5, 9, 10, 6, 2, 3];

fn key() -> Zeroizing<[u8; KEY_BYTES]> {
    let mut key = Zeroizing::new([0; KEY_BYTES]);
    for (index, byte) in key.iter_mut().enumerate() {
        *byte = (index + 1) as u8;
    }
    key
}

#[test]
fn local_cipher_uses_fresh_xgf3_and_rejects_other_keys_and_contexts() {
    let master = key();
    let cipher = LocalCipher::new(&master[..]).unwrap();
    let first = cipher.seal(b"local data", "profile:a:session:v1").unwrap();
    let second = cipher.seal(b"local data", "profile:a:session:v1").unwrap();
    assert_ne!(first, second);
    assert!(first.starts_with(b"XGF3\x03\x03\x03\x09"));
    assert!(!needs_v3_migration(&first));
    for suite in [0x01, 0x08, 0x0a] {
        let mut wrong_suite = first.clone();
        wrong_suite[7] = suite;
        assert!(cipher.open(&wrong_suite, "profile:a:session:v1").is_err());
        assert!(open_v3(&master[..], &wrong_suite, b"profile:a:session:v1", 64).is_err());
    }
    assert_eq!(
        &*cipher.open(&first, "profile:a:session:v1").unwrap(),
        b"local data"
    );
    assert!(cipher.open(&first, "profile:b:session:v1").is_err());
    let different = derive_key(&master[..], "different-master").unwrap();
    assert!(LocalCipher::new(&different[..])
        .unwrap()
        .open(&first, "profile:a:session:v1")
        .is_err());
    assert!(cipher
        .open(b"legacy plaintext JSON", "profile:a:session:v1")
        .is_err());
}

#[test]
fn v7_javascript_file_authenticates_with_the_browser_context() {
    // @ogen-technologies/gen-cypher 7.0.0, GenCypherFile.transformFile,
    // 2 KiB records, master bytes 1..=64 and the Genez v7 static/file AAD.
    let envelope = include_bytes!("../tests/fixtures/xgen-v7-js.xgen");
    let context = b"genez:session:v2:0123456789abcdef0123456789abcdef";
    let cipher = LocalCipher::new(&key()[..]).unwrap();
    assert_eq!(&*cipher.open(envelope, context).unwrap(), &[0x59; 2185]);
    assert!(cipher.open(envelope, b"genez:catalog:v2").is_err());
}

#[test]
fn multirecord_files_authenticate_the_last_record_before_returning_any_plaintext() {
    let master = key();
    let cipher = LocalCipher::new(&master[..]).unwrap();
    let plaintext = vec![0x59; CHUNK_BYTES + 137];
    let encoded = cipher.seal(&plaintext, b"multi-record").unwrap();
    assert_eq!(
        &*cipher.open(&encoded, b"multi-record").unwrap(),
        &plaintext
    );
    let mut altered = encoded.clone();
    let last = altered.len() - 1;
    altered[last] ^= 1;
    assert!(cipher.open(&altered, "multi-record").is_err());
    assert!(cipher
        .open(&encoded[..encoded.len() - 1], "multi-record")
        .is_err());
    altered = encoded.clone();
    altered.push(0);
    assert!(cipher.open(&altered, "multi-record").is_err());
    assert!(cipher
        .open_limited(&encoded, b"multi-record", CHUNK_BYTES)
        .is_err());
}

#[test]
fn derived_keys_are_stable_and_separated_by_exact_context_bytes() {
    let master = key();
    let catalog = derive_key(&master[..], "catalog:v1").unwrap();
    let again = derive_key(&master[..], b"catalog:v1").unwrap();
    let session = derive_key(&master[..], "session:v1").unwrap();
    assert_eq!(catalog[..], again[..]);
    assert_ne!(catalog[..], session[..]);
    assert!(derive_key(&master[..], "").is_err());
    assert!(LocalCipher::new(&[0; 32]).is_err());
    assert!(LocalCipher::new(&[0; KEY_BYTES]).is_err());
}

#[test]
fn pattern_key_slot_roundtrips_and_rejects_wrong_traces_context_and_modified_parameters() {
    let master = key();
    let wrapped = wrap_key(&PATTERN, &master[..], "profile:a:key:v1").unwrap();
    assert!(STANDARD
        .decode(&wrapped.wrapped_key_b64)
        .unwrap()
        .starts_with(HEADER));
    let serialized = serde_json::to_vec(&wrapped).unwrap();
    let restored: PatternWrap = serde_json::from_slice(&serialized).unwrap();
    assert_eq!(
        unwrap_key(&PATTERN, &restored, "profile:a:key:v1").unwrap()[..],
        master[..]
    );
    assert!(unwrap_key(&OTHER_PATTERN, &restored, "profile:a:key:v1").is_err());
    assert!(unwrap_key(&PATTERN, &restored, "profile:b:key:v1").is_err());
    let mut invalid = restored.clone();
    invalid.memory_kib = u32::MAX;
    assert!(unwrap_key(&PATTERN, &invalid, "profile:a:key:v1").is_err());
    invalid = restored.clone();
    invalid.time_cost = 1;
    assert!(unwrap_key(&PATTERN, &invalid, "profile:a:key:v1").is_err());
    invalid = restored.clone();
    let mut salt = STANDARD.decode(&invalid.salt_b64).unwrap();
    salt[0] ^= 1;
    invalid.salt_b64 = STANDARD.encode(salt);
    assert!(unwrap_key(&PATTERN, &invalid, "profile:a:key:v1").is_err());
}

#[test]
fn pattern_validation_rejects_ambiguous_or_invalid_input_before_derivation() {
    for invalid in [
        &[0, 1, 2, 3, 4][..],
        &[0, 1, 2, 3, 4, 4],
        &[0, 1, 2, 3, 4, 16],
    ] {
        assert!(wrap_key(invalid, &key()[..], "profile:a:key:v1").is_err());
    }
    assert!(validate_pattern(&(0..16).collect::<Vec<_>>()).is_ok());
    assert!(wrap_key(&PATTERN, &[1; 32], "profile:a:key:v1").is_err());
}

#[test]
fn bounded_writer_does_not_allocate_or_commit_bytes_after_its_limit() {
    let mut output = vec![1, 2];
    let mut writer = BoundedWriter::new(&mut output, 3);
    assert!(writer.write_all(&[3, 4]).is_err());
    assert_eq!(output, [1, 2]);
}

#[test]
fn passphrase_wrap_pins_argon2id_policy_and_authenticates_the_profile() {
    use genez_application::profiles::ProfileSecret;
    let phrase = ProfileSecret::passphrase("rives et brume, 7 étangs".into()).unwrap();
    let dek = key();
    let slot = wrap_passphrase(&phrase, dek.as_ref(), b"profile:a").unwrap();
    let second = wrap_passphrase(&phrase, dek.as_ref(), b"profile:a").unwrap();
    assert_ne!(slot.salt_b64, second.salt_b64);
    assert_eq!(STANDARD.decode(&slot.salt_b64).unwrap().len(), 32);
    assert_eq!(
        (
            slot.version,
            slot.argon2_version,
            slot.memory_kib,
            slot.time_cost,
            slot.parallelism
        ),
        (2, 0x13, 65536, 3, 4)
    );
    let open = |slot: &PatternWrap, context: &[u8]| {
        unwrap_profile_key(phrase.as_bytes(), slot, context, UnlockSuite::Passphrase)
    };
    assert!(open(&slot, b"profile:a").unwrap().0.as_ref() == dek.as_ref());
    assert!(open(&slot, b"profile:b").is_err());
    assert!(unwrap_key(&PATTERN, &slot, b"profile:a").is_err());
    for invalid in [
        PatternWrap {
            memory_kib: u32::MAX,
            ..slot.clone()
        },
        PatternWrap {
            time_cost: 1,
            ..slot.clone()
        },
        PatternWrap {
            parallelism: 1,
            ..slot.clone()
        },
        PatternWrap {
            version: 1,
            ..slot.clone()
        },
        PatternWrap {
            salt_b64: second.salt_b64,
            ..slot
        },
    ] {
        assert!(open(&invalid, b"profile:a").is_err());
    }
}
