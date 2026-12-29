#[path = "layout.rs"]
mod layout;
use layout::{embed_dispersed_chunked, extract_dispersed_chunked};

use std::{collections::HashMap, fmt};

use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

use crate::primitives::{MAX_INPUT_LEN, pae, u16le, u64le, xgen_kdf};
use crate::round_schedule::{self, AlgoName, MAX_STEPS_PER_LANE_ROUND, MIN_STEPS_PER_LANE_ROUND};
use crate::work::{CipherWork, MAX_KDF_CALLS, estimate_kdf_calls};
use crate::{Error, MAX_ROUNDS, MIN_ROUNDS, Result, SUITE_ID, VERSION, diagonal_shift};

const MAX_PLAINTEXT_LEN: usize = 16 * 1024 * 1024;
const MAX_AAD_LEN: usize = 64 * 1024;
const MAX_PEPPER_LEN: usize = 64 * 1024;
const DIGEST_LEN: usize = 64;
const KEY_COMMIT_LEN: usize = 64;
const HEADER_COMMIT_LEN: usize = 64;
const SUBKEY_TAG_LEN: usize = 64;
const LANE_KEY_LEN: usize = 64;
const MAX_SCHEDULE_ESTIMATE: usize = 96 * 1024 * 1024;
const MAX_PIPELINE_TRANSFORM_BYTES: u64 = 256 * 1024 * 1024;
const PAYLOAD_WORK_RESERVE: usize = 32 * 1024;
const HEADER_DOMAIN: &[u8] = b"xgen:v3:implicit-header:no-visible-magic:kmac256";
const HEADER_CORE_FIXED_LEN: usize = 32 + HEADER_COMMIT_LEN;
const FRAME_LEN_FIELD_LEN: usize = 8;
const LAYOUT_NONCE_LEN: usize = 32;
const IV_LEN: usize = 32;
const SALT_LEN: usize = 32;
const HMAC_LEN: usize = 64;
const GATE_TAG_LEN: usize = 64;
const CYPHER_MIN_LEN: usize = 128;
const CYPHER_MAX_LEN: usize = 4096;
const SUBKEYS_MAX: usize = 64;

const FLAG_SALT_PROVIDED: u16 = 1 << 0;
const FLAG_AAD_STATIC: u16 = 1 << 1;
const FLAG_HAS_SUBKEYS: u16 = 1 << 2;
const FLAG_FRAME_LEN_PRESENT: u16 = 1 << 3;
const FLAGS_MASK: u16 =
    FLAG_SALT_PROVIDED | FLAG_AAD_STATIC | FLAG_HAS_SUBKEYS | FLAG_FRAME_LEN_PRESENT;

/// Optional construction parameters matching `GenCypherSymetric.createCypher`.
#[derive(Clone, Copy, Default)]
pub struct SymmetricOptions<'a> {
    /// A fixed 32-byte salt. When omitted a fresh salt is embedded per envelope.
    pub salt: Option<&'a [u8]>,
    /// Optional secret deployment pepper (maximum 64 KiB).
    pub pepper: Option<&'a [u8]>,
    /// Optional static authenticated context (maximum 64 KiB).
    pub aad_static: Option<&'a [u8]>,
}

impl fmt::Debug for SymmetricOptions<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SymmetricOptions")
            .field("salt", &self.salt.map(<[u8]>::len))
            .field("pepper", &self.pepper.map(<[u8]>::len))
            .field("aad_static", &self.aad_static.map(<[u8]>::len))
            .finish_non_exhaustive()
    }
}

struct PreMessageLanes {
    master_mask_key: Vec<u8>,
    master_layout_key: Vec<u8>,
    sub_mask_keys: Vec<Vec<u8>>,
    sub_layout_keys: Vec<Vec<u8>>,
}

struct MessageLanes {
    master_enc_key: Vec<u8>,
    master_chain_key: Vec<u8>,
    sub_enc_keys: Vec<Vec<u8>>,
    sub_auth_keys: Vec<Vec<u8>>,
    sub_chain_keys: Vec<Vec<u8>>,
}

struct ParsedEnvelope<'a> {
    flags: u16,
    frame_length: usize,
    body_length: usize,
    header_core: &'a [u8],
    layout_nonce: &'a [u8],
    iv_salt_commit: &'a [u8],
    gate_tag: &'a [u8],
    tag: &'a [u8],
    subkey_tags: &'a [u8],
    body: &'a [u8],
}

#[derive(Default)]
struct PreparedStep {
    rotate_mask: Vec<u8>,
    add_mask: Vec<u8>,
    xor_mask: Vec<u8>,
    blind_mask: Vec<u8>,
    permutation: Vec<usize>,
    inverse: Vec<usize>,
    sbox: Option<Vec<u8>>,
    inverse_sbox: Option<Vec<u8>>,
    stream_key: Vec<u8>,
    mix_key: Vec<u8>,
    permutation_key: Vec<u8>,
}

impl Drop for PreparedStep {
    fn drop(&mut self) {
        self.rotate_mask.zeroize();
        self.add_mask.zeroize();
        self.xor_mask.zeroize();
        self.blind_mask.zeroize();
        self.permutation.zeroize();
        self.inverse.zeroize();
        self.sbox.zeroize();
        self.inverse_sbox.zeroize();
        self.stream_key.zeroize();
        self.mix_key.zeroize();
        self.permutation_key.zeroize();
    }
}

struct Step {
    name: AlgoName,
    label: String,
    prepared: PreparedStep,
}

struct RoundSchedule {
    base: Vec<Step>,
    per_subkey: Vec<Vec<Step>>,
}

struct FullSchedule {
    rounds: usize,
    per_round: Vec<RoundSchedule>,
}

#[derive(Clone, Copy)]
struct PipelineKeys<'a> {
    context: &'a [u8],
    master_chain_key: &'a [u8],
    sub_chain_keys: &'a [Vec<u8>],
}

struct KeyStreamBinding {
    context: Vec<u8>,
    block_key: Vec<u8>,
}

impl Drop for KeyStreamBinding {
    fn drop(&mut self) {
        self.context.zeroize();
        self.block_key.zeroize();
    }
}

/// Native implementation of the JavaScript `GenCypherSymetric` v3 envelope.
///
/// The binary output is wire-compatible with suite `0x0309`. String codecs are
/// intentionally kept outside this core type so Rust callers cannot confuse
/// plaintext and ciphertext encodings.
pub struct GenCypher {
    master_key: Vec<u8>,
    subkeys: Vec<Vec<u8>>,
    pepper: Option<Vec<u8>>,
    salt: Vec<u8>,
    salt_provided: bool,
    aad_static: Option<Vec<u8>>,
    size_cypher: usize,
    header_flags: u16,
    params_subkeys_digest: Vec<u8>,
    aad_static_commit: Vec<u8>,
}

impl fmt::Debug for GenCypher {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GenCypher")
            .field("master_key_len", &self.master_key.len())
            .field("subkey_count", &self.subkeys.len())
            .field("pepper_len", &self.pepper.as_deref().map(<[u8]>::len))
            .field("salt_provided", &self.salt_provided)
            .field(
                "aad_static_len",
                &self.aad_static.as_deref().map(<[u8]>::len),
            )
            .field("cipher_width", &self.size_cypher)
            .finish_non_exhaustive()
    }
}

impl GenCypher {
    pub const DOMAIN: &'static [u8] = b"xgen::";
    pub const EMPTY: &'static [u8] = b"";
    pub const VERSION: u8 = VERSION;
    pub const SUITE_ID: u16 = SUITE_ID;
    pub const HEADER_DOMAIN: &'static [u8] = HEADER_DOMAIN;
    pub const POST_QUANTUM_KEY_WRAP_DOMAIN: &'static [u8] = b"xgen:v4:pq-keywrap:hidden-header";
    pub const SUBKEY_TAG_LEN: usize = SUBKEY_TAG_LEN;
    pub const GATE_TAG_LEN: usize = GATE_TAG_LEN;
    pub const FRAME_LEN_FIELD_LEN: usize = FRAME_LEN_FIELD_LEN;
    pub const HEADER_FLAG_SALT_PROVIDED: u16 = FLAG_SALT_PROVIDED;
    pub const HEADER_FLAG_AAD_STATIC: u16 = FLAG_AAD_STATIC;
    pub const HEADER_FLAG_HAS_SUBKEYS: u16 = FLAG_HAS_SUBKEYS;
    pub const HEADER_FLAG_FRAME_LEN_PRESENT: u16 = FLAG_FRAME_LEN_PRESENT;
    pub const HEADER_FLAGS_MASK: u16 = FLAGS_MASK;
    pub const KEY_MIN_LEN: usize = 32;
    pub const KEY_MAX_LEN: usize = 64;
    pub const KEY_DEFAULT_LEN: usize = 64;
    pub const KEY_ALLOWED_LENS: [usize; 2] = [32, 64];
    pub const IV_MIN_LEN: usize = IV_LEN;
    pub const IV_MAX_LEN: usize = IV_LEN;
    pub const SALT_MIN_LEN: usize = SALT_LEN;
    pub const SALT_MAX_LEN: usize = SALT_LEN;
    pub const HMAC_LEN: usize = HMAC_LEN;
    pub const CYPHER_MIN_LEN: usize = CYPHER_MIN_LEN;
    pub const CYPHER_MAX_LEN: usize = CYPHER_MAX_LEN;
    pub const LAYOUT_NONCE_LEN: usize = LAYOUT_NONCE_LEN;
    pub const MAX_INPUT_LEN: usize = MAX_INPUT_LEN;
    pub const MAX_BIN_INPUT: usize = MAX_INPUT_LEN;
    pub const MAX_PLAINTEXT_LEN: usize = MAX_PLAINTEXT_LEN;
    pub const MAX_AAD_LEN: usize = MAX_AAD_LEN;
    pub const MAX_PEPPER_LEN: usize = MAX_PEPPER_LEN;
    pub const MAX_PIPELINE_TRANSFORM_BYTES: u64 = MAX_PIPELINE_TRANSFORM_BYTES;
    pub const SUBKEYS_MAX: usize = SUBKEYS_MAX;

    /// Returns whether `length` follows the JavaScript power-of-two-multiple rule.
    #[must_use]
    pub const fn is_valid_length(length: usize, minimum: usize, maximum: usize) -> bool {
        if minimum == 0 || length < minimum || length > maximum || !length.is_multiple_of(minimum) {
            return false;
        }
        (length / minimum).is_power_of_two()
    }

    /// Returns whether a key length is one of the v3 raw-key sizes.
    #[must_use]
    pub const fn is_valid_key_length(length: usize) -> bool {
        matches!(length, 32 | 64)
    }

    /// Creates a v3 cipher with the same key-profile validation as JavaScript.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid, aliased, or oversized key material and options.
    pub fn new(
        master_key: &[u8],
        subkeys: &[&[u8]],
        options: SymmetricOptions<'_>,
    ) -> Result<Self> {
        validate_key(master_key, "master key")?;
        if subkeys.len() > SUBKEYS_MAX {
            return Err(Error::Limit("too many subkeys"));
        }

        // A later validation failure must also erase the copies already made.
        let mut owned_subkeys = Zeroizing::new(Vec::with_capacity(subkeys.len()));
        for (index, subkey) in subkeys.iter().enumerate() {
            validate_key(subkey, "subkey")?;
            if obvious_key_alias(subkey, master_key) {
                return Err(Error::InvalidArgument(
                    "subkeys must be independent from the master key",
                ));
            }
            if owned_subkeys
                .iter()
                .any(|other: &Vec<u8>| obvious_key_alias(subkey, other))
            {
                return Err(Error::InvalidArgument(
                    "subkeys must be mutually independent",
                ));
            }
            let _ = index;
            owned_subkeys.push(subkey.to_vec());
        }

        if let Some(salt) = options.salt
            && salt.len() != SALT_LEN
        {
            return Err(Error::InvalidArgument("salt must be exactly 32 bytes"));
        }
        if options
            .pepper
            .is_some_and(|pepper| pepper.len() > MAX_PEPPER_LEN)
        {
            return Err(Error::Limit("pepper exceeds 64 KiB"));
        }
        if options
            .aad_static
            .is_some_and(|aad_static| aad_static.len() > MAX_AAD_LEN)
        {
            return Err(Error::Limit("static AAD exceeds 64 KiB"));
        }

        let subkey_lengths: Vec<usize> = owned_subkeys.iter().map(Vec::len).collect();
        let size_cypher = select_cypher_length(master_key.len(), &subkey_lengths)?;
        let salt_provided = options.salt.is_some();
        let aad_static = options.aad_static.map(<[u8]>::to_vec);
        let header_flags = compute_header_flags(
            salt_provided,
            aad_static.as_deref().is_some_and(|value| !value.is_empty()),
            owned_subkeys.len(),
        );
        let subkey_refs: Vec<&[u8]> = owned_subkeys.iter().map(Vec::as_slice).collect();
        let params_subkeys_digest = digest_pae(&subkey_refs, "subkeys:v3")?;
        let static_ref = aad_static.as_deref().unwrap_or_default();
        let aad_static_commit = digest_pae(&[static_ref], "aad:static:v3")?;

        Ok(Self {
            master_key: master_key.to_vec(),
            subkeys: std::mem::take(&mut *owned_subkeys),
            pepper: options.pepper.map(<[u8]>::to_vec),
            salt: options.salt.unwrap_or_default().to_vec(),
            salt_provided,
            aad_static,
            size_cypher,
            header_flags,
            params_subkeys_digest,
            aad_static_commit,
        })
    }

    #[must_use]
    pub const fn cipher_width(&self) -> usize {
        self.size_cypher
    }

    #[must_use]
    pub fn master_key_len(&self) -> usize {
        self.master_key.len()
    }

    #[must_use]
    pub const fn iv_len(&self) -> usize {
        IV_LEN
    }

    #[must_use]
    pub fn subkey_count(&self) -> usize {
        self.subkeys.len()
    }

    /// Consumes the instance and immediately runs its key-erasing [`Drop`] implementation.
    pub fn destroy(self) {}

    /// Encrypts bytes into the JavaScript v3 binary envelope.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid input/AAD, exceeded resource limits, or random-source failure.
    pub fn encode(&self, plaintext: &[u8], aad: Option<&[u8]>) -> Result<Vec<u8>> {
        self.encode_with_random(plaintext, aad, random_bytes)
    }

    #[allow(clippy::too_many_lines)]
    fn encode_with_random<F>(
        &self,
        plaintext: &[u8],
        aad: Option<&[u8]>,
        mut random: F,
    ) -> Result<Vec<u8>>
    where
        F: FnMut(usize) -> Result<Vec<u8>>,
    {
        if plaintext.len() > MAX_PLAINTEXT_LEN {
            return Err(Error::Limit("plaintext too large"));
        }
        validate_aad(aad)?;

        let flags = self.header_flags;
        let max_frame_len = self.max_frame_length_for_flags(flags)?;
        let frame_length =
            cover_frame_length(FRAME_LEN_FIELD_LEN + plaintext.len(), max_frame_len)?;
        enforce_pipeline_work_budget(frame_length, self.size_cypher, self.subkeys.len())?;
        let work = CipherWork::default();
        let message_salt = Zeroizing::new(if self.salt_provided {
            self.salt.clone()
        } else {
            random(SALT_LEN)?
        });
        let frame = Zeroizing::new(self.frame_plaintext(plaintext, max_frame_len, &mut random)?);
        let iv = Zeroizing::new(random(IV_LEN)?);
        let layout_nonce = Zeroizing::new(random(LAYOUT_NONCE_LEN)?);

        let expected_body_len = frame_length
            .checked_add(IV_LEN)
            .and_then(|length| length.checked_add(if self.salt_provided { 0 } else { SALT_LEN }))
            .ok_or(Error::Limit("body length overflow"))?;
        if expected_body_len > self.max_body_length()? {
            return Err(Error::Limit("encoded body too large"));
        }

        let session_pepper = Zeroizing::new(self.derive_session_pepper(
            &layout_nonce,
            flags,
            frame_length,
            expected_body_len,
        )?);
        let key_commit = Zeroizing::new(self.key_commit(
            &layout_nonce,
            flags,
            frame_length,
            expected_body_len,
            &session_pepper,
        )?);
        let rounds = derive_message_rounds(
            &key_commit,
            &layout_nonce,
            frame_length,
            expected_body_len,
            &work,
        )?;
        let iv_salt_commit = Zeroizing::new(xgen_kdf(
            HEADER_COMMIT_LEN,
            "ivsalt:commit:3",
            &[&layout_nonce, &iv, &message_salt, &session_pepper],
            None,
        )?);

        let pre_lanes = self.derive_pre_message_lanes(
            &layout_nonce,
            &session_pepper,
            flags,
            frame_length,
            expected_body_len,
        )?;
        let lanes = self.derive_message_lanes(
            &layout_nonce,
            &iv,
            &message_salt,
            &session_pepper,
            flags,
            frame_length,
            expected_body_len,
        )?;

        let schedule = self.schedule_algorithms(
            rounds,
            &lanes.master_enc_key,
            &lanes.sub_enc_keys,
            frame_length,
            &layout_nonce,
            &iv,
            &message_salt,
            &session_pepper,
            &work,
        )?;
        let pipeline_context = Zeroizing::new(self.pipeline_context(
            &layout_nonce,
            &iv,
            &message_salt,
            &session_pepper,
            frame_length,
        )?);
        let pipeline_keys = PipelineKeys {
            context: &pipeline_context,
            master_chain_key: &lanes.master_chain_key,
            sub_chain_keys: &lanes.sub_chain_keys,
        };
        let encrypted_frame =
            self.pipeline_blocks(&frame, true, &schedule, pipeline_keys, &work)?;

        let mask_lane_keys = collect_lanes(&pre_lanes.master_mask_key, &pre_lanes.sub_mask_keys);
        let layout_lane_keys =
            collect_lanes(&pre_lanes.master_layout_key, &pre_lanes.sub_layout_keys);
        let iv_mask = Zeroizing::new(multi_lane_kdf(
            IV_LEN,
            "iv:mask:3",
            &[
                &layout_nonce,
                &key_commit,
                &message_salt,
                &iv_salt_commit,
                &session_pepper,
            ],
            &mask_lane_keys,
            Some(&work),
        )?);
        let hidden_iv = Zeroizing::new(xor_with_mask(&iv, &iv_mask)?);
        let mut body = Zeroizing::new(embed_dispersed_chunked(
            &encrypted_frame,
            &hidden_iv,
            "IV",
            &[&layout_nonce, &key_commit, &session_pepper],
            &layout_lane_keys,
            &work,
        )?);

        if !self.salt_provided {
            let salt_mask = Zeroizing::new(multi_lane_kdf(
                SALT_LEN,
                "salt:mask:3",
                &[&layout_nonce, &key_commit, &session_pepper],
                &mask_lane_keys,
                Some(&work),
            )?);
            let hidden_salt = Zeroizing::new(xor_with_mask(&message_salt, &salt_mask)?);
            body = Zeroizing::new(embed_dispersed_chunked(
                &body,
                &hidden_salt,
                "SALT",
                &[&layout_nonce, &key_commit, &session_pepper],
                &layout_lane_keys,
                &work,
            )?);
        }
        if body.len() != expected_body_len {
            return Err(Error::Crypto("body length mismatch"));
        }

        let header_core = build_header_core(&layout_nonce, &iv_salt_commit)?;
        let params_block =
            self.params_block(rounds, frame_length, body.len(), &iv_salt_commit, flags)?;
        let aad_digest = self.aad_digest(aad)?;
        let subkey_tags = self.derive_subkey_tags(
            &lanes.sub_auth_keys,
            &header_core,
            &params_block,
            &aad_digest,
            &body,
        )?;
        let mac_key = self.mac_key(
            &key_commit,
            &layout_nonce,
            &iv,
            &message_salt,
            &iv_salt_commit,
            &session_pepper,
        )?;
        let tag_input = pae(&[
            &header_core,
            &params_block,
            &aad_digest,
            &subkey_tags,
            &body,
        ])?;
        let tag = xgen_kdf(HMAC_LEN, "tag:3", &[&tag_input], Some(&mac_key))?;
        let gate_mac_key = self.gate_mac_key(
            &key_commit,
            &layout_nonce,
            &iv_salt_commit,
            flags,
            frame_length,
            body.len(),
        )?;
        let gate_tag_input = pae(&[
            &header_core,
            &params_block,
            &aad_digest,
            &tag,
            &subkey_tags,
            &body,
        ])?;
        let gate_tag = xgen_kdf(
            GATE_TAG_LEN,
            "gate:tag:3",
            &[&gate_tag_input],
            Some(&gate_mac_key),
        )?;

        concat_checked(&[&header_core, &gate_tag, &tag, &subkey_tags, &body])
    }

    /// Authenticates and decrypts a JavaScript or Rust v3 binary envelope.
    /// All malformed or unauthenticated payloads collapse to one error.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Authentication`] for every malformed, mismatched, or unauthenticated input.
    /// An exceeded cipher work budget returns [`Error::Limit`].
    pub fn decode(&self, payload: &[u8], aad: Option<&[u8]>) -> Result<Vec<u8>> {
        self.decode_inner(payload, aad)
            .map_err(|error| match error {
                Error::Limit("requested cipher work exceeds safety limit") => error,
                _ => Error::Authentication,
            })
    }

    #[allow(clippy::too_many_lines)]
    fn decode_inner(&self, payload: &[u8], aad: Option<&[u8]>) -> Result<Vec<u8>> {
        if payload.len() > MAX_INPUT_LEN {
            return Err(Error::Authentication);
        }
        validate_aad(aad)?;
        let parsed = self.parse_envelope(payload)?;
        if parsed.flags != self.header_flags || parsed.body.len() != parsed.body_length {
            return Err(Error::Authentication);
        }
        let expected_body_length = parsed
            .frame_length
            .checked_add(IV_LEN)
            .and_then(|length| length.checked_add(if self.salt_provided { 0 } else { SALT_LEN }))
            .ok_or(Error::Authentication)?;
        if parsed.body_length != expected_body_length
            || parsed.body_length > self.max_body_length()?
        {
            return Err(Error::Authentication);
        }
        enforce_pipeline_work_budget(parsed.frame_length, self.size_cypher, self.subkeys.len())?;
        let work = CipherWork::default();

        let session_pepper = Zeroizing::new(self.derive_session_pepper(
            parsed.layout_nonce,
            parsed.flags,
            parsed.frame_length,
            parsed.body_length,
        )?);
        let key_commit = Zeroizing::new(self.key_commit(
            parsed.layout_nonce,
            parsed.flags,
            parsed.frame_length,
            parsed.body_length,
            &session_pepper,
        )?);
        let rounds = derive_message_rounds(
            &key_commit,
            parsed.layout_nonce,
            parsed.frame_length,
            parsed.body_length,
            &work,
        )?;
        let aad_digest = Zeroizing::new(self.aad_digest(aad)?);
        let params_block = Zeroizing::new(self.params_block(
            rounds,
            parsed.frame_length,
            parsed.body_length,
            parsed.iv_salt_commit,
            parsed.flags,
        )?);
        let gate_mac_key = Zeroizing::new(self.gate_mac_key(
            &key_commit,
            parsed.layout_nonce,
            parsed.iv_salt_commit,
            parsed.flags,
            parsed.frame_length,
            parsed.body_length,
        )?);
        let gate_tag_input = Zeroizing::new(pae(&[
            parsed.header_core,
            &params_block,
            &aad_digest,
            parsed.tag,
            parsed.subkey_tags,
            parsed.body,
        ])?);
        let expected_gate_tag = Zeroizing::new(xgen_kdf(
            GATE_TAG_LEN,
            "gate:tag:3",
            &[&gate_tag_input],
            Some(&gate_mac_key),
        )?);
        if !constant_time_eq(parsed.gate_tag, &expected_gate_tag) {
            return Err(Error::Authentication);
        }

        let pre_lanes = self.derive_pre_message_lanes(
            parsed.layout_nonce,
            &session_pepper,
            parsed.flags,
            parsed.frame_length,
            parsed.body_length,
        )?;
        let mask_lane_keys = collect_lanes(&pre_lanes.master_mask_key, &pre_lanes.sub_mask_keys);
        let layout_lane_keys =
            collect_lanes(&pre_lanes.master_layout_key, &pre_lanes.sub_layout_keys);

        let (message_salt, body_without_salt) = if self.salt_provided {
            (self.salt.clone(), parsed.body.to_vec())
        } else {
            let (extracted, rest) = extract_dispersed_chunked(
                parsed.body,
                SALT_LEN,
                "SALT",
                &[parsed.layout_nonce, &key_commit, &session_pepper],
                &layout_lane_keys,
                &work,
            )?;
            let extracted = Zeroizing::new(extracted);
            let mut rest = Zeroizing::new(rest);
            let salt_mask = Zeroizing::new(multi_lane_kdf(
                SALT_LEN,
                "salt:mask:3",
                &[parsed.layout_nonce, &key_commit, &session_pepper],
                &mask_lane_keys,
                Some(&work),
            )?);
            (
                xor_with_mask(&extracted, &salt_mask)?,
                std::mem::take(&mut *rest),
            )
        };

        let message_salt = Zeroizing::new(message_salt);
        let body_without_salt = Zeroizing::new(body_without_salt);
        let (extracted_iv, ciphertext) = extract_dispersed_chunked(
            &body_without_salt,
            IV_LEN,
            "IV",
            &[parsed.layout_nonce, &key_commit, &session_pepper],
            &layout_lane_keys,
            &work,
        )?;
        let extracted_iv = Zeroizing::new(extracted_iv);
        let ciphertext = Zeroizing::new(ciphertext);
        let iv_mask = Zeroizing::new(multi_lane_kdf(
            IV_LEN,
            "iv:mask:3",
            &[
                parsed.layout_nonce,
                &key_commit,
                &message_salt,
                parsed.iv_salt_commit,
                &session_pepper,
            ],
            &mask_lane_keys,
            Some(&work),
        )?);
        let iv = Zeroizing::new(xor_with_mask(&extracted_iv, &iv_mask)?);
        if ciphertext.len() != parsed.frame_length {
            return Err(Error::Authentication);
        }
        let iv_salt_commit = Zeroizing::new(xgen_kdf(
            HEADER_COMMIT_LEN,
            "ivsalt:commit:3",
            &[parsed.layout_nonce, &iv, &message_salt, &session_pepper],
            None,
        )?);
        if !constant_time_eq(parsed.iv_salt_commit, &iv_salt_commit) {
            return Err(Error::Authentication);
        }

        let lanes = self.derive_message_lanes(
            parsed.layout_nonce,
            &iv,
            &message_salt,
            &session_pepper,
            parsed.flags,
            parsed.frame_length,
            parsed.body_length,
        )?;
        let expected_subkey_tags = Zeroizing::new(self.derive_subkey_tags(
            &lanes.sub_auth_keys,
            parsed.header_core,
            &params_block,
            &aad_digest,
            parsed.body,
        )?);
        let mac_key = Zeroizing::new(self.mac_key(
            &key_commit,
            parsed.layout_nonce,
            &iv,
            &message_salt,
            &iv_salt_commit,
            &session_pepper,
        )?);
        let tag_input = Zeroizing::new(pae(&[
            parsed.header_core,
            &params_block,
            &aad_digest,
            parsed.subkey_tags,
            parsed.body,
        ])?);
        let expected_tag =
            Zeroizing::new(xgen_kdf(HMAC_LEN, "tag:3", &[&tag_input], Some(&mac_key))?);
        if !(constant_time_eq(parsed.subkey_tags, &expected_subkey_tags)
            & constant_time_eq(parsed.tag, &expected_tag))
        {
            return Err(Error::Authentication);
        }

        let schedule = self.schedule_algorithms(
            rounds,
            &lanes.master_enc_key,
            &lanes.sub_enc_keys,
            ciphertext.len(),
            parsed.layout_nonce,
            &iv,
            &message_salt,
            &session_pepper,
            &work,
        )?;
        let pipeline_context = Zeroizing::new(self.pipeline_context(
            parsed.layout_nonce,
            &iv,
            &message_salt,
            &session_pepper,
            parsed.frame_length,
        )?);
        let frame = Zeroizing::new(self.pipeline_blocks(
            &ciphertext,
            false,
            &schedule,
            PipelineKeys {
                context: &pipeline_context,
                master_chain_key: &lanes.master_chain_key,
                sub_chain_keys: &lanes.sub_chain_keys,
            },
            &work,
        )?);
        unframe_plaintext(&frame)
    }

    fn max_body_length(&self) -> Result<usize> {
        let overhead = HEADER_CORE_FIXED_LEN
            + GATE_TAG_LEN
            + HMAC_LEN
            + self.subkeys.len() * SUBKEY_TAG_LEN
            + PAYLOAD_WORK_RESERVE;
        MAX_INPUT_LEN
            .checked_sub(overhead)
            .filter(|length| *length > 0)
            .ok_or(Error::Limit("invalid payload overhead"))
    }

    fn max_frame_length_for_flags(&self, flags: u16) -> Result<usize> {
        let hidden_len = IV_LEN
            + if flags & FLAG_SALT_PROVIDED == 0 {
                SALT_LEN
            } else {
                0
            };
        self.max_body_length()?
            .checked_sub(hidden_len)
            .filter(|length| *length > FRAME_LEN_FIELD_LEN)
            .ok_or(Error::Limit("invalid frame capacity"))
    }

    #[allow(clippy::unused_self)]
    fn frame_plaintext<F>(
        &self,
        plaintext: &[u8],
        max_frame_len: usize,
        random: &mut F,
    ) -> Result<Vec<u8>>
    where
        F: FnMut(usize) -> Result<Vec<u8>>,
    {
        let raw_frame_len = FRAME_LEN_FIELD_LEN
            .checked_add(plaintext.len())
            .ok_or(Error::Limit("frame length overflow"))?;
        let frame_len = cover_frame_length(raw_frame_len, max_frame_len)?;
        let mut frame = vec![0u8; frame_len];
        frame[..8].copy_from_slice(&u64le(usize_to_u64(plaintext.len())?));
        frame[8..8 + plaintext.len()].copy_from_slice(plaintext);
        let padding_len = frame_len - raw_frame_len;
        if padding_len != 0 {
            let padding = random(padding_len)?;
            if padding.len() != padding_len {
                return Err(Error::Crypto("random source returned the wrong length"));
            }
            frame[raw_frame_len..].copy_from_slice(&padding);
        }
        Ok(frame)
    }

    fn parse_envelope<'a>(&self, input: &'a [u8]) -> Result<ParsedEnvelope<'a>> {
        let subkey_tags_len = self
            .subkeys
            .len()
            .checked_mul(SUBKEY_TAG_LEN)
            .ok_or(Error::Authentication)?;
        let fixed_len = HEADER_CORE_FIXED_LEN + GATE_TAG_LEN + HMAC_LEN + subkey_tags_len;
        if input.len() < fixed_len {
            return Err(Error::Authentication);
        }
        let layout_nonce = &input[..LAYOUT_NONCE_LEN];
        let iv_salt_commit = &input[LAYOUT_NONCE_LEN..HEADER_CORE_FIXED_LEN];
        let header_core = &input[..HEADER_CORE_FIXED_LEN];
        let mut offset = HEADER_CORE_FIXED_LEN;
        let gate_tag = &input[offset..offset + GATE_TAG_LEN];
        offset += GATE_TAG_LEN;
        let tag = &input[offset..offset + HMAC_LEN];
        offset += HMAC_LEN;
        let subkey_tags = &input[offset..offset + subkey_tags_len];
        offset += subkey_tags_len;
        let body = &input[offset..];
        let body_length = body.len();
        if body_length > self.max_body_length()? {
            return Err(Error::Authentication);
        }
        let hidden_len = IV_LEN + if self.salt_provided { 0 } else { SALT_LEN };
        let frame_length = body_length
            .checked_sub(hidden_len)
            .filter(|length| *length >= FRAME_LEN_FIELD_LEN)
            .ok_or(Error::Authentication)?;
        Ok(ParsedEnvelope {
            flags: self.header_flags,
            frame_length,
            body_length,
            header_core,
            layout_nonce,
            iv_salt_commit,
            gate_tag,
            tag,
            subkey_tags,
            body,
        })
    }

    fn derive_session_pepper(
        &self,
        layout_nonce: &[u8],
        flags: u16,
        frame_length: usize,
        body_length: usize,
    ) -> Result<Vec<u8>> {
        validate_envelope_dimensions(layout_nonce, flags, frame_length, body_length)?;
        let suite = u16le(SUITE_ID);
        let version = [VERSION];
        let flags = u16le(flags);
        let frame_len = u64le(usize_to_u64(frame_length)?);
        let body_len = u64le(usize_to_u64(body_length)?);
        let master_len = u64le(usize_to_u64(self.master_key.len())?);
        let iv_len = u64le(IV_LEN as u64);
        let salt_len = u64le(SALT_LEN as u64);
        let width = u64le(usize_to_u64(self.size_cypher)?);
        let sub_count = u64le(usize_to_u64(self.subkeys.len())?);
        xgen_kdf(
            DIGEST_LEN,
            "session:pepper:3",
            &[
                &suite,
                &version,
                HEADER_DOMAIN,
                &flags,
                &frame_len,
                &body_len,
                &master_len,
                &iv_len,
                &salt_len,
                &width,
                &sub_count,
                layout_nonce,
                &self.aad_static_commit,
                self.pepper.as_deref().unwrap_or_default(),
            ],
            Some(&self.master_key),
        )
    }

    fn key_commit(
        &self,
        layout_nonce: &[u8],
        flags: u16,
        frame_length: usize,
        body_length: usize,
        session_pepper: &[u8],
    ) -> Result<Vec<u8>> {
        validate_envelope_dimensions(layout_nonce, flags, frame_length, body_length)?;
        if session_pepper.len() != DIGEST_LEN {
            return Err(Error::InvalidArgument("invalid session pepper"));
        }
        let suite = u16le(SUITE_ID);
        let version = [VERSION];
        let flags_le = u16le(flags);
        let frame_len = u64le(usize_to_u64(frame_length)?);
        let body_len = u64le(usize_to_u64(body_length)?);
        let master_len = u64le(usize_to_u64(self.master_key.len())?);
        let iv_len = u64le(IV_LEN as u64);
        let salt_len = u64le(SALT_LEN as u64);
        let width = u64le(usize_to_u64(self.size_cypher)?);
        let sub_count = u64le(usize_to_u64(self.subkeys.len())?);
        let sub_tag_len = u64le(SUBKEY_TAG_LEN as u64);
        let context = pae(&[
            &suite,
            &version,
            HEADER_DOMAIN,
            &flags_le,
            &frame_len,
            &body_len,
            &master_len,
            &iv_len,
            &salt_len,
            &width,
            &sub_count,
            &sub_tag_len,
            layout_nonce,
            session_pepper,
            &self.aad_static_commit,
            self.pepper.as_deref().unwrap_or_default(),
        ])?;
        let master_key_len = u64le(usize_to_u64(self.master_key.len())?);
        let master_commit = xgen_kdf(
            KEY_COMMIT_LEN,
            "key:commit:master:3",
            &[&context, &master_key_len],
            Some(&self.master_key),
        )?;
        let mut sub_commits = Vec::with_capacity(self.subkeys.len());
        for (index, subkey) in self.subkeys.iter().enumerate() {
            let index_le = u64le(usize_to_u64(index)?);
            let key_len = u64le(usize_to_u64(subkey.len())?);
            sub_commits.push(xgen_kdf(
                KEY_COMMIT_LEN,
                &format!("key:commit:sub:{index}:3"),
                &[&context, &index_le, &sub_count, &key_len],
                Some(subkey),
            )?);
        }
        let commit_refs: Vec<&[u8]> = std::iter::once(master_commit.as_slice())
            .chain(sub_commits.iter().map(Vec::as_slice))
            .collect();
        let commit_set = pae(&commit_refs)?;
        xgen_kdf(
            KEY_COMMIT_LEN,
            "key:commit:final:3",
            &[&context, &commit_set],
            Some(&master_commit),
        )
    }

    fn derive_pre_message_lanes(
        &self,
        layout_nonce: &[u8],
        session_pepper: &[u8],
        flags: u16,
        frame_length: usize,
        body_length: usize,
    ) -> Result<PreMessageLanes> {
        let context = self.lane_context(
            b"pre-message-lanes",
            layout_nonce,
            None,
            None,
            session_pepper,
            flags,
            frame_length,
            body_length,
        )?;
        let master_root = xgen_kdf(
            LANE_KEY_LEN,
            "lane:pre:master:root:3",
            &[&context],
            Some(&self.master_key),
        )?;
        let master_binding = xgen_kdf(
            LANE_KEY_LEN,
            "lane:pre:master:binding:3",
            &[&context],
            Some(&master_root),
        )?;
        let master_mask_key = xgen_kdf(
            LANE_KEY_LEN,
            "lane:pre:master:mask:3",
            &[&context],
            Some(&master_root),
        )?;
        let master_layout_key = xgen_kdf(
            LANE_KEY_LEN,
            "lane:pre:master:layout:3",
            &[&context],
            Some(&master_root),
        )?;
        let sub_count = u64le(usize_to_u64(self.subkeys.len())?);
        let mut sub_mask_keys = Vec::with_capacity(self.subkeys.len());
        let mut sub_layout_keys = Vec::with_capacity(self.subkeys.len());
        for (index, subkey) in self.subkeys.iter().enumerate() {
            let index_le = u64le(usize_to_u64(index)?);
            let key_len = u64le(usize_to_u64(subkey.len())?);
            let root = xgen_kdf(
                LANE_KEY_LEN,
                &format!("lane:pre:sub:{index}:root:3"),
                &[&context, &master_binding, &index_le, &sub_count, &key_len],
                Some(subkey),
            )?;
            sub_mask_keys.push(xgen_kdf(
                LANE_KEY_LEN,
                &format!("lane:pre:sub:{index}:mask:3"),
                &[&context, &index_le],
                Some(&root),
            )?);
            sub_layout_keys.push(xgen_kdf(
                LANE_KEY_LEN,
                &format!("lane:pre:sub:{index}:layout:3"),
                &[&context, &index_le],
                Some(&root),
            )?);
        }
        Ok(PreMessageLanes {
            master_mask_key,
            master_layout_key,
            sub_mask_keys,
            sub_layout_keys,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn derive_message_lanes(
        &self,
        layout_nonce: &[u8],
        iv: &[u8],
        salt: &[u8],
        session_pepper: &[u8],
        flags: u16,
        frame_length: usize,
        body_length: usize,
    ) -> Result<MessageLanes> {
        let context = self.lane_context(
            b"message-lanes",
            layout_nonce,
            Some(iv),
            Some(salt),
            session_pepper,
            flags,
            frame_length,
            body_length,
        )?;
        let master_root = xgen_kdf(
            LANE_KEY_LEN,
            "lane:message:master:root:3",
            &[&context],
            Some(&self.master_key),
        )?;
        let master_binding = xgen_kdf(
            LANE_KEY_LEN,
            "lane:message:master:binding:3",
            &[&context],
            Some(&master_root),
        )?;
        let master_enc_key = xgen_kdf(
            LANE_KEY_LEN,
            "lane:message:master:enc:3",
            &[&context],
            Some(&master_root),
        )?;
        let master_chain_key = xgen_kdf(
            LANE_KEY_LEN,
            "lane:message:master:chain:3",
            &[&context],
            Some(&master_root),
        )?;
        let sub_count = u64le(usize_to_u64(self.subkeys.len())?);
        let mut sub_enc_keys = Vec::with_capacity(self.subkeys.len());
        let mut sub_auth_keys = Vec::with_capacity(self.subkeys.len());
        let mut sub_chain_keys = Vec::with_capacity(self.subkeys.len());
        for (index, subkey) in self.subkeys.iter().enumerate() {
            let index_le = u64le(usize_to_u64(index)?);
            let key_len = u64le(usize_to_u64(subkey.len())?);
            let root = xgen_kdf(
                LANE_KEY_LEN,
                &format!("lane:message:sub:{index}:root:3"),
                &[&context, &master_binding, &index_le, &sub_count, &key_len],
                Some(subkey),
            )?;
            sub_enc_keys.push(xgen_kdf(
                LANE_KEY_LEN,
                &format!("lane:message:sub:{index}:enc:3"),
                &[&context, &index_le],
                Some(&root),
            )?);
            sub_auth_keys.push(xgen_kdf(
                LANE_KEY_LEN,
                &format!("lane:message:sub:{index}:auth:3"),
                &[&context, &index_le],
                Some(&root),
            )?);
            sub_chain_keys.push(xgen_kdf(
                LANE_KEY_LEN,
                &format!("lane:message:sub:{index}:chain:3"),
                &[&context, &index_le],
                Some(&root),
            )?);
        }
        Ok(MessageLanes {
            master_enc_key,
            master_chain_key,
            sub_enc_keys,
            sub_auth_keys,
            sub_chain_keys,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn lane_context(
        &self,
        lane_domain: &[u8],
        layout_nonce: &[u8],
        iv: Option<&[u8]>,
        salt: Option<&[u8]>,
        session_pepper: &[u8],
        flags: u16,
        frame_length: usize,
        body_length: usize,
    ) -> Result<Vec<u8>> {
        validate_envelope_dimensions(layout_nonce, flags, frame_length, body_length)?;
        if session_pepper.len() != DIGEST_LEN {
            return Err(Error::InvalidArgument("invalid session pepper"));
        }
        if iv.is_some_and(|value| value.len() != IV_LEN)
            || salt.is_some_and(|value| value.len() != SALT_LEN)
            || iv.is_some() != salt.is_some()
        {
            return Err(Error::InvalidArgument("invalid IV or salt"));
        }
        let suite = u16le(SUITE_ID);
        let version = [VERSION];
        let flags_le = u16le(flags);
        let frame_len = u64le(usize_to_u64(frame_length)?);
        let body_len = u64le(usize_to_u64(body_length)?);
        let master_len = u64le(usize_to_u64(self.master_key.len())?);
        let iv_len = u64le(IV_LEN as u64);
        let salt_len = u64le(SALT_LEN as u64);
        let width = u64le(usize_to_u64(self.size_cypher)?);
        let sub_count = u64le(usize_to_u64(self.subkeys.len())?);
        let mut parts: Vec<&[u8]> = vec![
            &suite,
            &version,
            lane_domain,
            &flags_le,
            &frame_len,
            &body_len,
            &master_len,
            &iv_len,
            &salt_len,
            &width,
            &sub_count,
            layout_nonce,
        ];
        if let (Some(iv), Some(salt)) = (iv, salt) {
            parts.push(iv);
            parts.push(salt);
        }
        parts.push(session_pepper);
        parts.push(&self.aad_static_commit);
        pae(&parts)
    }

    fn pipeline_context(
        &self,
        layout_nonce: &[u8],
        iv: &[u8],
        salt: &[u8],
        session_pepper: &[u8],
        frame_length: usize,
    ) -> Result<Vec<u8>> {
        let suite = u16le(SUITE_ID);
        let version = [VERSION];
        let frame_len = u64le(usize_to_u64(frame_length)?);
        let width = u64le(usize_to_u64(self.size_cypher)?);
        let sub_count = u64le(usize_to_u64(self.subkeys.len())?);
        xgen_kdf(
            DIGEST_LEN,
            "pipeline:context:3",
            &[
                &suite,
                &version,
                &frame_len,
                &width,
                &sub_count,
                layout_nonce,
                iv,
                salt,
                session_pepper,
            ],
            None,
        )
    }

    fn derive_subkey_tags(
        &self,
        auth_keys: &[Vec<u8>],
        header_core: &[u8],
        params_block: &[u8],
        aad_digest: &[u8],
        body: &[u8],
    ) -> Result<Vec<u8>> {
        if auth_keys.len() != self.subkeys.len() {
            return Err(Error::Crypto("invalid subkey authentication lane count"));
        }
        if auth_keys.is_empty() {
            return Ok(Vec::new());
        }
        let message_digest = xgen_kdf(
            DIGEST_LEN,
            "subkey:tag:message:3",
            &[header_core, params_block, aad_digest, body],
            None,
        )?;
        let mut out = Vec::with_capacity(auth_keys.len() * SUBKEY_TAG_LEN);
        let count = u64le(usize_to_u64(auth_keys.len())?);
        for (index, key) in auth_keys.iter().enumerate() {
            let index_le = u64le(usize_to_u64(index)?);
            let tag = xgen_kdf(
                SUBKEY_TAG_LEN,
                &format!("subkey:tag:{index}:3"),
                &[&index_le, &count, &message_digest],
                Some(key),
            )?;
            out.extend_from_slice(&tag);
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn gate_mac_key(
        &self,
        key_commit: &[u8],
        layout_nonce: &[u8],
        iv_salt_commit: &[u8],
        flags: u16,
        frame_length: usize,
        body_length: usize,
    ) -> Result<Vec<u8>> {
        if key_commit.len() != KEY_COMMIT_LEN
            || layout_nonce.len() != LAYOUT_NONCE_LEN
            || iv_salt_commit.len() != HEADER_COMMIT_LEN
            || flags & !FLAGS_MASK != 0
            || frame_length < FRAME_LEN_FIELD_LEN
        {
            return Err(Error::InvalidArgument("invalid gate MAC context"));
        }
        let suite = u16le(SUITE_ID);
        let version = [VERSION];
        let flags_le = u16le(flags);
        let frame_len = u64le(usize_to_u64(frame_length)?);
        let body_len = u64le(usize_to_u64(body_length)?);
        let master_len = u64le(usize_to_u64(self.master_key.len())?);
        let iv_len = u64le(IV_LEN as u64);
        let salt_len = u64le(SALT_LEN as u64);
        let width = u64le(usize_to_u64(self.size_cypher)?);
        let gate_len = u64le(GATE_TAG_LEN as u64);
        let hmac_len = u64le(HMAC_LEN as u64);
        xgen_kdf(
            DIGEST_LEN,
            "gate:mac:3",
            &[
                &suite,
                &version,
                HEADER_DOMAIN,
                &flags_le,
                &frame_len,
                &body_len,
                layout_nonce,
                iv_salt_commit,
                &master_len,
                &iv_len,
                &salt_len,
                &width,
                &gate_len,
                &hmac_len,
            ],
            Some(key_commit),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn mac_key(
        &self,
        key_commit: &[u8],
        layout_nonce: &[u8],
        iv: &[u8],
        salt: &[u8],
        iv_salt_commit: &[u8],
        session_pepper: &[u8],
    ) -> Result<Vec<u8>> {
        if key_commit.len() != KEY_COMMIT_LEN
            || layout_nonce.len() != LAYOUT_NONCE_LEN
            || iv.len() != IV_LEN
            || salt.len() != SALT_LEN
            || iv_salt_commit.len() != HEADER_COMMIT_LEN
            || session_pepper.len() != DIGEST_LEN
        {
            return Err(Error::InvalidArgument("invalid MAC context"));
        }
        let session_digest = digest_pae(&[session_pepper], "session:mac:v3")?;
        let suite = u16le(SUITE_ID);
        let version = [VERSION];
        let master_len = u64le(usize_to_u64(self.master_key.len())?);
        let iv_len = u64le(IV_LEN as u64);
        let salt_len = u64le(SALT_LEN as u64);
        let width = u64le(usize_to_u64(self.size_cypher)?);
        let gate_len = u64le(GATE_TAG_LEN as u64);
        let hmac_len = u64le(HMAC_LEN as u64);
        xgen_kdf(
            HMAC_LEN,
            "mac:3",
            &[
                &suite,
                &version,
                HEADER_DOMAIN,
                layout_nonce,
                iv,
                salt,
                iv_salt_commit,
                &master_len,
                &iv_len,
                &salt_len,
                &width,
                &gate_len,
                &hmac_len,
                &session_digest,
            ],
            Some(key_commit),
        )
    }

    fn params_block(
        &self,
        rounds: usize,
        frame_length: usize,
        body_length: usize,
        iv_salt_commit: &[u8],
        flags: u16,
    ) -> Result<Vec<u8>> {
        if !(FRAME_LEN_FIELD_LEN..=MAX_INPUT_LEN).contains(&frame_length)
            || body_length > MAX_INPUT_LEN
            || rounds == 0
            || rounds > u16::MAX as usize
            || iv_salt_commit.len() != HEADER_COMMIT_LEN
            || flags & !FLAGS_MASK != 0
            || flags & FLAG_FRAME_LEN_PRESENT == 0
        {
            return Err(Error::InvalidArgument("invalid parameter block"));
        }
        let mut sizes = Vec::with_capacity(10 * 8);
        for value in [
            self.master_key.len(),
            IV_LEN,
            SALT_LEN,
            self.size_cypher,
            GATE_TAG_LEN,
            HMAC_LEN,
            HEADER_COMMIT_LEN,
            KEY_COMMIT_LEN,
            SUBKEY_TAG_LEN,
            LANE_KEY_LEN,
        ] {
            sizes.extend_from_slice(&u64le(usize_to_u64(value)?));
        }
        let suite = u16le(SUITE_ID);
        let version = [VERSION];
        let flags_le = u16le(flags);
        let format = [3, 0];
        let rounds_le = u64le(usize_to_u64(rounds)?);
        let frame_len = u64le(usize_to_u64(frame_length)?);
        let body_len = u64le(usize_to_u64(body_length)?);
        let sub_count = u64le(usize_to_u64(self.subkeys.len())?);
        pae(&[
            HEADER_DOMAIN,
            &suite,
            &version,
            &sizes,
            &flags_le,
            &format,
            &rounds_le,
            &frame_len,
            &body_len,
            &sub_count,
            &self.params_subkeys_digest,
            iv_salt_commit,
            &self.aad_static_commit,
            &version,
        ])
    }

    fn aad_digest(&self, aad: Option<&[u8]>) -> Result<Vec<u8>> {
        validate_aad(aad)?;
        digest_pae(
            &[
                self.aad_static.as_deref().unwrap_or_default(),
                aad.filter(|value| !value.is_empty()).unwrap_or_default(),
            ],
            "aad:msg",
        )
    }
}

impl Drop for GenCypher {
    fn drop(&mut self) {
        self.master_key.zeroize();
        self.subkeys.zeroize();
        self.pepper.zeroize();
        self.salt.zeroize();
        self.aad_static.zeroize();
        self.params_subkeys_digest.zeroize();
        self.aad_static_commit.zeroize();
    }
}

fn build_header_core(layout_nonce: &[u8], iv_salt_commit: &[u8]) -> Result<Vec<u8>> {
    if layout_nonce.len() != LAYOUT_NONCE_LEN || iv_salt_commit.len() != HEADER_COMMIT_LEN {
        return Err(Error::InvalidArgument("invalid header core"));
    }
    concat_checked(&[layout_nonce, iv_salt_commit])
}

fn validate_envelope_dimensions(
    layout_nonce: &[u8],
    flags: u16,
    frame_length: usize,
    body_length: usize,
) -> Result<()> {
    if layout_nonce.len() != LAYOUT_NONCE_LEN
        || flags & !FLAGS_MASK != 0
        || !(FRAME_LEN_FIELD_LEN..=MAX_INPUT_LEN).contains(&frame_length)
        || body_length < frame_length
        || body_length > MAX_INPUT_LEN
    {
        return Err(Error::InvalidArgument("invalid envelope dimensions"));
    }
    Ok(())
}

fn compute_header_flags(salt_provided: bool, static_aad: bool, subkey_count: usize) -> u16 {
    let mut flags = FLAG_FRAME_LEN_PRESENT;
    if salt_provided {
        flags |= FLAG_SALT_PROVIDED;
    }
    if static_aad {
        flags |= FLAG_AAD_STATIC;
    }
    if subkey_count != 0 {
        flags |= FLAG_HAS_SUBKEYS;
    }
    flags
}

fn digest_pae(items: &[&[u8]], label: &str) -> Result<Vec<u8>> {
    let empty = [b"".as_slice()];
    let normalized = if items.is_empty() { &empty[..] } else { items };
    xgen_kdf(DIGEST_LEN, &format!("digest:{label}"), normalized, None)
}

fn validate_aad(aad: Option<&[u8]>) -> Result<()> {
    if aad.is_some_and(|value| value.len() > MAX_AAD_LEN) {
        return Err(Error::Limit("AAD exceeds 64 KiB"));
    }
    Ok(())
}

fn validate_key(key: &[u8], name: &'static str) -> Result<()> {
    if !matches!(key.len(), 32 | 64) {
        return Err(Error::InvalidArgument(
            "keys must be exactly 32 or 64 bytes",
        ));
    }
    if key.iter().fold(0u8, |acc, value| acc | value) == 0 {
        return Err(Error::InvalidArgument("keys must not be all zeroes"));
    }
    if key.len() == 64 && constant_time_eq(&key[..32], &key[32..]) {
        return Err(Error::InvalidArgument(
            "64-byte keys must not repeat the same 32-byte half",
        ));
    }
    let _ = name;
    Ok(())
}

fn obvious_key_alias(left: &[u8], right: &[u8]) -> bool {
    if left.len() == right.len() {
        return constant_time_eq(left, right);
    }
    let (short, long) = if left.len() == 32 && right.len() == 64 {
        (left, right)
    } else if right.len() == 32 && left.len() == 64 {
        (right, left)
    } else {
        return false;
    };
    constant_time_eq(short, &long[..32]) || constant_time_eq(short, &long[32..])
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() == right.len() {
        bool::from(left.ct_eq(right))
    } else {
        let mut difference = left.len() ^ right.len();
        let max_len = left.len().max(right.len());
        for index in 0..max_len {
            difference |= usize::from(
                left.get(index).copied().unwrap_or(0) ^ right.get(index).copied().unwrap_or(0),
            );
        }
        difference == 0
    }
}

fn random_bytes(length: usize) -> Result<Vec<u8>> {
    if length > MAX_INPUT_LEN {
        return Err(Error::Limit("random request too large"));
    }
    let mut out = vec![0u8; length];
    getrandom::fill(&mut out).map_err(|_| Error::Crypto("secure random source unavailable"))?;
    Ok(out)
}

fn concat_checked(parts: &[&[u8]]) -> Result<Vec<u8>> {
    let total = parts.iter().try_fold(0usize, |sum, part| {
        sum.checked_add(part.len())
            .filter(|length| *length <= MAX_INPUT_LEN)
            .ok_or(Error::Limit("concatenation exceeds maximum input length"))
    })?;
    let mut out = Vec::with_capacity(total);
    for part in parts {
        out.extend_from_slice(part);
    }
    Ok(out)
}

fn xor_with_mask(input: &[u8], mask: &[u8]) -> Result<Vec<u8>> {
    if mask.is_empty() {
        return Err(Error::InvalidArgument("empty XOR mask"));
    }
    Ok(input
        .iter()
        .enumerate()
        .map(|(index, byte)| byte ^ mask[index % mask.len()])
        .collect())
}

fn collect_lanes<'a>(master: &'a [u8], subkeys: &'a [Vec<u8>]) -> Vec<&'a [u8]> {
    std::iter::once(master)
        .chain(subkeys.iter().map(Vec::as_slice))
        .collect()
}

fn multi_lane_kdf(
    output_len: usize,
    label: &str,
    parts: &[&[u8]],
    lane_keys: &[&[u8]],
    work: Option<&CipherWork>,
) -> Result<Vec<u8>> {
    if output_len == 0 || lane_keys.is_empty() {
        return Err(Error::InvalidArgument("invalid multi-lane KDF request"));
    }
    let mut output = Zeroizing::new(vec![0u8; output_len]);
    let count = u64le(usize_to_u64(lane_keys.len())?);
    for (index, lane_key) in lane_keys.iter().enumerate() {
        if !matches!(lane_key.len(), 32 | 64) {
            return Err(Error::InvalidArgument("invalid lane key"));
        }
        let index_le = u64le(usize_to_u64(index)?);
        let mut lane_parts = Vec::with_capacity(parts.len() + 2);
        lane_parts.push(index_le.as_slice());
        lane_parts.push(count.as_slice());
        lane_parts.extend_from_slice(parts);
        let lane_label = format!("{label}:lane:{index}");
        let lane_output = Zeroizing::new(match work {
            Some(work) => work.kdf(output_len, &lane_label, &lane_parts, Some(lane_key))?,
            None => xgen_kdf(output_len, &lane_label, &lane_parts, Some(lane_key))?,
        });
        if let Some(work) = work {
            work.visit(output_len)?;
        }
        for (destination, source) in output.iter_mut().zip(lane_output.iter()) {
            *destination ^= source;
        }
    }
    Ok(std::mem::take(&mut *output))
}

fn unframe_plaintext(frame: &[u8]) -> Result<Vec<u8>> {
    let raw_length: [u8; 8] = frame
        .get(..8)
        .ok_or(Error::Authentication)?
        .try_into()
        .map_err(|_| Error::Authentication)?;
    let plaintext_length =
        usize::try_from(u64::from_le_bytes(raw_length)).map_err(|_| Error::Authentication)?;
    if plaintext_length > frame.len() - 8 {
        return Err(Error::Authentication);
    }
    Ok(frame[8..8 + plaintext_length].to_vec())
}

fn cover_frame_length(raw_frame_len: usize, max_frame_len: usize) -> Result<usize> {
    if raw_frame_len == 0 || max_frame_len == 0 || raw_frame_len > max_frame_len {
        return Err(Error::Limit("plaintext too large for framed payload"));
    }
    let bucket = if raw_frame_len <= 1024 {
        64
    } else if raw_frame_len <= 4 * 1024 {
        256
    } else if raw_frame_len <= 64 * 1024 {
        1024
    } else if raw_frame_len <= 1024 * 1024 {
        4 * 1024
    } else {
        64 * 1024
    };
    let covered = raw_frame_len
        .checked_add(bucket - 1)
        .map(|value| value / bucket * bucket)
        .ok_or(Error::Limit("frame length overflow"))?
        .min(max_frame_len);
    if covered < raw_frame_len {
        return Err(Error::Limit("invalid covered frame length"));
    }
    Ok(covered)
}

fn usize_to_u64(value: usize) -> Result<u64> {
    u64::try_from(value).map_err(|_| Error::Limit("integer conversion overflow"))
}

fn schedule_rounds_for_width(width: usize) -> Result<usize> {
    if !valid_cypher_width(width) {
        return Err(Error::InvalidArgument("invalid cipher width"));
    }
    Ok(MAX_ROUNDS)
}

fn valid_cypher_width(width: usize) -> bool {
    (CYPHER_MIN_LEN..=CYPHER_MAX_LEN).contains(&width)
        && width.is_multiple_of(CYPHER_MIN_LEN)
        && (width / CYPHER_MIN_LEN).is_power_of_two()
}

fn estimate_schedule_bytes(width: usize, subkey_count: usize) -> Result<usize> {
    if subkey_count > SUBKEYS_MAX {
        return Err(Error::InvalidArgument("invalid schedule subkey count"));
    }
    let rounds = schedule_rounds_for_width(width)?;
    let steps = rounds
        .checked_mul(MAX_STEPS_PER_LANE_ROUND * (1 + subkey_count))
        .ok_or(Error::Limit("schedule estimate overflow"))?;
    steps
        .checked_mul(20 * width + 1024)
        .ok_or(Error::Limit("schedule estimate overflow"))
}

fn select_cypher_length(master_len: usize, subkey_lengths: &[usize]) -> Result<usize> {
    if !matches!(master_len, 32 | 64)
        || subkey_lengths
            .iter()
            .any(|length| !matches!(length, 32 | 64))
    {
        return Err(Error::InvalidArgument(
            "invalid key length for cipher width",
        ));
    }
    let base: usize = if master_len == 64 { 256 } else { 128 };
    let desired = subkey_lengths.iter().try_fold(base, |sum, length| {
        sum.checked_add(*length)
            .ok_or(Error::Limit("cipher width overflow"))
    })?;
    let candidate = desired
        .max(base)
        .checked_next_power_of_two()
        .ok_or(Error::Limit("cipher width overflow"))?
        .min(CYPHER_MAX_LEN);
    if !valid_cypher_width(candidate) {
        return Err(Error::InvalidArgument("unable to select a cipher width"));
    }
    if estimate_schedule_bytes(candidate, subkey_lengths.len())? > MAX_SCHEDULE_ESTIMATE {
        return Err(Error::Limit(
            "key configuration exceeds safe schedule budget",
        ));
    }
    Ok(candidate)
}

fn enforce_pipeline_work_budget(
    data_length: usize,
    width: usize,
    subkey_count: usize,
) -> Result<()> {
    if data_length == 0 || subkey_count > SUBKEYS_MAX {
        return Err(Error::InvalidArgument("invalid pipeline dimensions"));
    }
    schedule_rounds_for_width(width)?;
    let steps = MIN_ROUNDS * MIN_STEPS_PER_LANE_ROUND * (1 + subkey_count);
    if usize_to_u64(data_length)?
        .checked_mul(usize_to_u64(steps)?)
        .ok_or(Error::Limit("pipeline work overflow"))?
        > MAX_PIPELINE_TRANSFORM_BYTES
    {
        return Err(Error::Limit("requested cipher work exceeds safety limit"));
    }
    let minimum = crate::work::ScheduleCost::minimum(subkey_count);
    if estimate_kdf_calls(data_length, width, subkey_count, &minimum) > MAX_KDF_CALLS
        || crate::work::estimate_transform_visits(data_length, width, subkey_count, &minimum)?
            > crate::work::MAX_WORK_ITERATIONS
    {
        return Err(Error::Limit("requested cipher work exceeds safety limit"));
    }
    Ok(())
}

fn enforce_schedule_work(
    data_length: usize,
    width: usize,
    subkeys: usize,
    schedule: &FullSchedule,
) -> Result<()> {
    let mut cost = crate::work::ScheduleCost {
        lanes: (schedule.rounds * (1 + subkeys)) as u64,
        families: [0; 9],
    };
    for round in &schedule.per_round {
        for steps in std::iter::once(&round.base).chain(round.per_subkey.iter()) {
            for step in steps {
                cost.families[step.name as usize] += 1;
            }
        }
    }
    if cost.families.iter().sum::<u64>() * data_length as u64 > MAX_PIPELINE_TRANSFORM_BYTES
        || estimate_kdf_calls(data_length, width, subkeys, &cost) > MAX_KDF_CALLS
        || crate::work::estimate_transform_visits(data_length, width, subkeys, &cost)?
            > crate::work::MAX_WORK_ITERATIONS
    {
        return Err(Error::Limit("requested cipher work exceeds safety limit"));
    }
    Ok(())
}

fn derive_schedule_choice(
    label: &str,
    parts: &[&[u8]],
    key: &[u8],
    bound: usize,
    work: &CipherWork,
) -> Result<usize> {
    let seed = Zeroizing::new(work.kdf(32, label, parts, Some(key))?);
    let mut stream = SlotsStream::new(&seed, Some(work))?;
    stream.next_below(bound)
}

fn derive_message_rounds(
    key_commit: &[u8],
    nonce: &[u8],
    frame_length: usize,
    body_length: usize,
    work: &CipherWork,
) -> Result<usize> {
    Ok(MIN_ROUNDS
        + derive_schedule_choice(
            "sched:rounds:count:3",
            &[
                nonce,
                &u64le(usize_to_u64(frame_length)?),
                &u64le(usize_to_u64(body_length)?),
            ],
            key_commit,
            MAX_ROUNDS - MIN_ROUNDS + 1,
            work,
        )?)
}

fn derive_round_root(
    lane_key: &[u8],
    context: &[u8],
    round: usize,
    lane: usize,
    lane_count: usize,
    rounds: usize,
    work: &CipherWork,
) -> Result<Vec<u8>> {
    if lane_key.len() != LANE_KEY_LEN
        || !(MIN_ROUNDS..=MAX_ROUNDS).contains(&rounds)
        || round >= rounds
        || lane_count == 0
        || lane_count > SUBKEYS_MAX + 1
        || lane >= lane_count
    {
        return Err(Error::InvalidArgument("invalid round root context"));
    }
    work.kdf(
        LANE_KEY_LEN,
        "sched:round:root:3",
        &[
            context,
            &u64le(usize_to_u64(lane)?),
            &u64le(usize_to_u64(lane_count)?),
            &u64le(usize_to_u64(round)?),
            &u64le(usize_to_u64(rounds)?),
            &u64le(usize_to_u64(MIN_STEPS_PER_LANE_ROUND)?),
            &u64le(usize_to_u64(MAX_STEPS_PER_LANE_ROUND)?),
        ],
        Some(lane_key),
    )
}

struct ScheduleLanes {
    master: Zeroizing<Vec<u8>>,
    subkeys: Zeroizing<Vec<Vec<u8>>>,
    coverage_pairs: Zeroizing<Vec<usize>>,
}

fn derive_schedule_lanes(
    master_key: &[u8],
    subkeys: &[Vec<u8>],
    schedule_context: &[u8],
    work: &CipherWork,
) -> Result<ScheduleLanes> {
    let sub_count = u64le(usize_to_u64(subkeys.len())?);
    let base_vector = Zeroizing::new(work.kdf(
        LANE_KEY_LEN,
        "sched:base:root:3",
        &[schedule_context],
        Some(master_key),
    )?);
    let base_binding = Zeroizing::new(work.kdf(
        LANE_KEY_LEN,
        "sched:base:binding:3",
        &[schedule_context],
        Some(&base_vector),
    )?);
    let mut sub_vectors = Zeroizing::new(Vec::with_capacity(subkeys.len()));
    for (index, key) in subkeys.iter().enumerate() {
        let index_le = u64le(usize_to_u64(index)?);
        sub_vectors.push(work.kdf(
            LANE_KEY_LEN,
            &format!("sched:sub:{index}:root:3"),
            &[schedule_context, &base_binding, &index_le, &sub_count],
            Some(key),
        )?);
    }

    let mut coverage_pairs = Zeroizing::new(Vec::with_capacity(subkeys.len() + 1));
    for (lane, key) in std::iter::once(&*base_vector)
        .chain(sub_vectors.iter())
        .enumerate()
    {
        coverage_pairs.push(derive_schedule_choice(
            "sched:coverage:3",
            &[schedule_context, &u64le(usize_to_u64(lane)?)],
            key,
            6,
            work,
        )?);
    }
    Ok(ScheduleLanes {
        master: base_vector,
        subkeys: sub_vectors,
        coverage_pairs,
    })
}

// Scheduling, block transforms, and dispersed layout are implemented below.

impl GenCypher {
    #[allow(clippy::too_many_arguments)]
    fn schedule_algorithms(
        &self,
        rounds: usize,
        master_key: &[u8],
        subkeys: &[Vec<u8>],
        data_length: usize,
        layout_nonce: &[u8],
        iv: &[u8],
        salt: &[u8],
        pepper: &[u8],
        work: &CipherWork,
    ) -> Result<FullSchedule> {
        if !(MIN_ROUNDS..=MAX_ROUNDS).contains(&rounds)
            || !valid_cypher_width(self.size_cypher)
            || data_length == 0
            || !matches!(master_key.len(), 32 | 64)
            || subkeys.len() != self.subkeys.len()
            || subkeys.iter().any(|key| !matches!(key.len(), 32 | 64))
        {
            return Err(Error::InvalidArgument("invalid schedule configuration"));
        }
        let work_len = self.size_cypher.min(data_length.max(1));
        let suite = u16le(SUITE_ID);
        let version = [VERSION];
        let configured_len = u64le(usize_to_u64(self.size_cypher)?);
        let work_len_le = u64le(usize_to_u64(work_len)?);
        let data_len = u64le(usize_to_u64(data_length)?);
        let sub_count = u64le(usize_to_u64(subkeys.len())?);
        let schedule_context = Zeroizing::new(pae(&[
            &suite,
            &version,
            b"independent-schedule-lanes",
            &u64le(usize_to_u64(rounds)?),
            &configured_len,
            &work_len_le,
            &data_len,
            &sub_count,
            layout_nonce,
            iv,
            salt,
            pepper,
        ])?);
        let lanes = derive_schedule_lanes(master_key, subkeys, &schedule_context, work)?;
        let mut first_operation = None;
        let mut previous_operation = None;

        let mut per_round = Vec::with_capacity(rounds);
        for round_index in 0..rounds {
            let base = self.sequence_for_lane(
                round_index,
                rounds,
                lanes.coverage_pairs[0],
                "base",
                &lanes.master,
                previous_operation,
                if round_index == rounds - 1 && lanes.subkeys.is_empty() {
                    first_operation
                } else {
                    None
                },
                None,
                work_len,
                &schedule_context,
                work,
            )?;
            first_operation.get_or_insert(base[0].name);
            previous_operation = base.last().map(|step| step.name);
            let mut per_subkey = Vec::with_capacity(lanes.subkeys.len());
            for (subkey_index, lane_key) in lanes.subkeys.iter().enumerate() {
                let sequence = self.sequence_for_lane(
                    round_index,
                    rounds,
                    lanes.coverage_pairs[subkey_index + 1],
                    &format!("sk{subkey_index}"),
                    lane_key,
                    previous_operation,
                    if round_index == rounds - 1 && subkey_index == lanes.subkeys.len() - 1 {
                        first_operation
                    } else {
                        None
                    },
                    Some(subkey_index),
                    work_len,
                    &schedule_context,
                    work,
                )?;
                previous_operation = sequence.last().map(|step| step.name);
                per_subkey.push(sequence);
            }
            per_round.push(RoundSchedule { base, per_subkey });
        }
        let schedule = FullSchedule { rounds, per_round };
        enforce_schedule_work(data_length, self.size_cypher, subkeys.len(), &schedule)?;
        Ok(schedule)
    }

    #[allow(clippy::too_many_arguments)]
    fn sequence_for_lane(
        &self,
        round_index: usize,
        rounds: usize,
        coverage_pair: usize,
        tag: &str,
        lane_key: &[u8],
        previous: Option<AlgoName>,
        following: Option<AlgoName>,
        for_subkey: Option<usize>,
        work_len: usize,
        schedule_context: &[u8],
        work: &CipherWork,
    ) -> Result<Vec<Step>> {
        let round_root = Zeroizing::new(derive_round_root(
            lane_key,
            schedule_context,
            round_index,
            for_subkey.map_or(0, |i| i + 1),
            self.subkeys.len() + 1,
            rounds,
            work,
        )?);
        let round_tag = u64le(usize_to_u64(round_index)?);
        let target_count = MIN_STEPS_PER_LANE_ROUND
            + derive_schedule_choice(
                "sched:steps:count:3",
                &[schedule_context, &round_tag, tag.as_bytes()],
                &round_root,
                MAX_STEPS_PER_LANE_ROUND - MIN_STEPS_PER_LANE_ROUND + 1,
                work,
            )?;
        let seed = Zeroizing::new(work.kdf(
            32,
            &format!("sched:sequence:{tag}:r{round_index}:3"),
            &[
                schedule_context,
                &round_tag,
                tag.as_bytes(),
                &u64le(usize_to_u64(target_count)?),
            ],
            Some(&round_root),
        )?);
        let mut stream = SlotsStream::new(&seed, Some(work))?;
        let names = round_schedule::derive(
            |bound| stream.next_below(bound),
            previous,
            following,
            work,
            target_count,
            round_schedule::coverage_mask(coverage_pair, round_index)?,
        )?;
        let mut output = Vec::with_capacity(names.len());
        for (index, name) in names.into_iter().enumerate() {
            let label = if let Some(subkey_index) = for_subkey {
                format!(
                    "variable:{}:r{round_index}:sk{subkey_index}:i{index}",
                    name.as_str()
                )
            } else {
                format!("variable:{}:r{round_index}:base:i{index}", name.as_str())
            };
            output.push(self.prepare_step(
                round_index,
                name,
                label,
                for_subkey,
                index,
                tag,
                &round_root,
                work_len,
                schedule_context,
                work,
            )?);
        }
        Ok(output)
    }

    #[allow(clippy::too_many_arguments, clippy::unused_self)]
    fn prepare_step(
        &self,
        round_index: usize,
        name: AlgoName,
        label: String,
        for_subkey: Option<usize>,
        step_index: usize,
        tag: &str,
        lane_vector: &[u8],
        work_len: usize,
        schedule_context: &[u8],
        work: &CipherWork,
    ) -> Result<Step> {
        let mut prepared = PreparedStep::default();
        let round_tag = u64le(usize_to_u64(round_index)?);
        let step_index_le = u64le(usize_to_u64(step_index)?);
        let salt_extra = Zeroizing::new(work.kdf(
            16,
            &format!("prep:salt:{tag}:r{round_index}:i{step_index}:3"),
            &[&round_tag, label.as_bytes(), &step_index_le],
            Some(lane_vector),
        )?);
        let subkey_index = for_subkey.map(usize_to_u64).transpose()?.map(u64le);
        let step_material = Zeroizing::new(work.kdf(
            LANE_KEY_LEN,
            &format!(
                "prep:{}:root:r{round_index}:i{step_index}:{tag}:3",
                name.as_str()
            ),
            &[
                schedule_context,
                &round_tag,
                label.as_bytes(),
                &step_index_le,
                subkey_index.as_ref().map_or(&[][..], <[u8; 8]>::as_slice),
                &salt_extra,
            ],
            Some(lane_vector),
        )?);
        prepared.stream_key = work.kdf(
            32,
            "ks:stream:key:3",
            &[&round_tag, label.as_bytes()],
            Some(&step_material),
        )?;
        prepared.mix_key = work.kdf(
            32,
            "ks:mix:key:3",
            &[&round_tag, label.as_bytes()],
            Some(&step_material),
        )?;
        if matches!(name, AlgoName::DiagonalUpRight | AlgoName::DiagonalUpLeft) {
            return Ok(Step {
                name,
                label,
                prepared,
            });
        }
        prepared.permutation_key = work.kdf(
            32,
            "perm:resize:key:3",
            &[&round_tag, label.as_bytes()],
            Some(&step_material),
        )?;
        let work_len_le = u64le(usize_to_u64(work_len)?);
        let mask_bundle = Zeroizing::new(work.kdf(
            4 * work_len,
            &format!("prep:masks:bundle:r{round_index}:i{step_index}:{tag}:3"),
            &[&work_len_le, &round_tag, label.as_bytes()],
            Some(&step_material),
        )?);
        prepared.rotate_mask = mask_bundle[..work_len].to_vec();
        prepared.add_mask = mask_bundle[work_len..2 * work_len].to_vec();
        prepared.xor_mask = mask_bundle[2 * work_len..3 * work_len].to_vec();
        prepared.blind_mask = mask_bundle[3 * work_len..].to_vec();
        if name == AlgoName::Permute {
            let (permutation, inverse) = derive_permutation(
                work_len,
                &format!("prep:perm:r{round_index}:i{step_index}:{tag}"),
                &step_material,
                work,
            )?;
            prepared.permutation = permutation;
            prepared.inverse = inverse;
        }
        if name == AlgoName::Substitute {
            let (forward, inverse) = derive_algebraic_sbox(
                &format!("prep:sub:sbox:r{round_index}:i{step_index}:{tag}"),
                &step_material,
                work,
            )?;
            prepared.sbox = Some(forward);
            prepared.inverse_sbox = Some(inverse);
        }
        Ok(Step {
            name,
            label,
            prepared,
        })
    }

    #[allow(clippy::too_many_lines)]
    fn pipeline_blocks(
        &self,
        data: &[u8],
        encrypt: bool,
        schedule: &FullSchedule,
        pipeline_keys: PipelineKeys<'_>,
        work: &CipherWork,
    ) -> Result<Vec<u8>> {
        if data.is_empty() {
            return Ok(Vec::new());
        }
        if pipeline_keys.context.len() != DIGEST_LEN
            || pipeline_keys.sub_chain_keys.len() != self.subkeys.len()
        {
            return Err(Error::InvalidArgument("invalid pipeline keys"));
        }
        let chain_lane_keys =
            collect_lanes(pipeline_keys.master_chain_key, pipeline_keys.sub_chain_keys);
        if chain_lane_keys
            .iter()
            .any(|key| !matches!(key.len(), 32 | 64))
        {
            return Err(Error::InvalidArgument("invalid pipeline lane key"));
        }
        let block_width = self.size_cypher;
        let blocks = data.len().div_ceil(block_width);
        let mut pre_mask_cache = HashMap::new();
        let mut post_mask_cache = HashMap::new();
        let mut key_stream_bindings: HashMap<String, KeyStreamBinding> = HashMap::new();
        let mut output = Zeroizing::new(vec![0u8; data.len()]);
        let mut previous_ciphertext = Zeroizing::new(Vec::new());

        for block_index in 0..blocks {
            let offset = block_index * block_width;
            let length = block_width.min(data.len() - offset);
            let input_block = &data[offset..offset + length];
            if encrypt {
                let pre_mask = Zeroizing::new(if block_index == 0 {
                    combined_lane_mask(
                        &mut pre_mask_cache,
                        "chain:pre",
                        length,
                        data.len(),
                        pipeline_keys.context,
                        &chain_lane_keys,
                        work,
                    )?
                } else {
                    previous_ciphertext.to_vec()
                });
                let mut block = Zeroizing::new(
                    input_block
                        .iter()
                        .enumerate()
                        .map(|(index, byte)| byte ^ pre_mask[index % pre_mask.len()])
                        .collect::<Vec<u8>>(),
                );
                for (round_index, round) in schedule.per_round.iter().enumerate() {
                    for step in &round.base {
                        let label =
                            format!("algo:{}|{}|r:{round_index}", step.name.as_str(), step.label);
                        let key_stream = Zeroizing::new(make_key_stream_block(
                            &mut key_stream_bindings,
                            &step.prepared,
                            &label,
                            length,
                            block_index,
                            pre_mask_or_previous(block_index, &pre_mask, &previous_ciphertext),
                            data.len(),
                            pipeline_keys.context,
                            work,
                        )?);
                        block = Zeroizing::new(apply_step(
                            true,
                            step,
                            &block,
                            &key_stream,
                            length,
                            work,
                        )?);
                    }
                    for (subkey_index, sequence) in round.per_subkey.iter().enumerate() {
                        for step in sequence {
                            let label = format!(
                                "algo:{}|{}|r:{round_index}|sk:{subkey_index}",
                                step.name.as_str(),
                                step.label
                            );
                            let key_stream = Zeroizing::new(make_key_stream_block(
                                &mut key_stream_bindings,
                                &step.prepared,
                                &label,
                                length,
                                block_index,
                                pre_mask_or_previous(block_index, &pre_mask, &previous_ciphertext),
                                data.len(),
                                pipeline_keys.context,
                                work,
                            )?);
                            block = Zeroizing::new(apply_step(
                                true,
                                step,
                                &block,
                                &key_stream,
                                length,
                                work,
                            )?);
                        }
                    }
                }
                if block_index == blocks - 1 {
                    let post_mask = Zeroizing::new(combined_lane_mask(
                        &mut post_mask_cache,
                        "chain:post",
                        length,
                        data.len(),
                        pipeline_keys.context,
                        &chain_lane_keys,
                        work,
                    )?);
                    for (byte, mask) in block.iter_mut().zip(post_mask.iter()) {
                        *byte ^= mask;
                    }
                }
                output[offset..offset + length].copy_from_slice(&block);
                previous_ciphertext.zeroize();
                previous_ciphertext = block;
            } else {
                let current_ciphertext = Zeroizing::new(input_block.to_vec());
                let previous_for_key_stream = Zeroizing::new(if block_index == 0 {
                    combined_lane_mask(
                        &mut pre_mask_cache,
                        "chain:pre",
                        length,
                        data.len(),
                        pipeline_keys.context,
                        &chain_lane_keys,
                        work,
                    )?
                } else {
                    previous_ciphertext.to_vec()
                });
                let mut block = Zeroizing::new(input_block.to_vec());
                if block_index == blocks - 1 {
                    let post_mask = Zeroizing::new(combined_lane_mask(
                        &mut post_mask_cache,
                        "chain:post",
                        length,
                        data.len(),
                        pipeline_keys.context,
                        &chain_lane_keys,
                        work,
                    )?);
                    for (byte, mask) in block.iter_mut().zip(post_mask.iter()) {
                        *byte ^= mask;
                    }
                }
                for round_index in (0..schedule.rounds).rev() {
                    let round = &schedule.per_round[round_index];
                    for subkey_index in (0..round.per_subkey.len()).rev() {
                        for step in round.per_subkey[subkey_index].iter().rev() {
                            let label = format!(
                                "algo:{}|{}|r:{round_index}|sk:{subkey_index}",
                                step.name.as_str(),
                                step.label
                            );
                            let key_stream = Zeroizing::new(make_key_stream_block(
                                &mut key_stream_bindings,
                                &step.prepared,
                                &label,
                                length,
                                block_index,
                                &previous_for_key_stream,
                                data.len(),
                                pipeline_keys.context,
                                work,
                            )?);
                            block = Zeroizing::new(apply_step(
                                false,
                                step,
                                &block,
                                &key_stream,
                                length,
                                work,
                            )?);
                        }
                    }
                    for step in round.base.iter().rev() {
                        let label =
                            format!("algo:{}|{}|r:{round_index}", step.name.as_str(), step.label);
                        let key_stream = Zeroizing::new(make_key_stream_block(
                            &mut key_stream_bindings,
                            &step.prepared,
                            &label,
                            length,
                            block_index,
                            &previous_for_key_stream,
                            data.len(),
                            pipeline_keys.context,
                            work,
                        )?);
                        block = Zeroizing::new(apply_step(
                            false,
                            step,
                            &block,
                            &key_stream,
                            length,
                            work,
                        )?);
                    }
                }
                for (byte, mask) in block.iter_mut().zip(previous_for_key_stream.iter().cycle()) {
                    *byte ^= mask;
                }
                output[offset..offset + length].copy_from_slice(&block);
                previous_ciphertext.zeroize();
                previous_ciphertext = current_ciphertext;
            }
        }
        previous_ciphertext.zeroize();
        Ok(std::mem::take(&mut *output))
    }
}

fn pre_mask_or_previous<'a>(
    block_index: usize,
    pre_mask: &'a [u8],
    previous_ciphertext: &'a [u8],
) -> &'a [u8] {
    if block_index == 0 {
        pre_mask
    } else {
        previous_ciphertext
    }
}

fn combined_lane_mask(
    cache: &mut HashMap<usize, Zeroizing<Vec<u8>>>,
    label: &str,
    length: usize,
    total_length: usize,
    pipeline_context: &[u8],
    lane_keys: &[&[u8]],
    work: &CipherWork,
) -> Result<Vec<u8>> {
    if let Some(mask) = cache.get(&length) {
        return Ok(mask.to_vec());
    }
    let mut combined = Zeroizing::new(vec![0u8; length]);
    let lane_count = u64le(usize_to_u64(lane_keys.len())?);
    let length_le = u64le(usize_to_u64(length)?);
    let total_le = u64le(usize_to_u64(total_length)?);
    for (lane_index, lane_key) in lane_keys.iter().enumerate() {
        let lane_le = u64le(usize_to_u64(lane_index)?);
        let lane_mask = Zeroizing::new(work.kdf(
            length,
            &format!("{label}:lane:{lane_index}:3"),
            &[
                pipeline_context,
                &lane_le,
                &lane_count,
                &length_le,
                &total_le,
            ],
            Some(lane_key),
        )?);
        for (destination, source) in combined.iter_mut().zip(lane_mask.iter()) {
            *destination ^= source;
        }
    }
    cache.insert(length, combined.clone());
    Ok(std::mem::take(&mut *combined))
}

#[allow(clippy::too_many_arguments)]
fn make_key_stream_block(
    cache: &mut HashMap<String, KeyStreamBinding>,
    prepared: &PreparedStep,
    label: &str,
    length: usize,
    block_index: usize,
    previous_ciphertext: &[u8],
    total_length: usize,
    pipeline_context: &[u8],
    work: &CipherWork,
) -> Result<Vec<u8>> {
    if !cache.contains_key(label) {
        let mut context = Zeroizing::new(pae(&[label.as_bytes(), pipeline_context])?);
        let block_key = work.kdf(
            LANE_KEY_LEN,
            "ks:block:bind:3",
            &[&context, &prepared.mix_key],
            Some(&prepared.stream_key),
        )?;
        cache.insert(
            label.to_owned(),
            KeyStreamBinding {
                context: std::mem::take(&mut *context),
                block_key,
            },
        );
    }
    let binding = cache
        .get(label)
        .ok_or(Error::Crypto("missing key-stream binding"))?;
    let block_le = u64le(usize_to_u64(block_index)?);
    let length_le = u64le(usize_to_u64(length)?);
    let total_le = u64le(usize_to_u64(total_length)?);
    let mut bundle = Zeroizing::new(work.kdf(
        2 * length,
        "ks:block:3",
        &[
            &block_le,
            &length_le,
            &total_le,
            previous_ciphertext,
            &binding.context,
        ],
        Some(&binding.block_key),
    )?);
    for index in 0..length {
        bundle[index] = combine_key_stream_byte(bundle[index], bundle[length + index], index);
    }
    bundle[length..].zeroize();
    bundle.truncate(length);
    Ok(std::mem::take(&mut *bundle))
}

fn apply_step(
    encrypt: bool,
    step: &Step,
    block: &[u8],
    key_stream: &[u8],
    length: usize,
    work: &CipherWork,
) -> Result<Vec<u8>> {
    work.visit(length)?;
    match step.name {
        AlgoName::Rotate => {
            work.visit(crate::rotate_diffusion::VISITS_PER_BYTE * length)?;
            step_rotate(
                encrypt,
                block,
                &step.prepared.rotate_mask,
                key_stream,
                length,
            )
        }
        AlgoName::Addition => Ok(step_addition(
            encrypt,
            block,
            &step.prepared.add_mask,
            key_stream,
            length,
        )),
        AlgoName::Xor => Ok(step_xor(block, &step.prepared.xor_mask, key_stream, length)),
        AlgoName::Permute => step_permute(
            encrypt,
            block,
            &step.prepared.permutation,
            &step.prepared.inverse,
            length,
            &step.prepared.permutation_key,
            work,
        ),
        AlgoName::Substitute => step_substitute(
            encrypt,
            block,
            &step.prepared.blind_mask,
            key_stream,
            length,
            step.prepared
                .sbox
                .as_deref()
                .ok_or(Error::Crypto("missing S-box"))?,
            step.prepared
                .inverse_sbox
                .as_deref()
                .ok_or(Error::Crypto("missing inverse S-box"))?,
        ),
        AlgoName::Diffusion => step_diffusion(
            encrypt,
            block,
            &step.prepared.stream_key,
            key_stream,
            length,
            work,
        ),
        AlgoName::Shuffle => step_shuffle(encrypt, block, key_stream, length, work),
        AlgoName::DiagonalUpRight | AlgoName::DiagonalUpLeft => step_diagonal(
            encrypt,
            block,
            key_stream,
            &step.prepared.stream_key,
            step.name,
            work,
        ),
    }
}

fn step_diagonal(
    encrypt: bool,
    block: &[u8],
    key_stream: &[u8],
    stream_key: &[u8],
    name: AlgoName,
    work: &CipherWork,
) -> Result<Vec<u8>> {
    let (label, right) = match name {
        AlgoName::DiagonalUpRight => ("diagonal:shift:up-right:3", 1),
        AlgoName::DiagonalUpLeft => ("diagonal:shift:up-left:3", 0),
        _ => return Err(Error::InvalidArgument("invalid diagonal direction")),
    };
    let length = u64le(usize_to_u64(block.len())?);
    let material = Zeroizing::new(work.kdf(32, label, &[key_stream, &length], Some(stream_key))?);
    diagonal_shift::apply(
        block,
        &material,
        subtle::Choice::from(right),
        !encrypt,
        work,
    )
}

fn step_rotate(
    encrypt: bool,
    block: &[u8],
    rotate_mask: &[u8],
    key_stream: &[u8],
    length: usize,
) -> Result<Vec<u8>> {
    let mut output = Zeroizing::new(block[..length].to_vec());
    if !encrypt {
        crate::rotate_diffusion::diffuse_tiles(&mut output, true)?;
    }
    for index in 0..length {
        let rotation = (rotate_mask[index % rotate_mask.len()] ^ (key_stream[index] & 7)) & 7;
        output[index] = if encrypt {
            output[index].rotate_left(u32::from(rotation))
        } else {
            output[index].rotate_right(u32::from(rotation))
        };
    }
    if encrypt {
        crate::rotate_diffusion::diffuse_tiles(&mut output, false)?;
    }
    Ok(std::mem::take(&mut *output))
}

fn step_addition(
    encrypt: bool,
    block: &[u8],
    add_mask: &[u8],
    key_stream: &[u8],
    length: usize,
) -> Vec<u8> {
    (0..length)
        .map(|index| {
            if encrypt {
                block[index]
                    .wrapping_add(add_mask[index % add_mask.len()])
                    .wrapping_add(key_stream[index])
            } else {
                block[index]
                    .wrapping_sub(add_mask[index % add_mask.len()])
                    .wrapping_sub(key_stream[index])
            }
        })
        .collect()
}

fn step_xor(block: &[u8], xor_mask: &[u8], key_stream: &[u8], length: usize) -> Vec<u8> {
    (0..length)
        .map(|index| block[index] ^ xor_mask[index % xor_mask.len()] ^ key_stream[index])
        .collect()
}

fn step_permute(
    encrypt: bool,
    block: &[u8],
    full_permutation: &[usize],
    full_inverse: &[usize],
    length: usize,
    permutation_key: &[u8],
    work: &CipherWork,
) -> Result<Vec<u8>> {
    if length == 0 {
        return Ok(Vec::new());
    }
    let (permutation, inverse) = if full_permutation.len() == length && full_inverse.len() == length
    {
        (full_permutation.to_vec(), full_inverse.to_vec())
    } else {
        let full_len = u64le(usize_to_u64(full_permutation.len())?);
        let length_le = u64le(usize_to_u64(length)?);
        let seed_material = pae(&[permutation_key, &full_len, &length_le])?;
        derive_fisher_yates_permutation(length, "perm:resize:fisher-yates:3", &seed_material, work)?
    };
    let indexes = if encrypt { &permutation } else { &inverse };
    Ok(indexes.iter().map(|index| block[*index]).collect())
}

#[allow(clippy::too_many_arguments)]
fn step_substitute(
    encrypt: bool,
    block: &[u8],
    blind_mask: &[u8],
    key_stream: &[u8],
    length: usize,
    sbox: &[u8],
    inverse_sbox: &[u8],
) -> Result<Vec<u8>> {
    if sbox.len() != 256 || inverse_sbox.len() != 256 {
        return Err(Error::Crypto("invalid S-box"));
    }
    Ok((0..length)
        .map(|index| {
            if encrypt {
                sbox[usize::from(
                    block[index] ^ blind_mask[index % blind_mask.len()] ^ key_stream[index],
                )]
            } else {
                inverse_sbox[usize::from(block[index])]
                    ^ blind_mask[index % blind_mask.len()]
                    ^ key_stream[index]
            }
        })
        .collect())
}

fn step_diffusion(
    encrypt: bool,
    block: &[u8],
    stream_key: &[u8],
    key_stream: &[u8],
    length: usize,
    work: &CipherWork,
) -> Result<Vec<u8>> {
    work.visit(crate::feistel_diffusion::VISITS_PER_BYTE * length)?;
    if length != key_stream.len() || length > block.len() {
        return Err(Error::InvalidArgument("invalid Feistel block length"));
    }
    let keys = crate::feistel_diffusion::derive_keys(key_stream, stream_key, work)?;
    crate::feistel_diffusion::apply(&block[..length], &keys, !encrypt, work)
}

fn step_shuffle(
    encrypt: bool,
    block: &[u8],
    key_stream: &[u8],
    length: usize,
    work: &CipherWork,
) -> Result<Vec<u8>> {
    if length <= 1 {
        return Ok(block.to_vec());
    }
    let length_le = u64le(usize_to_u64(length)?);
    let key =
        Zeroizing::new(work.kdf(32, "shuffle:network:key:3", &[key_stream, &length_le], None)?);
    let priorities = Zeroizing::new(work.kdf(
        crate::oblivious_shuffle::PRIORITY_BYTES * length,
        "shuffle:network:priorities:3",
        &[&length_le],
        Some(&key),
    )?);
    let controls = crate::oblivious_shuffle::compile(&priorities, length, work)?;
    crate::oblivious_shuffle::apply(block, &controls, !encrypt, work)
}

fn combine_key_stream_byte(key_stream_byte: u8, mix_byte: u8, index: usize) -> u8 {
    let index_low = index.to_le_bytes()[0];
    let counter = mix_byte.wrapping_add(index_low);
    let rotation = (mix_byte ^ index_low.wrapping_mul(0x9d)) & 7;
    let mask = mix_byte.rotate_left(u32::from(mix_byte >> 5));
    key_stream_byte
        .wrapping_add(counter)
        .rotate_left(u32::from(rotation))
        ^ mask
}

fn derive_permutation(
    length: usize,
    label: &str,
    seed_material: &[u8],
    work: &CipherWork,
) -> Result<(Vec<usize>, Vec<usize>)> {
    if length <= 1 {
        let identity: Vec<usize> = (0..length).collect();
        return Ok((identity.clone(), identity));
    }
    let length_le = u64le(usize_to_u64(length)?);
    for attempt in 0..16usize {
        let attempt_le = u64le(usize_to_u64(attempt)?);
        let material = Zeroizing::new(pae(&[seed_material, &attempt_le, &length_le])?);
        let (mut permutation, mut inverse) = derive_fisher_yates_permutation(
            length,
            &format!("{label}:attempt:{attempt}"),
            &material,
            work,
        )?;
        if validate_permutation(&permutation, &inverse) {
            return Ok((permutation, inverse));
        }
        permutation.zeroize();
        inverse.zeroize();
    }
    Err(Error::Crypto("permutation generation failed"))
}

fn derive_fisher_yates_permutation(
    length: usize,
    label: &str,
    seed_material: &[u8],
    work: &CipherWork,
) -> Result<(Vec<usize>, Vec<usize>)> {
    if length <= 1 {
        let identity: Vec<usize> = (0..length).collect();
        return Ok((identity.clone(), identity));
    }
    let length_le = u64le(usize_to_u64(length)?);
    work.visit(8 * length)?;
    let seed = Zeroizing::new(work.kdf(
        32,
        &format!("{label}:seed"),
        &[seed_material, &length_le],
        None,
    )?);
    let mut stream = SlotsStream::new(&seed, Some(work))?;
    let mut permutation = Zeroizing::new((0..length).collect::<Vec<usize>>());
    for index in (1..length).rev() {
        let other = stream.next_below(index + 1)?;
        permutation.swap(index, other);
    }
    let mut inverse = Zeroizing::new(vec![0usize; length]);
    for (index, value) in permutation.iter().copied().enumerate() {
        inverse[value] = index;
    }
    Ok((
        std::mem::take(&mut *permutation),
        std::mem::take(&mut *inverse),
    ))
}

fn validate_permutation(permutation: &[usize], inverse: &[usize]) -> bool {
    let length = permutation.len();
    if length != inverse.len() {
        return false;
    }
    if length <= 1 {
        return true;
    }
    let mut seen = vec![false; length];
    let mut moved = 0usize;
    for (index, value) in permutation.iter().copied().enumerate() {
        if value >= length || seen[value] || inverse[value] != index {
            return false;
        }
        seen[value] = true;
        moved += usize::from(value != index);
    }
    let minimum_moved = length.min(2usize.max(length * 6 / 10));
    if moved < minimum_moved {
        return false;
    }
    let mut visited = vec![false; length];
    let mut cycle_count = 0usize;
    let mut longest_cycle = 0usize;
    for start in 0..length {
        if visited[start] {
            continue;
        }
        cycle_count += 1;
        let mut current = start;
        let mut cycle_length = 0usize;
        while !visited[current] {
            visited[current] = true;
            current = permutation[current];
            cycle_length += 1;
        }
        longest_cycle = longest_cycle.max(cycle_length);
    }
    let minimum_longest = length.min(4usize.max(length / 8));
    longest_cycle >= minimum_longest && cycle_count <= 3 * length / 4
}

fn derive_algebraic_sbox(
    label: &str,
    seed_material: &[u8],
    work: &CipherWork,
) -> Result<(Vec<u8>, Vec<u8>)> {
    work.visit(crate::algebraic_sbox::SETUP_VISITS)?;
    let material =
        Zeroizing::new(work.kdf(16, &format!("{label}:algebraic:v6"), &[seed_material], None)?);
    crate::algebraic_sbox::generate(&material)
}

struct SlotsStream<'a> {
    seed: Vec<u8>,
    counter: u128,
    buffer: Vec<u8>,
    position: usize,
    work: Option<&'a CipherWork>,
}

impl<'a> SlotsStream<'a> {
    fn new(seed_key: &[u8], work: Option<&'a CipherWork>) -> Result<Self> {
        Ok(Self {
            seed: match work {
                Some(work) => work.kdf(32, "slots:stream:seed", &[seed_key], None)?,
                None => xgen_kdf(32, "slots:stream:seed", &[seed_key], None)?,
            },
            counter: 0,
            buffer: Vec::new(),
            position: 0,
            work,
        })
    }

    fn refill(&mut self) -> Result<()> {
        let counter = u64::try_from(self.counter)
            .map_err(|_| Error::Limit("slot stream counter overflow"))?;
        self.buffer.zeroize();
        let counter_le = u64le(counter);
        let parts: &[&[u8]] = &[&self.seed, &counter_le];
        self.buffer = match self.work {
            Some(work) => work.kdf(32, "slots:stream:block", parts, None)?,
            None => xgen_kdf(32, "slots:stream:block", parts, None)?,
        };
        self.counter += 1;
        self.position = 0;
        Ok(())
    }

    fn next_byte(&mut self) -> Result<u8> {
        if self.position >= self.buffer.len() {
            self.refill()?;
        }
        let output = self.buffer[self.position];
        self.position += 1;
        Ok(output)
    }

    fn next_u64(&mut self) -> Result<u64> {
        let mut bytes = [0u8; 8];
        for byte in &mut bytes {
            *byte = self.next_byte()?;
        }
        Ok(u64::from_le_bytes(bytes))
    }

    fn next_below(&mut self, maximum_exclusive: usize) -> Result<usize> {
        if maximum_exclusive == 0 {
            return Err(Error::InvalidArgument("invalid random bound"));
        }
        let bound = maximum_exclusive as u128;
        let full = 1u128 << 64;
        let limit = full / bound * bound;
        for _ in 0..32 {
            let value = u128::from(self.next_u64()?);
            if value < limit {
                return usize::try_from(value % bound)
                    .map_err(|_| Error::Limit("random index overflow"));
            }
        }
        Err(Error::Limit("requested cipher work exceeds safety limit"))
    }
}

impl Drop for SlotsStream<'_> {
    fn drop(&mut self) {
        self.seed.zeroize();
        self.buffer.zeroize();
        self.counter = 0;
        self.position = 0;
    }
}

impl Drop for PreMessageLanes {
    fn drop(&mut self) {
        self.master_mask_key.zeroize();
        self.master_layout_key.zeroize();
        self.sub_mask_keys.zeroize();
        self.sub_layout_keys.zeroize();
    }
}

impl Drop for MessageLanes {
    fn drop(&mut self) {
        self.master_enc_key.zeroize();
        self.master_chain_key.zeroize();
        self.sub_enc_keys.zeroize();
        self.sub_auth_keys.zeroize();
        self.sub_chain_keys.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    #[test]
    fn rotate_shuffle_steps_match_shared_vectors() {
        let fixtures: serde_json::Value =
            serde_json::from_str(include_str!("../tests/vectors/transforms-suite-0309.json"))
                .unwrap();
        for f in fixtures["rotate"].as_array().unwrap() {
            let bytes = |name: &str| hex::decode(f[name].as_str().unwrap()).unwrap();
            let input = bytes("input");
            let mask = bytes("mask");
            let stream = bytes("keyStream");
            let output = step_rotate(true, &input, &mask, &stream, input.len()).unwrap();
            assert_eq!(output, bytes("output"));
            assert_eq!(
                step_rotate(false, &output, &mask, &stream, input.len()).unwrap(),
                input
            );
        }
        for f in fixtures["shuffle"].as_array().unwrap() {
            let bytes = |name: &str| hex::decode(f[name].as_str().unwrap()).unwrap();
            let input = bytes("input");
            let stream = bytes("keyStream");
            let work = CipherWork::default();
            let output = step_shuffle(true, &input, &stream, input.len(), &work).unwrap();
            assert_eq!(output, bytes("output"));
            assert_eq!(
                step_shuffle(false, &output, &stream, input.len(), &work).unwrap(),
                input
            );
        }
    }

    #[test]
    fn algebraic_sbox_and_feistel_match_shared_derived_vectors() {
        let fixtures: serde_json::Value =
            serde_json::from_str(include_str!("../tests/vectors/transforms-suite-0309.json"))
                .unwrap();
        for f in fixtures["sbox"].as_array().unwrap() {
            let bytes = |name: &str| hex::decode(f[name].as_str().unwrap()).unwrap();
            let (p, inv) = derive_algebraic_sbox(
                f["label"].as_str().unwrap(),
                &bytes("seedMaterial"),
                &CipherWork::default(),
            )
            .unwrap();
            assert_eq!(p, bytes("forward"));
            assert_eq!(inv, bytes("inverse"));
        }
        for f in fixtures["diffusion"].as_array().unwrap() {
            let bytes = |name: &str| hex::decode(f[name].as_str().unwrap()).unwrap();
            let input = bytes("input");
            let key = bytes("streamKey");
            let ks = bytes("keyStream");
            let work = CipherWork::default();
            let output = step_diffusion(true, &input, &key, &ks, input.len(), &work).unwrap();
            assert_eq!(output, bytes("output"));
            assert_eq!(
                step_diffusion(false, &output, &key, &ks, input.len(), &work).unwrap(),
                input
            );
            assert_eq!(
                crate::feistel_diffusion::apply(&input, &bytes("material"), false, &work).unwrap(),
                output
            );
        }
    }

    #[test]
    fn diagonal_steps_match_shared_vectors() {
        let fixtures: serde_json::Value =
            serde_json::from_str(include_str!("../tests/vectors/transforms-suite-0309.json"))
                .unwrap();
        for f in fixtures["diagonal"].as_array().unwrap() {
            let bytes = |name: &str| hex::decode(f[name].as_str().unwrap()).unwrap();
            let input = bytes("input");
            let stream = bytes("keyStream");
            let key = bytes("streamKey");
            let name = match f["name"].as_str().unwrap() {
                "diagonal-up-right" => AlgoName::DiagonalUpRight,
                "diagonal-up-left" => AlgoName::DiagonalUpLeft,
                _ => panic!("invalid fixture direction"),
            };
            let work = CipherWork::default();
            let output = step_diagonal(true, &input, &stream, &key, name, &work).unwrap();
            assert_eq!(output, bytes("output"));
            assert_eq!(
                step_diagonal(false, &output, &stream, &key, name, &work).unwrap(),
                input
            );
            let right = subtle::Choice::from(u8::from(name == AlgoName::DiagonalUpRight));
            assert_eq!(
                diagonal_shift::apply(&input, &bytes("material"), right, false, &work).unwrap(),
                output
            );
        }
    }

    #[test]
    fn variable_rounds_cover_families_without_equal_neighbors_including_boundaries() {
        let master = vec![1u8; 32];
        for subkeys in [vec![], vec![vec![2u8; 32]]] {
            let refs: Vec<&[u8]> = subkeys.iter().map(Vec::as_slice).collect();
            let mut cipher = GenCypher::new(&master, &refs, SymmetricOptions::default()).unwrap();
            for width in [128, 256, 512, 1024, 2048, 4096] {
                cipher.size_cypher = width;
                let schedule = cipher
                    .schedule_algorithms(
                        MIN_ROUNDS + width.ilog2() as usize % 4,
                        &master,
                        &subkeys,
                        64,
                        &[3u8; 32],
                        &[4u8; 32],
                        &[5u8; 32],
                        &[],
                        &CipherWork::default(),
                    )
                    .unwrap();
                let mut names = Vec::new();
                for round in &schedule.per_round {
                    for steps in std::iter::once(&round.base).chain(round.per_subkey.iter()) {
                        assert!((7..=13).contains(&steps.len()));
                        assert!((MIN_ROUNDS..=MAX_ROUNDS).contains(&schedule.rounds));
                        assert!(
                            steps.windows(2).any(|p| p[0].name == AlgoName::Substitute
                                && p[1].name == AlgoName::Rotate)
                        );
                        for family in AlgoName::ALL {
                            let count = steps.iter().filter(|s| s.name == family).count();
                            assert!(count <= 2);
                            if steps.len() >= 9
                                || matches!(
                                    family,
                                    AlgoName::Rotate
                                        | AlgoName::Substitute
                                        | AlgoName::Xor
                                        | AlgoName::Addition
                                        | AlgoName::Diffusion
                                )
                            {
                                assert!(count >= 1);
                            }
                        }
                        for (i, step) in steps.iter().enumerate() {
                            names.push(step.name);
                            assert!(step.label.ends_with(&format!(":i{i}")));
                            if !matches!(
                                step.name,
                                AlgoName::DiagonalUpRight | AlgoName::DiagonalUpLeft
                            ) {
                                continue;
                            }
                            assert!(matches!(
                                steps[i + 1].name,
                                AlgoName::Rotate | AlgoName::Substitute | AlgoName::Diffusion
                            ));
                            assert_eq!(step.prepared.rotate_mask.len(), 0);
                            assert_eq!(step.prepared.add_mask.len(), 0);
                            assert_eq!(step.prepared.xor_mask.len(), 0);
                            assert_eq!(step.prepared.blind_mask.len(), 0);
                            assert_eq!(step.prepared.permutation_key.len(), 0);
                            assert_eq!(step.prepared.permutation.len(), 0);
                        }
                    }
                }
                for pair in schedule.per_round.windows(2) {
                    for lane in 0..=subkeys.len() {
                        let first = if lane == 0 {
                            &pair[0].base
                        } else {
                            &pair[0].per_subkey[lane - 1]
                        };
                        let second = if lane == 0 {
                            &pair[1].base
                        } else {
                            &pair[1].per_subkey[lane - 1]
                        };
                        for family in AlgoName::ALL {
                            assert!(first.iter().chain(second).any(|s| s.name == family));
                        }
                    }
                }
                assert_ne!(names.first(), names.last());
                for pair in names.windows(2) {
                    assert_ne!(pair[0], pair[1]);
                }
                names.reverse();
                for pair in names.windows(2) {
                    assert_ne!(pair[0], pair[1]);
                }
            }
        }
    }

    #[test]
    fn suite_0309_rejects_previous_suite_messages() {
        for source in [
            include_str!("../tests/vectors/symmetric-suite-0302.json"),
            include_str!("../tests/vectors/symmetric-suite-0303.json"),
            include_str!("../tests/vectors/symmetric-suite-0304.json"),
            include_str!("../tests/vectors/symmetric-suite-0305.json"),
            include_str!("../tests/vectors/symmetric-suite-0306.json"),
            include_str!("../tests/vectors/symmetric-suite-0307.json"),
            include_str!("../tests/vectors/symmetric-suite-0308.json"),
        ] {
            let fixtures: serde_json::Value = serde_json::from_str(source).unwrap();
            for f in fixtures["cases"].as_array().unwrap() {
                let bytes = |name: &str| f[name].as_str().map(|s| hex::decode(s).unwrap());
                let master = bytes("master").unwrap();
                let subkeys: Vec<Vec<u8>> = f["subkeys"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| hex::decode(v.as_str().unwrap()).unwrap())
                    .collect();
                let refs: Vec<&[u8]> = subkeys.iter().map(Vec::as_slice).collect();
                let salt = bytes("salt");
                let pepper = bytes("pepper");
                let static_aad = bytes("aadStatic");
                let aad = bytes("aad");
                let cipher = GenCypher::new(
                    &master,
                    &refs,
                    SymmetricOptions {
                        salt: salt.as_deref(),
                        pepper: pepper.as_deref(),
                        aad_static: static_aad.as_deref(),
                    },
                )
                .unwrap();
                let input = STANDARD.decode(f["envelope"].as_str().unwrap()).unwrap();
                assert!(matches!(
                    cipher.decode(&input, aad.as_deref()),
                    Err(Error::Authentication)
                ));
            }
        }
    }

    #[test]
    fn frozen_v3_vectors_match_javascript() {
        let fixtures: serde_json::Value =
            serde_json::from_str(include_str!("../tests/vectors/symmetric-suite-0309.json"))
                .unwrap();
        let previous: serde_json::Value =
            serde_json::from_str(include_str!("../tests/vectors/symmetric-v3.json")).unwrap();
        for fixture in fixtures["cases"].as_array().unwrap() {
            let bytes = |name: &str| {
                fixture[name]
                    .as_str()
                    .map(|value| hex::decode(value).unwrap())
            };
            let master = bytes("master").unwrap();
            let subkeys: Vec<Vec<u8>> = fixture["subkeys"]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| hex::decode(value.as_str().unwrap()).unwrap())
                .collect();
            let subkey_refs: Vec<&[u8]> = subkeys.iter().map(Vec::as_slice).collect();
            let salt = bytes("salt");
            let pepper = bytes("pepper");
            let aad_static = bytes("aadStatic");
            let aad = bytes("aad");
            let plaintext = bytes("plaintext").unwrap();
            let cipher = GenCypher::new(
                &master,
                &subkey_refs,
                SymmetricOptions {
                    salt: salt.as_deref(),
                    pepper: pepper.as_deref(),
                    aad_static: aad_static.as_deref(),
                },
            )
            .unwrap();
            let mut state = u32::try_from(fixture["randomSeed"].as_u64().unwrap()).unwrap();
            let encoded = cipher
                .encode_with_random(&plaintext, aad.as_deref(), |length| {
                    let mut output = vec![0u8; length];
                    let mut word = 0u32;
                    for (i, byte) in output.iter_mut().enumerate() {
                        if i % 4 == 0 {
                            state ^= state << 13;
                            state ^= state >> 17;
                            state ^= state << 5;
                            word = state;
                        }
                        *byte = word.to_le_bytes()[i & 3];
                    }
                    Ok(output)
                })
                .unwrap();
            let expected = STANDARD
                .decode(fixture["envelope"].as_str().unwrap())
                .unwrap();
            assert_eq!(encoded, expected, "{}", fixture["id"]);
            assert_eq!(cipher.decode(&expected, aad.as_deref()).unwrap(), plaintext);
            let old = previous["cases"]
                .as_array()
                .unwrap()
                .iter()
                .find(|case| case["id"] == fixture["id"])
                .unwrap();
            let old_envelope = STANDARD.decode(old["envelope"].as_str().unwrap()).unwrap();
            assert!(cipher.decode(&old_envelope, aad.as_deref()).is_err());
        }
    }

    #[test]
    fn round_roots_match_shared_vectors_and_reject_invalid_contexts() {
        let fixtures: serde_json::Value =
            serde_json::from_str(include_str!("../tests/vectors/transforms-suite-0309.json"))
                .unwrap();
        let mut seen = std::collections::BTreeSet::new();
        for f in fixtures["roundRoots"].as_array().unwrap() {
            let key = hex::decode(f["laneKey"].as_str().unwrap()).unwrap();
            let context = hex::decode(f["context"].as_str().unwrap()).unwrap();
            let integer = |name: &str| usize::try_from(f[name].as_u64().unwrap()).unwrap();
            let root = derive_round_root(
                &key,
                &context,
                integer("round"),
                integer("lane"),
                integer("laneCount"),
                integer("rounds"),
                &CipherWork::default(),
            )
            .unwrap();
            assert_eq!(hex::encode(&root), f["root"].as_str().unwrap());
            assert!(seen.insert(root));
        }
        assert_eq!(seen.len(), 90);
        assert!(
            derive_round_root(
                &[1; 64],
                b"context",
                MAX_ROUNDS,
                0,
                1,
                MAX_ROUNDS,
                &CipherWork::default()
            )
            .is_err()
        );
        assert!(
            derive_round_root(
                &[1; 64],
                b"context",
                0,
                1,
                1,
                MIN_ROUNDS,
                &CipherWork::default()
            )
            .is_err()
        );
    }

    #[test]
    fn variable_round_capacity_profiles_roundtrip_with_unchanged_limits() {
        for (key_bytes, total_keys, length) in [(32, 1, 16384), (64, 3, 4096), (64, 9, 1024)] {
            let keys: Vec<Vec<u8>> = (0..total_keys)
                .map(|i| {
                    (0..key_bytes)
                        .map(|j| u8::try_from((i * 19 + j * 7) % 255 + 1).unwrap())
                        .collect()
                })
                .collect();
            let refs: Vec<&[u8]> = keys[1..].iter().map(Vec::as_slice).collect();
            let cipher = GenCypher::new(&keys[0], &refs, SymmetricOptions::default()).unwrap();
            let plain = vec![0x61; length];
            let encrypted = cipher.encode(&plain, None).unwrap();
            assert_eq!(cipher.decode(&encrypted, None).unwrap(), plain);
        }
    }

    #[test]
    fn rejects_excessive_work_before_randomness_or_framing() {
        let cipher = GenCypher::new(&test_key(1, 32), &[], SymmetricOptions::default()).unwrap();
        assert!(matches!(
            cipher.encode_with_random(&vec![0u8; 200 * 1024], None, |_| panic!(
                "randomness must not be consumed"
            )),
            Err(Error::Limit(_))
        ));
        assert!(matches!(
            cipher.encode_with_random(b"small", Some(&vec![0u8; MAX_AAD_LEN + 1]), |_| panic!(
                "randomness must not be consumed"
            )),
            Err(Error::Limit(_))
        ));
        assert!(enforce_pipeline_work_budget(64 * 1024 + 4096, 128, 0).is_ok());
        assert!(enforce_pipeline_work_budget(4 * 1024 + 256, 128, 0).is_ok());
        assert!(enforce_pipeline_work_budget(2 * 1024 + 256, 512, 2).is_ok());
        assert!(enforce_pipeline_work_budget(16 * 1024 + 1024, 512, 2).is_ok());
    }

    fn test_key(start: u8, length: usize) -> Vec<u8> {
        (0..length)
            .map(|index| start.wrapping_add(index.to_le_bytes()[0]))
            .collect()
    }

    #[test]
    fn local_roundtrip_across_boundaries() {
        let master = test_key(1, 64);
        let subkey = test_key(101, 32);
        let cipher = GenCypher::new(&master, &[&subkey], SymmetricOptions::default()).unwrap();
        for length in [0usize, 1, 63, 64, 65, 127, 128, 129, 1024] {
            let plaintext: Vec<u8> = (0..length).map(|index| index.to_le_bytes()[0]).collect();
            let encrypted = cipher.encode(&plaintext, Some(b"test-aad")).unwrap();
            let decrypted = cipher.decode(&encrypted, Some(b"test-aad")).unwrap();
            assert_eq!(decrypted, plaintext, "length={length}");
        }
    }

    #[test]
    fn rejects_tampering_and_wrong_aad() {
        let master = test_key(7, 32);
        let cipher = GenCypher::new(&master, &[], SymmetricOptions::default()).unwrap();
        let mut encrypted = cipher.encode(b"authenticated", Some(b"one")).unwrap();
        let last = encrypted.len() - 1;
        encrypted[last] ^= 1;
        assert!(matches!(
            cipher.decode(&encrypted, Some(b"one")),
            Err(Error::Authentication)
        ));
        let encrypted = cipher.encode(b"authenticated", Some(b"one")).unwrap();
        assert!(matches!(
            cipher.decode(&encrypted, Some(b"two")),
            Err(Error::Authentication)
        ));
    }
}
