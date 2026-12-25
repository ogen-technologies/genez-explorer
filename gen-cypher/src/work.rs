//! Execution policy, independent of all cipher transcripts.
//! Keep the admission model in sync with src/internal/cipher-work.ts.
use std::cell::Cell;

use crate::primitives::xgen_kdf;
use crate::round_schedule::MAX_VISITS;
use crate::{Error, MIN_ROUNDS, Result};

pub(crate) const MAX_KDF_CALLS: u64 = 1024 * 1024;
const MAX_KDF_BYTES: u64 = 256 * 1024 * 1024;
pub(crate) const MAX_WORK_ITERATIONS: u64 = 256 * 1024 * 1024;

pub(crate) struct ScheduleCost {
    pub lanes: u64,
    pub families: [u64; 9],
}
impl ScheduleCost {
    pub fn minimum(subkeys: usize) -> Self {
        let lanes = (MIN_ROUNDS * (1 + subkeys)) as u64;
        let movement = (MIN_ROUNDS / 2 * (1 + subkeys)) as u64;
        Self {
            lanes,
            families: [
                lanes, lanes, lanes, movement, lanes, lanes, movement, movement, movement,
            ],
        }
    }
}

pub(crate) fn estimate_kdf_calls(
    length: usize,
    width: usize,
    subkeys: usize,
    cost: &ScheduleCost,
) -> u64 {
    let length = length as u64;
    let width = width as u64;
    let f = &cost.families;
    let total: u64 = f.iter().sum();
    let diagonals = f[7] + f[8];
    let work_width = length.min(width);
    let blocks = length.div_ceil(width);
    let tail = length % width;
    let schedule = (total - diagonals) * 6
        + diagonals * 4
        + cost.lanes * 10
        + f[3] * (4 + (work_width - 1).div_ceil(4))
        + f[1];
    let pipeline = total * (1 + blocks)
        + diagonals * blocks
        + f[6] * 2 * blocks
        + f[5] * crate::feistel_diffusion::KDF_CALLS * blocks
        + if blocks > 1 && tail > 0 {
            f[3] * (4 + (tail - 1).div_ceil(4))
        } else {
            0
        };
    2048 + 128 * (1 + subkeys as u64) + layout_kdf_reserve(subkeys) + schedule + pipeline
}

pub(crate) fn estimate_transform_visits(
    length: usize,
    width: usize,
    subkeys: usize,
    schedule: &ScheduleCost,
) -> Result<u64> {
    let cost = |n: usize| -> Result<u64> {
        if n == 0 {
            return Ok(0);
        }
        let (padded, switches) = crate::oblivious_shuffle::dimensions(n)?;
        Ok(((crate::oblivious_shuffle::VISITS_PER_SWITCH + 1) * switches + 11 * padded) as u64)
    };
    let f = &schedule.families;
    let networks = (length / width) as u64 * cost(width)? + cost(length % width)?;
    let diagonal_work = (length / width * crate::diagonal_shift::visits(width)?
        + crate::diagonal_shift::visits(length % width)?) as u64;
    let tail = length % width;
    let permutation_work = (8 * length.min(width)
        + if length > width && tail > 0 {
            8 * tail
        } else {
            0
        }) as u64;
    let layout_work = (2 * length + 65536 + 256 * (1 + subkeys)) as u64;
    Ok(layout_work
        + f.iter().sum::<u64>() * length as u64
        + (f[0] * crate::rotate_diffusion::VISITS_PER_BYTE as u64
            + f[5] * crate::feistel_diffusion::VISITS_PER_BYTE as u64)
            * length as u64
        + f[6] * networks
        + f[1] * crate::algebraic_sbox::SETUP_VISITS as u64
        + f[3] * permutation_work
        + schedule.lanes * MAX_VISITS as u64
        + (f[7] + f[8]) * diagonal_work)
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

// Normal layout work; all rejection retries are charged by the runtime ledger.
fn layout_kdf_reserve(subkeys: usize) -> u64 {
    2 * (3 * (1 + subkeys as u64) + 3 + 5 + 4 + 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feistel_charges_all_nine_kdfs_and_admission_counts_them() {
        let work = CipherWork::default();
        let keys = crate::feistel_diffusion::derive_keys(&[0x37; 128], &[0x81; 32], &work).unwrap();
        crate::feistel_diffusion::apply(&[0x42; 128], &keys, false, &work).unwrap();
        assert_eq!(work.calls.get(), 9);
        assert_eq!(work.bytes.get(), 9 * 128 + 392);
        let empty = ScheduleCost {
            lanes: 0,
            families: [0; 9],
        };
        let one = ScheduleCost {
            lanes: 0,
            families: [0, 0, 0, 0, 0, 1, 0, 0, 0],
        };
        assert_eq!(
            estimate_kdf_calls(192, 64, 0, &one) - estimate_kdf_calls(192, 64, 0, &empty),
            37
        );
        let limited = CipherWork::default();
        limited.calls.set(MAX_KDF_CALLS - 7);
        assert!(matches!(
            crate::feistel_diffusion::apply(&[0x42; 128], &keys, true, &limited),
            Err(Error::Limit(_))
        ));
    }

    #[test]
    fn actual_work_limits_fail_before_the_next_expensive_operation() {
        let work = CipherWork::default();
        work.calls.set(MAX_KDF_CALLS);
        assert!(matches!(
            work.kdf(32, "test", &[], None),
            Err(Error::Limit(_))
        ));
        let work = CipherWork::default();
        work.bytes.set(MAX_KDF_BYTES - 31);
        assert!(matches!(
            work.kdf(32, "test", &[], None),
            Err(Error::Limit(_))
        ));
        let work = CipherWork::default();
        work.iterations.set(MAX_WORK_ITERATIONS);
        assert!(matches!(work.visit(1), Err(Error::Limit(_))));
    }
}
