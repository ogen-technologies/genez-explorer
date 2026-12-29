//! Since suite 0x0303: bitonic network, 256-bit priorities, original-index tie breaker.
//! All addresses and loop bounds depend only on public length and direction.
//! `subtle` protects selections/comparisons; this is not a constant-time claim
//! about the complete cipher or every compiler/CPU/WASM execution environment.
use crate::{Error, Result, work::CipherWork};
use subtle::{Choice, ConditionallySelectable, ConstantTimeEq, ConstantTimeLess};
use zeroize::Zeroizing;

const WORDS: usize = 8;
pub(crate) const PRIORITY_BYTES: usize = 4 * WORDS;
pub(crate) const MAX_LENGTH: usize = 4096;
pub(crate) const VISITS_PER_SWITCH: usize = 2 * WORDS + 1;

pub(crate) fn dimensions(length: usize) -> Result<(usize, usize)> {
    if length > MAX_LENGTH {
        return Err(Error::InvalidArgument("invalid shuffle length"));
    }
    let padded = length.max(1).next_power_of_two();
    let levels = padded.trailing_zeros() as usize;
    Ok((padded, padded * levels * (levels + 1) / 4))
}

pub(crate) fn compile(
    priorities: &[u8],
    length: usize,
    work: &CipherWork,
) -> Result<Zeroizing<Vec<u8>>> {
    let (padded, switches) = dimensions(length)?;
    if priorities.len() != PRIORITY_BYTES * length {
        return Err(Error::InvalidArgument("invalid shuffle priorities"));
    }
    work.visit(VISITS_PER_SWITCH * switches + (WORDS + 1) * padded)?;
    let mut ranks = Zeroizing::new(vec![u32::MAX; WORDS * padded]);
    let padded_u32 =
        u32::try_from(padded).map_err(|_| Error::InvalidArgument("invalid shuffle dimensions"))?;
    let mut indexes = Zeroizing::new((0..padded_u32).collect::<Vec<_>>());
    let mut controls = Zeroizing::new(vec![0u8; switches]);
    for (i, &word) in priorities.as_chunks::<4>().0.iter().enumerate() {
        ranks[i] = u32::from_le_bytes(word);
    }
    let mut cursor = 0;
    let mut span = 2;
    while span <= padded {
        let mut distance = span / 2;
        while distance >= 1 {
            for i in 0..padded {
                let j = i ^ distance;
                if j <= i {
                    continue;
                }
                let (first, second) = if i & span == 0 { (j, i) } else { (i, j) };
                let mut equal = Choice::from(1);
                let mut swap = Choice::from(0);
                for word in 0..WORDS {
                    let a = ranks[first * WORDS + word];
                    let b = ranks[second * WORDS + word];
                    swap |= equal & a.ct_lt(&b);
                    equal &= a.ct_eq(&b);
                }
                swap |= equal & indexes[first].ct_lt(&indexes[second]);
                controls[cursor] = swap.unwrap_u8();
                cursor += 1;
                for word in 0..WORDS {
                    let a = i * WORDS + word;
                    let b = j * WORDS + word;
                    let mut left = ranks[a];
                    let mut right = ranks[b];
                    u32::conditional_swap(&mut left, &mut right, swap);
                    ranks[a] = left;
                    ranks[b] = right;
                }
                let mut left = indexes[i];
                let mut right = indexes[j];
                u32::conditional_swap(&mut left, &mut right, swap);
                indexes[i] = left;
                indexes[j] = right;
            }
            distance /= 2;
        }
        span *= 2;
    }
    Ok(controls)
}

pub(crate) fn apply(
    input: &[u8],
    controls: &[u8],
    inverse: bool,
    work: &CipherWork,
) -> Result<Vec<u8>> {
    let (padded, switches) = dimensions(input.len())?;
    if controls.len() != switches {
        return Err(Error::InvalidArgument("invalid shuffle network"));
    }
    work.visit(switches + 2 * padded)?;
    let mut data = Zeroizing::new(vec![0u8; padded]);
    data[..input.len()].copy_from_slice(input);
    let mut cursor = if inverse { switches } else { 0 };
    let mut span = if inverse { padded } else { 2 };
    while if inverse { span >= 2 } else { span <= padded } {
        let mut distance = if inverse { 1 } else { span / 2 };
        while if inverse {
            distance <= span / 2
        } else {
            distance >= 1
        } {
            for at in 0..padded {
                let i = if inverse { padded - 1 - at } else { at };
                let j = i ^ distance;
                if j <= i {
                    continue;
                }
                let control = if inverse {
                    cursor -= 1;
                    controls[cursor]
                } else {
                    let value = controls[cursor];
                    cursor += 1;
                    value
                };
                let mut left = data[i];
                let mut right = data[j];
                u8::conditional_swap(&mut left, &mut right, Choice::from(control));
                data[i] = left;
                data[j] = right;
            }
            distance = if inverse { distance * 2 } else { distance / 2 };
        }
        span = if inverse { span / 2 } else { span * 2 };
    }
    Ok(data[..input.len()].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn network_matches_independent_sort_with_ties_and_padding() {
        for n in [0, 1, 2, 3, 7, 16, 31, 64, 128, 257, 4096] {
            for same in [false, true] {
                let priorities: Vec<u8> = (0..n * PRIORITY_BYTES)
                    .map(|i| {
                        if same {
                            255
                        } else {
                            (i * 71 + i / 13).to_le_bytes()[0]
                        }
                    })
                    .collect();
                let priority = |i: usize| -> [u32; WORDS] {
                    std::array::from_fn(|w| {
                        u32::from_le_bytes(
                            priorities[i * PRIORITY_BYTES + w * 4..i * PRIORITY_BYTES + w * 4 + 4]
                                .try_into()
                                .unwrap(),
                        )
                    })
                };
                let mut oracle: Vec<usize> = (0..n).collect();
                oracle.sort_by_key(|i| (priority(*i), *i));
                let work = CipherWork::default();
                let controls = compile(&priorities, n, &work).unwrap();
                for shift in [0, 8] {
                    let input: Vec<u8> = (0..n).map(|i| (i >> shift).to_le_bytes()[0]).collect();
                    let output = apply(&input, &controls, false, &work).unwrap();
                    assert_eq!(output, oracle.iter().map(|i| input[*i]).collect::<Vec<_>>());
                    assert_eq!(apply(&output, &controls, true, &work).unwrap(), input);
                }
            }
        }
        assert!(dimensions(MAX_LENGTH + 1).is_err());
    }
}
