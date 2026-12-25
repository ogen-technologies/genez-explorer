use sha3::{
    CShake256, CShake256Core,
    digest::{ExtendableOutput, Update, XofReader},
};
use sha3_utils::{bytepad, encode_string, right_encode_bytes};
use zeroize::Zeroize;

use crate::{Error, Result, SUITE_ID, VERSION};

pub(crate) const MAX_INPUT_LEN: usize = 16 * 1024 * 1024;
pub(crate) const KDF_DOMAIN: &[u8] = b"xgen:v3:kdf:kmac256";
const KDF_PUBLIC_KEY: &[u8] = b"xgen:v3:kdf:kmac256:public-key";
const KDF_NAME: &[u8] = b"xgen";
const KDF_VERSION: &[u8] = b"v3";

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
    let core = CShake256Core::new_with_function_name(b"KMAC", KDF_DOMAIN);
    let mut kmac = CShake256::from_core(core);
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
