//! Execution policy, independent of all cipher transcripts.
//! Keep the admission model in sync with src/internal/cipher-work.ts.
use std::cell::Cell;

use crate::primitives::xgen_kdf;
use crate::{Error, Result};

pub(crate) const MAX_KDF_CALLS: u64 = 1024 * 1024;
const MAX_KDF_BYTES: u64 = 256 * 1024 * 1024;
const MAX_WORK_ITERATIONS: u64 = 256 * 1024 * 1024;

pub(crate) fn estimate_kdf_calls(
    length: usize,
    width: usize,
    subkeys: usize,
    rounds: usize,
) -> u64 {
    // Callers validate dimensions: <= 16 MiB, 4096 bytes, 64 subkeys.
    let length = length as u64;
    let width = width as u64;
    let lanes = rounds as u64 * (1 + subkeys as u64);
    let steps = lanes * 10;
    let work_width = length.min(width);
    let blocks = length.div_ceil(width);
    let tail = length % width;
    let schedule = steps * (10 + (work_width - 1).div_ceil(4)) + lanes * 4 * (2 + 64);
    let pipeline = steps * (1 + blocks)
        + lanes * 4 * (2 * blocks + length.div_ceil(4))
        + if blocks > 1 && tail > 0 {
            lanes * (2 + (tail - 1).div_ceil(4))
        } else {
            0
        };
    2048 + 128 * (1 + subkeys as u64) + schedule + pipeline
}

#[derive(Default)]
pub(crate) struct CipherWork {
    calls: Cell<u64>,
    bytes: Cell<u64>,
    iterations: Cell<u64>,
}

fn charge(counter: &Cell<u64>, amount: u64, limit: u64) -> Result<()> {
    let next = counter
        .get()
        .checked_add(amount)
        .ok_or(Error::Limit("cipher work overflow"))?;
    if next > limit {
        return Err(Error::Limit("requested cipher work exceeds safety limit"));
    }
    counter.set(next);
    Ok(())
}

impl CipherWork {
    pub(crate) fn kdf(
        &self,
        length: usize,
        label: &str,
        parts: &[&[u8]],
        key: Option<&[u8]>,
    ) -> Result<Vec<u8>> {
        charge(&self.calls, 1, MAX_KDF_CALLS)?;
        charge(&self.bytes, length as u64, MAX_KDF_BYTES)?;
        for part in parts {
            charge(&self.bytes, part.len() as u64, MAX_KDF_BYTES)?;
        }
        xgen_kdf(length, label, parts, key)
    }

    pub(crate) fn visit(&self, count: usize) -> Result<()> {
        charge(&self.iterations, count as u64, MAX_WORK_ITERATIONS)
    }
}
