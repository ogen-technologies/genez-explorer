//! Since suite 0x0304: toroidal translations on a row-major eight-column byte grid.
//! Both directions read the same addresses; every distance executes all passes.
use crate::{Error, Result, work::CipherWork};
use subtle::{Choice, ConditionallySelectable, ConstantTimeLess};
use zeroize::Zeroizing;

pub(crate) fn dimensions(length: usize) -> Result<(usize, usize, usize)> {
    if !(16..=4096).contains(&length) || !length.is_multiple_of(16) {
        return Err(Error::InvalidArgument("invalid diagonal block length"));
    }
    let rows = length / 8;
    let (mut a, mut b) = (rows, 8);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    let period = rows * 8 / a;
    let stages = period.next_power_of_two().trailing_zeros() as usize;
    Ok((rows, period, stages))
}

pub(crate) fn visits(length: usize) -> Result<usize> {
    if length == 0 {
        return Ok(0);
    }
    Ok(256 + length * (4 * dimensions(length)?.2 + 3))
}

// Exactly 256 iterations; all bounds are public and <= 2039. No division,
// remainder, retries or indexes depending on material. Big-endian OS2IP.
fn reduce_material(material: &[u8], bound: u32) -> Result<u32> {
    if material.len() != 32 {
        return Err(Error::InvalidArgument("invalid diagonal material"));
    }
    let mut remainder = 0u32;
    for &byte in material {
        for bit in (0..8).rev() {
            let value = (remainder << 1) | u32::from((byte >> bit) & 1);
            remainder =
                u32::conditional_select(&value.wrapping_sub(bound), &value, value.ct_lt(&bound));
        }
    }
    Ok(remainder)
}

pub(crate) fn apply(
    input: &[u8],
    material: &[u8],
    right: Choice,
    inverse: bool,
    work: &CipherWork,
) -> Result<Vec<u8>> {
    let n = input.len();
    let (rows, period, stages) = dimensions(n)?;
    work.visit(256 + 3 * n)?;
    let distance = 1 + reduce_material(
        material,
        u32::try_from(period - 1).map_err(|_| Error::InvalidArgument("invalid diagonal period"))?,
    )?;
    let mut current = Zeroizing::new(input.to_vec());
    let mut next = Zeroizing::new(vec![0u8; n]);
    for pass in 0..stages {
        work.visit(4 * n)?;
        let bit = if inverse { stages - 1 - pass } else { pass };
        let jump = 1usize << bit;
        let row_jump = jump % rows;
        let column_jump = jump % 8;
        let enabled = Choice::from(((distance >> bit) & 1) as u8);
        for row in 0..rows {
            let source_row = (if inverse {
                row + rows - row_jump
            } else {
                row + row_jump
            }) % rows
                * 8;
            for column in 0..8 {
                let at = row * 8 + column;
                let right_column = if inverse {
                    column + column_jump
                } else {
                    column + 8 - column_jump
                } & 7;
                let left_column = if inverse {
                    column + 8 - column_jump
                } else {
                    column + column_jump
                } & 7;
                let from_right = current[source_row + right_column];
                let from_left = current[source_row + left_column];
                let candidate = u8::conditional_select(&from_left, &from_right, right);
                next[at] = u8::conditional_select(&current[at], &candidate, enabled);
            }
        }
        std::mem::swap(&mut current, &mut next);
    }
    Ok(std::mem::take(&mut *current))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn material(rank: usize) -> [u8; 32] {
        let mut result = [0u8; 32];
        result[24..].copy_from_slice(&(rank as u64).to_be_bytes());
        result
    }

    // Independent direct coordinate scatter, not the public-pass network.
    fn reference(input: &[u8], material: &[u8], right: bool, inverse: bool) -> Vec<u8> {
        let rows = input.len() / 8;
        let mut period = 8;
        while period % rows != 0 {
            period += 8;
        }
        let rank = material.iter().fold(0usize, |value, byte| {
            (value * 256 + usize::from(*byte)) % (period - 1)
        });
        let distance = isize::try_from(1 + rank).unwrap();
        let sense = if inverse { -1 } else { 1 };
        let mut result = vec![0u8; input.len()];
        for (index, &byte) in input.iter().enumerate() {
            let row = (isize::try_from(index / 8).unwrap() - sense * distance)
                .rem_euclid(isize::try_from(rows).unwrap()) as usize;
            let column = (isize::try_from(index % 8).unwrap()
                + sense * if right { distance } else { -distance })
            .rem_euclid(8) as usize;
            let destination = row * 8 + column;
            assert_ne!(destination, index);
            result[destination] = byte;
        }
        result
    }

    #[test]
    fn both_directions_match_coordinate_oracle_and_preserve_every_byte() {
        for n in [16, 32, 48, 64, 128, 192, 256, 320, 512, 4080, 4096] {
            let (_, period, stages) = dimensions(n).unwrap();
            assert!(stages <= 11);
            let ranks: Vec<usize> = if n <= 320 {
                (0..period - 1).collect()
            } else {
                vec![0, 1, 6, 7, period / 2, period - 2]
            };
            let materials = ranks
                .into_iter()
                .map(material)
                .chain(std::iter::once([255u8; 32]));
            for entropy in materials {
                for right in [0u8, 1] {
                    for high in [0, 8] {
                        let input: Vec<u8> = (0..n).map(|i| (i >> high).to_le_bytes()[0]).collect();
                        let work = CipherWork::default();
                        let output =
                            apply(&input, &entropy, Choice::from(right), false, &work).unwrap();
                        assert_eq!(output, reference(&input, &entropy, right == 1, false));
                        assert_eq!(
                            apply(&output, &entropy, Choice::from(right), true, &work).unwrap(),
                            input
                        );
                        assert_eq!(
                            apply(&input, &entropy, Choice::from(right), true, &work).unwrap(),
                            reference(&input, &entropy, right == 1, true)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn all_reductions_match_integer_modulo() {
        for bound in [1, 3, 7, 23, 63, 72, 511, 2039] {
            for value in [0u8, 1, 63, 128, 255] {
                let bytes = [value; 32];
                let expected = bytes
                    .iter()
                    .fold(0u32, |r, b| (r * 256 + u32::from(*b)) % bound);
                assert_eq!(reduce_material(&bytes, bound).unwrap(), expected);
            }
        }
    }

    #[test]
    fn malformed_dimensions_material_and_excess_work_are_rejected() {
        for n in [0, 1, 8, 15, 17, 63, 4097] {
            assert!(dimensions(n).is_err());
        }
        assert!(
            apply(
                &[1u8; 64],
                &[0u8; 31],
                Choice::from(1),
                false,
                &CipherWork::default()
            )
            .is_err()
        );
        let work = CipherWork::default();
        work.visit(usize::try_from(crate::work::MAX_WORK_ITERATIONS).unwrap() - 2000)
            .unwrap();
        assert!(matches!(
            apply(&[1u8; 192], &[0u8; 32], Choice::from(1), false, &work),
            Err(Error::Limit(_))
        ));
    }
}
