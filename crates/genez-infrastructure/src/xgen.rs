//! Gen Cypher 7 local storage. XGF3 and the symmetric wire version remain 3.
//!
//! All operations are synchronous and belong on the persistence worker. This
//! module performs no filesystem access and never changes the sites' TLS.
use std::io::{self, Cursor, Write};

use argon2::{Algorithm, Argon2, Block, Params, Version};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use gen_cypher::{DecodeFormat, FileCipher, FileOptions, GenCypher, SymmetricOptions};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha3::{Digest, Sha3_512};
use zeroize::{Zeroize, Zeroizing};

pub const KEY_BYTES: usize = 64;
pub const MAX_PLAINTEXT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_CIPHERTEXT_BYTES: usize = 32 * 1024 * 1024;
pub const PATTERN_MIN_POINTS: usize = 6;
pub const PATTERN_MAX_POINTS: usize = 16;
const MAX_CONTEXT_BYTES: usize = 4096;
const CHUNK_BYTES: usize = FileCipher::SAFE_DEFAULT_PLAIN_CHUNK_SIZE;
const WRAP_MAX_BYTES: usize = 32 * 1024;
const SALT_BYTES: usize = 32;
const ARGON_MEMORY_KIB: u32 = 64 * 1024;
const ARGON_TIME: u32 = 3;
const ARGON_PARALLELISM: u32 = 1;
const PASSPHRASE_PARALLELISM: u32 = 4;
const ARGON_VERSION: u32 = 0x13;
const STATIC_AAD: &[u8] = b"genez:local-store:xgen7:v1";
const AUTHENTICATION_ERROR: &str = "Déchiffrement impossible : clé, contexte ou données invalides.";

// Pin the protocol separately from the Cargo package version. A suite change
// requires an explicit migration, even if the file magic stays identical.
const _: () = {
    assert!(FileCipher::FILE_FORMAT_VERSION == 3);
    assert!(gen_cypher::VERSION == 3);
    assert!(gen_cypher::SUITE_ID == 0x0309);
};
pub const HEADER: &[u8; 8] = b"XGF3\x03\x03\x03\x09";
pub(crate) type SecretKey = Zeroizing<[u8; KEY_BYTES]>;

/// Routing hint only. The reader always authenticates the full header and file.
pub fn needs_v3_migration(envelope: &[u8]) -> bool {
    envelope.starts_with(genez_xgen_v3_reader::HEADER)
}

pub(crate) fn open_v3(
    master: &[u8],
    envelope: &[u8],
    context: &[u8],
    limit: usize,
) -> Result<Zeroizing<Vec<u8>>, String> {
    let aad = frame_context(b"genez:object:v1", context)?;
    genez_xgen_v3_reader::open(master, envelope, &aad, limit)
        .map_err(|_| AUTHENTICATION_ERROR.to_owned())
}

/// The cipher owns an independent, erased-on-drop copy of the supplied key.
/// It deliberately does not implement Clone, Debug or secret serialization.
pub struct LocalCipher {
    cipher: GenCypher,
}

impl LocalCipher {
    pub fn new(master: &[u8]) -> Result<Self, String> {
        if master.len() != KEY_BYTES {
            return Err("Une clé locale doit contenir exactement 64 octets.".into());
        }
        let cipher = GenCypher::new(
            master,
            &[],
            SymmetricOptions {
                // Fresh salt, IV and layout nonce are generated per envelope.
                salt: None,
                pepper: None,
                aad_static: Some(STATIC_AAD),
            },
        )
        .map_err(|_| "Clé locale XGEN invalide.".to_owned())?;
        Ok(Self { cipher })
    }

    /// Authenticate the object context, manifest and every XGF3 record.
    pub fn seal(&self, plaintext: &[u8], context: impl AsRef<[u8]>) -> Result<Vec<u8>, String> {
        if plaintext.len() > MAX_PLAINTEXT_BYTES {
            return Err("Les données locales dépassent la limite de 16 Mio.".into());
        }
        let aad = frame_context(b"genez:object:v1", context.as_ref())?;
        let mut output = Vec::new();
        let mut writer = BoundedWriter::new(&mut output, MAX_CIPHERTEXT_BYTES);
        FileCipher::new(&self.cipher)
            .encode_v3(
                &mut Cursor::new(plaintext),
                &mut writer,
                plaintext.len() as u64,
                FileOptions {
                    chunk_size: CHUNK_BYTES,
                    aad: Some(&aad),
                    max_output_bytes: MAX_CIPHERTEXT_BYTES as u64,
                    decode_format: DecodeFormat::V3,
                },
            )
            .map_err(|_| "Le chiffrement local XGEN a échoué.".to_owned())?;
        Ok(output)
    }

    /// During migration, verify the new suite before replacing the only copy.
    pub(crate) fn seal_verified(
        &self,
        plaintext: &[u8],
        context: &[u8],
    ) -> Result<Vec<u8>, String> {
        let sealed = self.seal(plaintext, context)?;
        let verified = self.open_limited(&sealed, context, plaintext.len())?;
        if *verified != plaintext {
            return Err(AUTHENTICATION_ERROR.into());
        }
        Ok(sealed)
    }

    pub fn open(
        &self,
        envelope: &[u8],
        context: impl AsRef<[u8]>,
    ) -> Result<Zeroizing<Vec<u8>>, String> {
        self.open_limited(envelope, context.as_ref(), MAX_PLAINTEXT_BYTES)
    }

    pub(crate) fn open_limited(
        &self,
        envelope: &[u8],
        context: &[u8],
        maximum_plaintext: usize,
    ) -> Result<Zeroizing<Vec<u8>>, String> {
        if envelope.len() > MAX_CIPHERTEXT_BYTES || !envelope.starts_with(HEADER) {
            return Err(AUTHENTICATION_ERROR.into());
        }
        let aad = frame_context(b"genez:object:v1", context)?;
        let mut output = Zeroizing::new(Vec::new());
        let mut writer = BoundedWriter::new(&mut output, maximum_plaintext);
        FileCipher::new(&self.cipher)
            .decode_v3(
                &mut Cursor::new(envelope),
                &mut writer,
                FileOptions {
                    chunk_size: CHUNK_BYTES,
                    aad: Some(&aad),
                    max_output_bytes: maximum_plaintext as u64,
                    decode_format: DecodeFormat::V3,
                },
            )
            .map_err(|_| AUTHENTICATION_ERROR.to_owned())?;
        // Partial records are never returned if a final/trailing check fails.
        Ok(output)
    }
}

pub fn random_key() -> Result<Zeroizing<[u8; KEY_BYTES]>, String> {
    let mut key = Zeroizing::new([0; KEY_BYTES]);
    getrandom::fill(&mut key[..])
        .map_err(|_| "La source d’aléa système est indisponible.".to_owned())?;
    Ok(key)
}

/// Domain-separated derivation from an already random installation/profile
/// key. This fast HKDF is intentionally never used to stretch a pattern.
pub fn derive_key(
    master: &[u8],
    context: impl AsRef<[u8]>,
) -> Result<Zeroizing<[u8; KEY_BYTES]>, String> {
    if master.len() != KEY_BYTES {
        return Err("La clé de dérivation doit contenir 64 octets.".into());
    }
    let info = Zeroizing::new(frame_context(b"genez:derive-key:v1", context.as_ref())?);
    let mut output = Zeroizing::new([0; KEY_BYTES]);
    Hkdf::<Sha3_512>::new(Some(b"genez:hkdf-sha3-512:v1"), master)
        .expand(&info, &mut output[..])
        .map_err(|_| "La dérivation de clé locale a échoué.".to_owned())?;
    Ok(output)
}

/// Public, authenticated key-slot parameters. The pattern itself, an unwrapped
/// key and a separate password verifier are never persisted here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatternWrap {
    pub version: u8,
    pub salt_b64: String,
    pub argon2_version: u32,
    pub memory_kib: u32,
    pub time_cost: u32,
    pub parallelism: u32,
    pub wrapped_key_b64: String,
}

pub fn wrap_key(
    pattern: &[u8],
    dek: &[u8],
    context: impl AsRef<[u8]>,
) -> Result<PatternWrap, String> {
    wrap_secret(pattern, dek, context.as_ref(), UnlockSuite::Pattern)
}

pub(crate) fn wrap_passphrase(
    secret: &genez_application::profiles::ProfileSecret,
    dek: &[u8],
    context: &[u8],
) -> Result<PatternWrap, String> {
    if secret.protection() != genez_application::profiles::ProfileProtection::Passphrase {
        return Err(AUTHENTICATION_ERROR.into());
    }
    wrap_secret(secret.as_bytes(), dek, context, UnlockSuite::Passphrase)
}

fn wrap_secret(
    secret: &[u8],
    dek: &[u8],
    context: &[u8],
    suite: UnlockSuite,
) -> Result<PatternWrap, String> {
    if dek.len() != KEY_BYTES {
        return Err("La clé de profil doit contenir 64 octets.".into());
    }
    validate_context(context)?;
    let mut salt = [0; SALT_BYTES];
    getrandom::fill(&mut salt)
        .map_err(|_| "La source d’aléa système est indisponible.".to_owned())?;
    let mut metadata = PatternWrap {
        version: suite.version(),
        salt_b64: STANDARD.encode(salt),
        argon2_version: ARGON_VERSION,
        memory_kib: ARGON_MEMORY_KIB,
        time_cost: ARGON_TIME,
        parallelism: suite.parallelism(),
        wrapped_key_b64: String::new(),
    };
    let key = suite.derive(secret, &salt, context)?;
    let aad = suite.context(&metadata, &salt, context)?;
    metadata.wrapped_key_b64 = STANDARD.encode(LocalCipher::new(&key[..])?.seal(dek, aad)?);
    Ok(metadata)
}

pub fn unwrap_key(
    pattern: &[u8],
    metadata: &PatternWrap,
    context: impl AsRef<[u8]>,
) -> Result<Zeroizing<[u8; KEY_BYTES]>, String> {
    unwrap_profile_key(pattern, metadata, context.as_ref(), UnlockSuite::Pattern)
        .map(|(key, _)| key)
}

#[derive(Clone, Copy)]
pub(crate) enum UnlockSuite {
    Pattern,
    MigrateV3,
    Passphrase,
}
impl UnlockSuite {
    fn version(self) -> u8 {
        match self {
            Self::Passphrase => 2,
            Self::Pattern | Self::MigrateV3 => 1,
        }
    }
    fn parallelism(self) -> u32 {
        match self {
            Self::Passphrase => PASSPHRASE_PARALLELISM,
            Self::Pattern | Self::MigrateV3 => ARGON_PARALLELISM,
        }
    }
    fn derive(self, secret: &[u8], salt: &[u8], context: &[u8]) -> Result<SecretKey, String> {
        match self {
            Self::Passphrase => stretch(secret, salt, self.parallelism()),
            Self::Pattern | Self::MigrateV3 => pattern_key(secret, salt, context),
        }
    }
}

/// Only an authenticated pending entry may request the legacy reader. Reuse
/// the same stretched key for rewrapping, without a second Argon2 invocation.
pub(crate) fn unwrap_profile_key(
    secret: &[u8],
    metadata: &PatternWrap,
    context: &[u8],
    suite: UnlockSuite,
) -> Result<(SecretKey, Option<PatternWrap>), String> {
    validate_context(context)?;
    // Do not let an untrusted header choose its own CPU/RAM allocation.
    if metadata.version != suite.version()
        || metadata.argon2_version != ARGON_VERSION
        || metadata.memory_kib != ARGON_MEMORY_KIB
        || metadata.time_cost != ARGON_TIME
        || metadata.parallelism != suite.parallelism()
        || metadata.salt_b64.len() != 44
        || metadata.wrapped_key_b64.len() > WRAP_MAX_BYTES.div_ceil(3) * 4
    {
        return Err("Paramètres de déverrouillage non pris en charge.".into());
    }
    let salt = STANDARD
        .decode(&metadata.salt_b64)
        .map_err(|_| AUTHENTICATION_ERROR.to_owned())?;
    if salt.len() != SALT_BYTES || STANDARD.encode(&salt) != metadata.salt_b64 {
        return Err(AUTHENTICATION_ERROR.into());
    }
    let envelope = STANDARD
        .decode(&metadata.wrapped_key_b64)
        .map_err(|_| AUTHENTICATION_ERROR.to_owned())?;
    let header = match suite {
        UnlockSuite::Pattern | UnlockSuite::Passphrase => HEADER,
        UnlockSuite::MigrateV3 => genez_xgen_v3_reader::HEADER,
    };
    if envelope.len() > WRAP_MAX_BYTES || !envelope.starts_with(header) {
        return Err(AUTHENTICATION_ERROR.into());
    }
    let aad = suite.context(metadata, &salt, context)?;
    let key = suite.derive(secret, &salt, context)?;
    let cipher = LocalCipher::new(&key[..])?;
    let opened = match suite {
        UnlockSuite::Pattern | UnlockSuite::Passphrase => {
            cipher.open_limited(&envelope, &aad, KEY_BYTES)?
        }
        UnlockSuite::MigrateV3 => open_v3(&key[..], &envelope, &aad, KEY_BYTES)?,
    };
    if opened.len() != KEY_BYTES {
        return Err(AUTHENTICATION_ERROR.into());
    }
    let mut dek = Zeroizing::new([0; KEY_BYTES]);
    dek.copy_from_slice(&opened);
    let upgraded = match suite {
        UnlockSuite::Pattern | UnlockSuite::Passphrase => None,
        UnlockSuite::MigrateV3 => Some(PatternWrap {
            wrapped_key_b64: STANDARD.encode(cipher.seal_verified(&opened, &aad)?),
            ..metadata.clone()
        }),
    };
    Ok((dek, upgraded))
}

fn validate_pattern(pattern: &[u8]) -> Result<(), String> {
    if !(PATTERN_MIN_POINTS..=PATTERN_MAX_POINTS).contains(&pattern.len()) {
        return Err("Le schéma doit relier entre 6 et 16 points distincts.".into());
    }
    let mut visited = 0_u16;
    for &point in pattern {
        if point >= 16 || visited & (1_u16 << point) != 0 {
            return Err("Le schéma contient un point invalide ou répété.".into());
        }
        visited |= 1_u16 << point;
    }
    Ok(())
}

fn pattern_key(
    pattern: &[u8],
    salt: &[u8],
    context: &[u8],
) -> Result<Zeroizing<[u8; KEY_BYTES]>, String> {
    validate_pattern(pattern)?;
    // Canonical 4x4 point indices and directed edges, never screen coordinates,
    // sampling timing or a lower-entropy normalized/sorted representation.
    // This prehash adds framing, not entropy or password stretching.
    let mut hash = Sha3_512::new();
    hash.update(b"genez:pattern-transitions:v1");
    hash.update((context.len() as u32).to_be_bytes());
    hash.update(context);
    hash.update([4, pattern.len() as u8]);
    hash.update(pattern);
    for edge in pattern.windows(2) {
        let dx = (edge[1] % 4) as i8 - (edge[0] % 4) as i8;
        let dy = (edge[1] / 4) as i8 - (edge[0] / 4) as i8;
        hash.update([edge[0], edge[1], dx as u8, dy as u8]);
    }
    let mut digest = hash.finalize_reset();
    let mut prehash = Zeroizing::new([0; KEY_BYTES]);
    prehash.copy_from_slice(&digest);
    digest.as_mut_slice().zeroize();
    // Each directed transition derives the next state from the preceding
    // secret state and this profile's random salt. This is deterministic for
    // unlocking, distinct across newly configured profiles, and remains
    // followed by memory-hard stretching; it does not increase gesture entropy.
    for (index, edge) in pattern.windows(2).enumerate() {
        let mut step = Zeroizing::new(Vec::new());
        step.extend_from_slice(b"genez:pattern-step:v1:");
        step.extend_from_slice(salt);
        step.extend_from_slice(&(context.len() as u32).to_be_bytes());
        step.extend_from_slice(context);
        step.extend_from_slice(&[index as u8, edge[0], edge[1]]);
        prehash = derive_key(prehash.as_ref(), step.as_slice())?;
    }
    stretch(prehash.as_ref(), salt, ARGON_PARALLELISM)
}

fn stretch(input: &[u8], salt: &[u8], parallelism: u32) -> Result<SecretKey, String> {
    let params = Params::new(ARGON_MEMORY_KIB, ARGON_TIME, parallelism, Some(KEY_BYTES))
        .map_err(|_| "Paramètres Argon2id invalides.".to_owned())?;
    // Own the work memory explicitly: the dependency's allocating Blocks
    // wrapper deallocates without erasing its contents even with `zeroize`.
    let mut memory = Zeroizing::new(Vec::new());
    memory
        .try_reserve_exact(params.block_count())
        .map_err(|_| "Mémoire Argon2id indisponible.".to_owned())?;
    memory.resize(params.block_count(), Block::new());
    let mut output = Zeroizing::new([0; KEY_BYTES]);
    let result = Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into_with_memory(input, salt, &mut output[..], &mut memory[..])
        .map_err(|_| "La dérivation Argon2id a échoué.".to_owned());
    result?;
    Ok(output)
}

impl UnlockSuite {
    fn context(
        self,
        metadata: &PatternWrap,
        salt: &[u8],
        context: &[u8],
    ) -> Result<Vec<u8>, String> {
        let domain: &[u8] = match self {
            Self::Pattern | Self::MigrateV3 => b"genez:pattern-key-wrap:v1",
            Self::Passphrase => b"genez:passphrase-key-wrap:v2",
        };
        let mut aad = frame_context(domain, context)?;
        aad.push(metadata.version);
        aad.extend_from_slice(&metadata.argon2_version.to_be_bytes());
        aad.extend_from_slice(&metadata.memory_kib.to_be_bytes());
        aad.extend_from_slice(&metadata.time_cost.to_be_bytes());
        aad.extend_from_slice(&metadata.parallelism.to_be_bytes());
        aad.extend_from_slice(salt);
        Ok(aad)
    }
}

fn validate_context(context: &[u8]) -> Result<(), String> {
    if context.is_empty() || context.len() > MAX_CONTEXT_BYTES {
        Err("Contexte de chiffrement local absent ou trop long.".into())
    } else {
        Ok(())
    }
}

fn frame_context(domain: &[u8], context: &[u8]) -> Result<Vec<u8>, String> {
    validate_context(context)?;
    let mut aad = Vec::with_capacity(domain.len() + 4 + context.len());
    aad.extend_from_slice(domain);
    aad.extend_from_slice(&(context.len() as u32).to_be_bytes());
    aad.extend_from_slice(context);
    Ok(aad)
}

struct BoundedWriter<'a> {
    output: &'a mut Vec<u8>,
    maximum: usize,
}

impl<'a> BoundedWriter<'a> {
    fn new(output: &'a mut Vec<u8>, maximum: usize) -> Self {
        Self { output, maximum }
    }
}

impl Write for BoundedWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self
            .output
            .len()
            .checked_add(bytes.len())
            .is_none_or(|len| len > self.maximum)
        {
            return Err(io::Error::other("local cipher output limit exceeded"));
        }
        self.output
            .try_reserve(bytes.len())
            .map_err(|_| io::Error::other("local cipher allocation failed"))?;
        self.output.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
#[path = "xgen_tests.rs"]
mod tests;
