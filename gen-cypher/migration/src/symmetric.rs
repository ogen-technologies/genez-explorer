use std::{
    collections::{BTreeSet, HashMap},
    fmt,
};

use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

use crate::primitives::{MAX_INPUT_LEN, pae, u16le, u64le, xgen_kdf};
use crate::work::{CipherWork, MAX_KDF_CALLS, estimate_kdf_calls};
use crate::{Error, Result, SUITE_ID, VERSION};

const MAX_AAD_LEN: usize = 64 * 1024;
const MAX_PEPPER_LEN: usize = 64 * 1024;
const DIGEST_LEN: usize = 64;
const KEY_COMMIT_LEN: usize = 64;
const HEADER_COMMIT_LEN: usize = 64;
const SUBKEY_TAG_LEN: usize = 64;
const LANE_KEY_LEN: usize = 64;
const MAX_SCHEDULE_ESTIMATE: usize = 96 * 1024 * 1024;
const BASE_STEPS_PER_ROUND: usize = 10;
const SUBKEY_STEPS_PER_ROUND: usize = 10;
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AlgoName {
    Rotate,
    Substitute,
    Xor,
    Permute,
    Addition,
    Diffusion,
    Shuffle,
}

impl AlgoName {
    const ALL: [Self; 7] = [
        Self::Rotate,
        Self::Substitute,
        Self::Xor,
        Self::Permute,
        Self::Addition,
        Self::Diffusion,
        Self::Shuffle,
    ];

    const fn as_str(self) -> &'static str {
        match self {
            Self::Rotate => "rotate",
            Self::Substitute => "substitute",
            Self::Xor => "xor",
            Self::Permute => "permute",
            Self::Addition => "addition",
            Self::Diffusion => "diffusion",
            Self::Shuffle => "shuffle",
        }
    }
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
/// The binary output is wire-compatible with suite `0x0301`. String codecs are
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
    rounds_no_data: usize,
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
        let rounds_no_data = schedule_rounds_for_width(size_cypher)?;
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
            rounds_no_data,
            params_subkeys_digest,
            aad_static_commit,
        })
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
        let aad_digest = Zeroizing::new(self.aad_digest(aad)?);
        let params_block = Zeroizing::new(self.params_block(
            self.rounds_no_data,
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
            )?;
            let salt_mask = multi_lane_kdf(
                SALT_LEN,
                "salt:mask:3",
                &[parsed.layout_nonce, &key_commit, &session_pepper],
                &mask_lane_keys,
            )?;
            (xor_with_mask(&extracted, &salt_mask)?, rest)
        };

        let message_salt = Zeroizing::new(message_salt);
        let (extracted_iv, ciphertext) = extract_dispersed_chunked(
            &body_without_salt,
            IV_LEN,
            "IV",
            &[parsed.layout_nonce, &key_commit, &session_pepper],
            &layout_lane_keys,
        )?;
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
) -> Result<Vec<u8>> {
    if output_len == 0 || lane_keys.is_empty() {
        return Err(Error::InvalidArgument("invalid multi-lane KDF request"));
    }
    let mut output = vec![0u8; output_len];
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
        let lane_output = xgen_kdf(
            output_len,
            &format!("{label}:lane:{index}"),
            &lane_parts,
            Some(lane_key),
        )?;
        for (destination, source) in output.iter_mut().zip(lane_output) {
            *destination ^= source;
        }
    }
    Ok(output)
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

fn usize_to_u64(value: usize) -> Result<u64> {
    u64::try_from(value).map_err(|_| Error::Limit("integer conversion overflow"))
}

fn schedule_rounds_for_width(width: usize) -> Result<usize> {
    if !valid_cypher_width(width) {
        return Err(Error::InvalidArgument("invalid cipher width"));
    }
    Ok(match width {
        128 | 256 => 10,
        512 => 11,
        1024 => 12,
        2048 => 13,
        4096 => 14,
        _ => unreachable!(),
    })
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
        .checked_mul(BASE_STEPS_PER_ROUND + subkey_count * SUBKEY_STEPS_PER_ROUND)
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
    let rounds = schedule_rounds_for_width(width)?;
    let steps = (BASE_STEPS_PER_ROUND + subkey_count * SUBKEY_STEPS_PER_ROUND) as u64;
    let work = usize_to_u64(data_length)?
        .checked_mul(usize_to_u64(rounds)?)
        .and_then(|value| value.checked_mul(steps))
        .ok_or(Error::Limit("pipeline work overflow"))?;
    if work > MAX_PIPELINE_TRANSFORM_BYTES {
        return Err(Error::Limit("requested cipher work exceeds safety limit"));
    }
    if estimate_kdf_calls(data_length, width, subkey_count, rounds) > MAX_KDF_CALLS {
        return Err(Error::Limit("requested cipher work exceeds safety limit"));
    }
    Ok(())
}

// Scheduling, block transforms, and dispersed layout are implemented below.

impl GenCypher {
    #[allow(clippy::too_many_arguments)]
    fn schedule_algorithms(
        &self,
        master_key: &[u8],
        subkeys: &[Vec<u8>],
        data_length: usize,
        layout_nonce: &[u8],
        iv: &[u8],
        salt: &[u8],
        pepper: &[u8],
        work: &CipherWork,
    ) -> Result<FullSchedule> {
        if !valid_cypher_width(self.size_cypher)
            || data_length == 0
            || !matches!(master_key.len(), 32 | 64)
            || subkeys.len() != self.subkeys.len()
            || subkeys.iter().any(|key| !matches!(key.len(), 32 | 64))
        {
            return Err(Error::InvalidArgument("invalid schedule configuration"));
        }
        let work_len = self.size_cypher.min(data_length.max(1));
        let rounds = schedule_rounds_for_width(self.size_cypher)?;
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
            &configured_len,
            &work_len_le,
            &data_len,
            &sub_count,
            layout_nonce,
            iv,
            salt,
            pepper,
        ])?);
        let base_vector = Zeroizing::new(work.kdf(
            LANE_KEY_LEN,
            "sched:base:root:3",
            &[&schedule_context],
            Some(master_key),
        )?);
        let base_binding = Zeroizing::new(work.kdf(
            LANE_KEY_LEN,
            "sched:base:binding:3",
            &[&schedule_context],
            Some(&base_vector),
        )?);
        let mut sub_vectors = Zeroizing::new(Vec::with_capacity(subkeys.len()));
        for (index, key) in subkeys.iter().enumerate() {
            let index_le = u64le(usize_to_u64(index)?);
            sub_vectors.push(work.kdf(
                LANE_KEY_LEN,
                &format!("sched:sub:{index}:root:3"),
                &[&schedule_context, &base_binding, &index_le, &sub_count],
                Some(key),
            )?);
        }

        let mut per_round = Vec::with_capacity(rounds);
        for round_index in 0..rounds {
            let base = self.sequence_for_lane(
                round_index,
                BASE_STEPS_PER_ROUND,
                "base",
                &base_vector,
                None,
                work_len,
                &schedule_context,
                work,
            )?;
            let mut per_subkey = Vec::with_capacity(sub_vectors.len());
            for (subkey_index, lane_key) in sub_vectors.iter().enumerate() {
                per_subkey.push(self.sequence_for_lane(
                    round_index,
                    SUBKEY_STEPS_PER_ROUND,
                    &format!("sk{subkey_index}"),
                    lane_key,
                    Some(subkey_index),
                    work_len,
                    &schedule_context,
                    work,
                )?);
            }
            per_round.push(RoundSchedule { base, per_subkey });
        }
        Ok(FullSchedule { rounds, per_round })
    }

    #[allow(clippy::too_many_arguments)]
    fn sequence_for_lane(
        &self,
        round_index: usize,
        target_count: usize,
        tag: &str,
        lane_key: &[u8],
        for_subkey: Option<usize>,
        work_len: usize,
        schedule_context: &[u8],
        work: &CipherWork,
    ) -> Result<Vec<Step>> {
        if target_count < AlgoName::ALL.len() {
            return Err(Error::InvalidArgument("invalid fixed lane step count"));
        }
        let round_tag = u64le(usize_to_u64(round_index)?);
        let seed = Zeroizing::new(work.kdf(
            32,
            &format!("sched:sequence:{tag}:r{round_index}:3"),
            &[schedule_context, &round_tag, tag.as_bytes()],
            Some(lane_key),
        )?);
        let mut stream = SlotsStream::new(&seed, Some(work))?;
        let mut names = AlgoName::ALL.to_vec();
        while names.len() < target_count {
            let index = stream.next_below(AlgoName::ALL.len())?;
            names.push(AlgoName::ALL[index]);
        }
        for index in (1..names.len()).rev() {
            let other = stream.next_below(index + 1)?;
            names.swap(index, other);
        }
        let mut output = Vec::with_capacity(names.len());
        for (index, name) in names.into_iter().enumerate() {
            let label = if let Some(subkey_index) = for_subkey {
                format!(
                    "fixed:{}:r{round_index}:sk{subkey_index}:i{index}",
                    name.as_str()
                )
            } else {
                format!("fixed:{}:r{round_index}:base:i{index}", name.as_str())
            };
            output.push(self.prepare_step(
                round_index,
                name,
                label,
                for_subkey,
                index,
                tag,
                lane_key,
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
        let (permutation, inverse) = derive_permutation(
            work_len,
            &format!("prep:perm:r{round_index}:i{step_index}:{tag}"),
            &step_material,
            work,
        )?;
        prepared.permutation = permutation;
        prepared.inverse = inverse;
        if name == AlgoName::Substitute {
            let (forward, inverse) = derive_sbox_with_validation(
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
        AlgoName::Rotate => Ok(step_rotate(
            encrypt,
            block,
            &step.prepared.rotate_mask,
            key_stream,
            length,
        )),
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
        AlgoName::Diffusion => Ok(step_diffusion(
            encrypt,
            block,
            &step.prepared.blind_mask,
            key_stream,
            length,
        )),
        AlgoName::Shuffle => step_shuffle(encrypt, block, key_stream, length, work),
    }
}

fn step_rotate(
    encrypt: bool,
    block: &[u8],
    rotate_mask: &[u8],
    key_stream: &[u8],
    length: usize,
) -> Vec<u8> {
    (0..length)
        .map(|index| {
            let rotation = (rotate_mask[index % rotate_mask.len()] ^ (key_stream[index] & 7)) & 7;
            if encrypt {
                block[index].rotate_left(u32::from(rotation))
            } else {
                block[index].rotate_right(u32::from(rotation))
            }
        })
        .collect()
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
    blind_mask: &[u8],
    key_stream: &[u8],
    length: usize,
) -> Vec<u8> {
    let mut output = vec![0u8; length];
    if encrypt {
        let mut previous = 0u8;
        for index in 0..length {
            let mask_material = blind_mask[index % blind_mask.len()] ^ key_stream[index];
            let rotation = mask_material
                .wrapping_add(previous)
                .wrapping_add(index.to_le_bytes()[0])
                & 7;
            let mask = mask_material
                .wrapping_add(previous)
                .rotate_left(u32::from(mask_material >> 5));
            let mixed = block[index]
                .wrapping_add(mask_material)
                .wrapping_add(previous)
                .rotate_left(u32::from(rotation));
            let result = mixed ^ mask;
            output[index] = result;
            previous = result;
        }
    } else {
        let mut previous_ciphertext = 0u8;
        for index in 0..length {
            let mask_material = blind_mask[index % blind_mask.len()] ^ key_stream[index];
            let rotation = mask_material
                .wrapping_add(previous_ciphertext)
                .wrapping_add(index.to_le_bytes()[0])
                & 7;
            let mask = mask_material
                .wrapping_add(previous_ciphertext)
                .rotate_left(u32::from(mask_material >> 5));
            let mixed = block[index] ^ mask;
            output[index] = mixed
                .rotate_right(u32::from(rotation))
                .wrapping_sub(mask_material)
                .wrapping_sub(previous_ciphertext);
            previous_ciphertext = block[index];
        }
    }
    output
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
    let seed_material = Zeroizing::new(pae(&[key_stream, &length_le])?);
    let (permutation, inverse) =
        derive_fisher_yates_permutation(length, "shuffle:fisher-yates:3", &seed_material, work)?;
    let permutation = Zeroizing::new(permutation);
    let inverse = Zeroizing::new(inverse);
    let indexes = if encrypt { &permutation } else { &inverse };
    Ok(indexes.iter().map(|index| block[*index]).collect())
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

fn derive_sbox_with_validation(
    label: &str,
    seed_material: &[u8],
    work: &CipherWork,
) -> Result<(Vec<u8>, Vec<u8>)> {
    for attempt in 0..32usize {
        let attempt_le = u64le(usize_to_u64(attempt)?);
        let material = Zeroizing::new(pae(&[seed_material, &attempt_le, b"SBOX"])?);
        work.visit(256 * 256 + 1024)?;
        let (permutation, inverse) = derive_fisher_yates_permutation(
            256,
            &format!("{label}:attempt:{attempt}"),
            &material,
            work,
        )?;
        let permutation = Zeroizing::new(permutation);
        let inverse = Zeroizing::new(inverse);
        let mut forward = Zeroizing::new(
            permutation
                .iter()
                .copied()
                .map(|value| u8::try_from(value).expect("S-box indexes are below 256"))
                .collect::<Vec<u8>>(),
        );
        let mut inverse = Zeroizing::new(
            inverse
                .iter()
                .copied()
                .map(|value| u8::try_from(value).expect("S-box indexes are below 256"))
                .collect::<Vec<u8>>(),
        );
        if !sbox_is_degenerate(&forward, &inverse) {
            return Ok((std::mem::take(&mut *forward), std::mem::take(&mut *inverse)));
        }
    }
    Err(Error::Crypto("S-box generation failed"))
}

fn sbox_is_degenerate(forward: &[u8], inverse: &[u8]) -> bool {
    if forward.len() != 256 || inverse.len() != 256 {
        return true;
    }
    let mut fixed = 0usize;
    let mut involutions = 0usize;
    let mut seen = [false; 256];
    for index in 0..256usize {
        let output = usize::from(forward[index]);
        if seen[output] || usize::from(inverse[output]) != index {
            return true;
        }
        seen[output] = true;
        fixed += usize::from(output == index);
        involutions += usize::from(usize::from(forward[output]) == index);
    }
    if fixed > 2 || involutions > 48 {
        return true;
    }
    let mut second_derivative_zeroes = 0usize;
    for test in 0..32usize {
        let mut left = (test * 29 + 1) & 0xff;
        let mut right = (test * 53 + 7) & 0xff;
        if left == 0 {
            left = 1;
        }
        if right == 0 {
            right = 3;
        }
        if left == right {
            right ^= 0x5b;
        }
        let x = (test * 97 + 13) & 0xff;
        if forward[x] ^ forward[x ^ left] ^ forward[x ^ right] ^ forward[x ^ left ^ right] == 0 {
            second_derivative_zeroes += 1;
        }
    }
    if second_derivative_zeroes >= 30 {
        return true;
    }
    for delta in 1..256usize {
        let mut frequencies = [0u16; 256];
        let mut maximum = 0u16;
        for x in 0..256usize {
            let output = usize::from(forward[x] ^ forward[x ^ delta]);
            frequencies[output] += 1;
            maximum = maximum.max(frequencies[output]);
        }
        if maximum > 16 {
            return true;
        }
    }
    let mut visited = [false; 256];
    let mut longest_cycle = 0usize;
    for start in 0..256usize {
        if visited[start] {
            continue;
        }
        let mut current = start;
        let mut length = 0usize;
        while !visited[current] {
            visited[current] = true;
            current = usize::from(forward[current]);
            length += 1;
        }
        longest_cycle = longest_cycle.max(length);
    }
    longest_cycle < 16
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

fn slot_seed(label: &str, materials: &[&[u8]], lane_keys: &[&[u8]]) -> Result<Vec<u8>> {
    multi_lane_kdf(32, &format!("slots:{label}"), materials, lane_keys)
}

fn chunk_plan(total_length: usize, seed: &[u8]) -> Result<Vec<usize>> {
    if total_length == 0 {
        return Ok(Vec::new());
    }
    let mut stream = SlotsStream::new(seed, None)?;
    let mut output = Vec::new();
    let mut left = total_length;
    while left != 0 {
        let span = 1 + stream.next_below(32)?;
        let take = span.min(left);
        output.push(take);
        left -= take;
    }
    Ok(output)
}

fn choose_anchors(payload_length: usize, chunk_count: usize, seed: &[u8]) -> Result<Vec<usize>> {
    if chunk_count == 0 {
        return Ok(Vec::new());
    }
    let total_slots = payload_length
        .checked_add(chunk_count)
        .ok_or(Error::Limit("layout slot count overflow"))?;
    if chunk_count > total_slots {
        return Err(Error::InvalidArgument("chunk count exceeds layout slots"));
    }
    let mut stream = SlotsStream::new(seed, None)?;
    let mut selected = BTreeSet::new();
    for position in total_slots - chunk_count..total_slots {
        let candidate = stream.next_below(position + 1)?;
        if selected.contains(&candidate) {
            selected.insert(position);
        } else {
            selected.insert(candidate);
        }
    }
    Ok(selected.into_iter().collect())
}

fn layout_plan(
    payload_length: usize,
    total_bytes: usize,
    label: &str,
    materials: &[&[u8]],
    lane_keys: &[&[u8]],
) -> Result<(Vec<usize>, Vec<usize>)> {
    let total_bytes_le = u64le(usize_to_u64(total_bytes)?);
    let mut plan_materials = materials.to_vec();
    plan_materials.push(&total_bytes_le);
    let plan_seed = slot_seed(&format!("{label}:chunk-plan"), &plan_materials, lane_keys)?;
    let plan = chunk_plan(total_bytes, &plan_seed)?;
    let plan_length_le = u64le(usize_to_u64(plan.len())?);
    let mut anchor_materials = materials.to_vec();
    anchor_materials.push(&total_bytes_le);
    anchor_materials.push(&plan_length_le);
    let anchor_seed = slot_seed(&format!("{label}:anchors"), &anchor_materials, lane_keys)?;
    let anchors = choose_anchors(payload_length, plan.len(), &anchor_seed)?;
    if anchors.len() != plan.len() || plan.iter().sum::<usize>() != total_bytes {
        return Err(Error::Crypto("invalid dispersed layout plan"));
    }
    let total_slots = payload_length
        .checked_add(plan.len())
        .ok_or(Error::Limit("layout slot count overflow"))?;
    for (index, anchor) in anchors.iter().copied().enumerate() {
        if anchor >= total_slots || (index != 0 && anchor <= anchors[index - 1]) {
            return Err(Error::Crypto("invalid dispersed layout anchors"));
        }
    }
    Ok((plan, anchors))
}

fn extract_dispersed_chunked(
    payload: &[u8],
    total_bytes: usize,
    label: &str,
    materials: &[&[u8]],
    lane_keys: &[&[u8]],
) -> Result<(Vec<u8>, Vec<u8>)> {
    if total_bytes == 0 {
        return Ok((Vec::new(), payload.to_vec()));
    }
    let rest_length = payload
        .len()
        .checked_sub(total_bytes)
        .ok_or(Error::Authentication)?;
    let (plan, anchors) = layout_plan(rest_length, total_bytes, label, materials, lane_keys)?;
    let total_slots = rest_length + plan.len();
    let mut extracted = Vec::with_capacity(total_bytes);
    let mut rest = Vec::with_capacity(rest_length);
    let mut anchor_index = 0usize;
    let mut position = 0usize;
    for slot in 0..total_slots {
        if anchor_index < anchors.len() && slot == anchors[anchor_index] {
            let size = plan[anchor_index];
            let end = position
                .checked_add(size)
                .filter(|end| *end <= payload.len())
                .ok_or(Error::Authentication)?;
            extracted.extend_from_slice(&payload[position..end]);
            position = end;
            anchor_index += 1;
        } else {
            rest.push(*payload.get(position).ok_or(Error::Authentication)?);
            position += 1;
        }
    }
    if extracted.len() != total_bytes || rest.len() != rest_length || position != payload.len() {
        return Err(Error::Authentication);
    }
    Ok((extracted, rest))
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
