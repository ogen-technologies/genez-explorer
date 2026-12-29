use sha3::{
    CShake256, CShake256Core,
    digest::{ExtendableOutput, Update, XofReader},
};
use sha3_utils::{bytepad, encode_string, right_encode_bytes};
use std::sync::LazyLock;
use zeroize::Zeroize;

use crate::{Error, Result, SUITE_ID, VERSION};

pub(crate) const MAX_INPUT_LEN: usize = 16 * 1024 * 1024;
pub(crate) const KDF_DOMAIN: &[u8] = b"xgen:v3:kdf:kmac256";
const KDF_PUBLIC_KEY: &[u8] = b"xgen:v3:kdf:kmac256:public-key";
const KDF_NAME: &[u8] = b"xgen";
const KDF_VERSION: &[u8] = b"v3";

// Only the public function name and customization are absorbed here. Each
// call owns a deep clone before absorbing its key or message; no secret state
// is cached, shared between operations, or retained in this static value.
static KMAC_PUBLIC_PREFIX: LazyLock<CShake256> = LazyLock::new(|| {
    CShake256::from_core(CShake256Core::new_with_function_name(b"KMAC", KDF_DOMAIN))
});

pub(crate) fn u16le(value: u16) -> [u8; 2] {
    value.to_le_bytes()
}

pub(crate) fn u64le(value: u64) -> [u8; 8] {
    value.to_le_bytes()
}

pub(crate) fn pae(parts: &[&[u8]]) -> Result<Vec<u8>> {
    let mut total = 8usize;
    for part in parts {
        total = total
            .checked_add(8)
            .and_then(|n| n.checked_add(part.len()))
            .ok_or(Error::Limit("PAE length overflow"))?;
        if total > MAX_INPUT_LEN {
            return Err(Error::Limit("PAE exceeds maximum input length"));
        }
    }

    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&u64le(
        u64::try_from(parts.len()).map_err(|_| Error::Limit("too many PAE parts"))?,
    ));
    for part in parts {
        out.extend_from_slice(&u64le(
            u64::try_from(part.len()).map_err(|_| Error::Limit("PAE part too large"))?,
        ));
        out.extend_from_slice(part);
    }
    Ok(out)
}

pub(crate) fn xgen_kdf(
    output_len: usize,
    label: &str,
    parts: &[&[u8]],
    key: Option<&[u8]>,
) -> Result<Vec<u8>> {
    if output_len == 0 || output_len > MAX_INPUT_LEN {
        return Err(Error::InvalidArgument("invalid KDF output length"));
    }
    if label.is_empty() {
        return Err(Error::InvalidArgument("empty KDF label"));
    }
    if let Some(key) = key
        && !matches!(key.len(), 32 | 64)
    {
        return Err(Error::InvalidArgument("KDF keys must be 32 or 64 bytes"));
    }

    let output_len_le =
        u64le(u64::try_from(output_len).map_err(|_| Error::Limit("KDF output length overflow"))?);
    let flags_le = u64le(u64::from(key.is_some()));
    let suite_le = u16le(SUITE_ID);
    let version = [VERSION];
    let mut framed_parts = Vec::with_capacity(8 + parts.len());
    framed_parts.extend_from_slice(&[
        KDF_NAME,
        KDF_VERSION,
        KDF_DOMAIN,
        &suite_le,
        &version,
        label.as_bytes(),
        &output_len_le,
        &flags_le,
    ]);
    framed_parts.extend_from_slice(parts);
    let mut input = pae(&framed_parts)?;

    let kmac_key = key.unwrap_or(KDF_PUBLIC_KEY);
    let mut kmac = (*KMAC_PUBLIC_PREFIX).clone();
    for item in bytepad::<136, _>([encode_string(kmac_key)]) {
        kmac.update(item.as_bytes());
    }
    kmac.update(&input);
    kmac.update(right_encode_bytes(output_len).as_bytes());
    let mut out = vec![0u8; output_len];
    kmac.finalize_xof().read(&mut out);
    input.zeroize();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kmac_prefix_clones_are_independent_across_keys_messages_and_threads() {
        std::thread::scope(|scope| {
            for value in 0..8u8 {
                scope.spawn(move || {
                    let key = [value; 64];
                    for length in [0, 1, 135, 136, 137, 272, 4096] {
                        let message = vec![value; length];
                        let fresh = CShake256::from_core(CShake256Core::new_with_function_name(
                            b"KMAC", KDF_DOMAIN,
                        ));
                        let mut results = [[0u8; 137]; 2];
                        for (mut state, output) in [fresh, (*KMAC_PUBLIC_PREFIX).clone()]
                            .into_iter()
                            .zip(&mut results)
                        {
                            for item in bytepad::<136, _>([encode_string(&key)]) {
                                state.update(item.as_bytes());
                            }
                            state.update(&message);
                            state.update(right_encode_bytes(output.len()).as_bytes());
                            state.finalize_xof().read(output);
                        }
                        assert_eq!(results[0], results[1]);
                    }
                });
            }
        });
    }

    #[test]
    fn pae_is_little_endian_and_length_prefixed() {
        assert_eq!(
            pae(&[b"a", b"bc"]).unwrap(),
            [
                2, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, b'a', 2, 0, 0, 0, 0, 0, 0, 0, b'b',
                b'c',
            ]
        );
    }

    #[test]
    fn kdf_matches_noble_kmac256() {
        let key: Vec<u8> = (1..=64).collect();
        let output = xgen_kdf(
            48,
            "interop:kdf:test",
            &[&[0, 1, 2, 253, 254, 255], &[]],
            Some(&key),
        )
        .unwrap();
        assert_eq!(
            hex::encode(output),
            "0b2ebd507171d65e0606dd107ac9168357572362142af1c1951f216cf1f5ef0fadcd4ceac76195d0b324962ce79ececb"
                .replace(char::is_whitespace, "")
        );
    }
}
