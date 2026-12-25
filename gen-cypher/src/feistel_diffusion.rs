//! Suite 0x0309: eight fixed balanced Feistel rounds over the complete block.
//! KMAC inputs bind block length, round index and the entire active half.
use crate::{Error, Result, work::CipherWork};
use zeroize::Zeroizing;

pub(crate) const ROUNDS: usize = 8;
const KEY_BYTES: usize = 32;
pub(crate) const MATERIAL_BYTES: usize = ROUNDS * KEY_BYTES;
pub(crate) const KDF_CALLS: u64 = 1 + ROUNDS as u64;
pub(crate) const VISITS_PER_BYTE: usize = 16;
const KEY_LABEL: &str = "diffusion:feistel:8:keys:v7";
const ROUND_LABEL: &str = "diffusion:feistel:8:round:v7";

fn length_bytes(length: usize) -> Result<[u8; 8]> {
    if !(64..=4096).contains(&length) || !length.is_multiple_of(64) {
        return Err(Error::InvalidArgument("invalid Feistel block length"));
    }
    Ok((length as u64).to_le_bytes())
}

pub(crate) fn derive_keys(
    binding: &[u8],
    key: &[u8],
    work: &CipherWork,
) -> Result<Zeroizing<Vec<u8>>> {
    let size = length_bytes(binding.len())?;
    if !matches!(key.len(), 32 | 64) {
        return Err(Error::InvalidArgument("invalid Feistel step key"));
    }
    Ok(Zeroizing::new(work.kdf(
        MATERIAL_BYTES,
        KEY_LABEL,
        &[binding, &size],
        Some(key),
    )?))
}

pub(crate) fn apply(
    input: &[u8],
    keys: &[u8],
    inverse: bool,
    work: &CipherWork,
) -> Result<Vec<u8>> {
    let size = length_bytes(input.len())?;
    if keys.len() != MATERIAL_BYTES {
        return Err(Error::InvalidArgument("invalid Feistel key material"));
    }
    let half = input.len() / 2;
    let mut out = Zeroizing::new(input.to_vec());
    let (mut left, mut right) = out.split_at_mut(half);
    for iteration in 0..ROUNDS {
        let round = if inverse {
            ROUNDS - 1 - iteration
        } else {
            iteration
        };
        let index = (round as u64).to_le_bytes();
        let mask = Zeroizing::new(work.kdf(
            half,
            ROUND_LABEL,
            &[&size, &index, if inverse { left } else { right }],
            Some(&keys[round * KEY_BYTES..(round + 1) * KEY_BYTES]),
        )?);
        let target = if inverse { &mut *right } else { &mut *left };
        for (byte, mask_byte) in target.iter_mut().zip(mask.iter()) {
            *byte ^= mask_byte;
        }
        std::mem::swap(&mut left, &mut right);
    }
    // An even number of swaps restores physical half order. On any error,
    // Zeroizing erases the partial state; on success ownership is transferred.
    Ok(std::mem::take(&mut *out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundaries_ownership_and_context_binding() {
        let work = CipherWork::default();
        for n in [64, 128, 192, 512, 4096] {
            let input = vec![0xa5; n];
            let binding = vec![0x37; n];
            let keys = derive_keys(&binding, &[0x81; 32], &work).unwrap();
            let output = apply(&input, &keys, false, &work).unwrap();
            assert_eq!(apply(&output, &keys, true, &work).unwrap(), input);
            assert!(input.iter().all(|&b| b == 0xa5));
            assert!(binding.iter().all(|&b| b == 0x37));
            let other = derive_keys(&binding, &[0x82; 32], &work).unwrap();
            assert_ne!(output, apply(&input, &other, false, &work).unwrap());
        }
        for n in [0, 1, 32, 63, 65, 4097] {
            assert!(derive_keys(&vec![0; n], &[1; 32], &work).is_err());
            assert!(apply(&vec![0; n], &[1; MATERIAL_BYTES], false, &work).is_err());
        }
        assert!(apply(&[0; 64], &[0; MATERIAL_BYTES - 1], false, &work).is_err());
        assert!(derive_keys(&[0; 64], &[1; 31], &work).is_err());
    }
}
