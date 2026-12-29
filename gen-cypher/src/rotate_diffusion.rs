//! Public 16x16 Cauchy MDS over GF(256): C[i,j] = 1/(i xor (16+j)).
//! Disjoint sets imply all square minors are nonsingular: byte branch number
//! 17 for this layer, not a differential/linear bound for the complete cipher.
use crate::{
    Error, Result,
    gf256::{inverse, multiply, xtime},
};
use std::sync::LazyLock;
use zeroize::Zeroizing;

// Keep the conservative admission charge unchanged after optimizing the kernel.
pub(crate) const VISITS_PER_BYTE: usize = 160;
const SIZE: usize = 16;
const ROW_GROUPS: usize = SIZE / 4;
static FORWARD: LazyLock<[u8; 256]> = LazyLock::new(|| {
    std::array::from_fn(|k| {
        inverse(
            u8::try_from(k / SIZE).expect("row < 16")
                ^ u8::try_from(SIZE + k % SIZE).expect("column < 32"),
        )
    })
});
static INVERSE: LazyLock<[u8; 256]> = LazyLock::new(|| inverse_matrix(&FORWARD));

fn inverse_matrix(matrix: &[u8; 256]) -> [u8; 256] {
    let mut left = *matrix;
    let mut right = [0u8; 256];
    for i in 0..SIZE {
        right[i * SIZE + i] = 1;
    }
    // Setup branches/indices depend only on the fixed public matrix.
    for col in 0..SIZE {
        let pivot = (col..SIZE)
            .find(|row| left[row * SIZE + col] != 0)
            .expect("public Cauchy matrix is nonsingular");
        for j in 0..SIZE {
            left.swap(col * SIZE + j, pivot * SIZE + j);
            right.swap(col * SIZE + j, pivot * SIZE + j);
        }
        let scale = inverse(left[col * SIZE + col]);
        for j in 0..SIZE {
            left[col * SIZE + j] = multiply(left[col * SIZE + j], scale);
            right[col * SIZE + j] = multiply(right[col * SIZE + j], scale);
        }
        for row in 0..SIZE {
            if row == col {
                continue;
            }
            let factor = left[row * SIZE + col];
            for j in 0..SIZE {
                left[row * SIZE + j] ^= multiply(factor, left[col * SIZE + j]);
                right[row * SIZE + j] ^= multiply(factor, right[col * SIZE + j]);
            }
        }
    }
    right
}

// Pack public coefficient-bit masks for four rows per word. Sharing the eight
// xtime powers of each input byte preserves the exact GF(256) matrix product.
fn packed_masks(matrix: &[u8; 256]) -> [[u32; ROW_GROUPS]; SIZE * 8] {
    std::array::from_fn(|index| {
        let col = index / 8;
        let bit = index % 8;
        std::array::from_fn(|group| {
            let bytes = std::array::from_fn(|lane| {
                ((matrix[(group * 4 + lane) * SIZE + col] >> bit) & 1).wrapping_neg()
            });
            u32::from_le_bytes(bytes)
        })
    })
}
static FORWARD_MASKS: LazyLock<[[u32; ROW_GROUPS]; SIZE * 8]> =
    LazyLock::new(|| packed_masks(&FORWARD));
static INVERSE_MASKS: LazyLock<[[u32; ROW_GROUPS]; SIZE * 8]> =
    LazyLock::new(|| packed_masks(&INVERSE));

pub(crate) fn diffuse_tiles(out: &mut [u8], inverse: bool) -> Result<()> {
    let (tiles, remainder) = out.as_chunks_mut::<SIZE>();
    if !remainder.is_empty() {
        return Err(Error::InvalidArgument("invalid rotation tile length"));
    }
    let masks = if inverse {
        &*INVERSE_MASKS
    } else {
        &*FORWARD_MASKS
    };
    let mut accumulators = Zeroizing::new([0u32; ROW_GROUPS]);
    for block in tiles {
        accumulators.fill(0);
        // Every index and loop bound is public; no operand-indexed lookup.
        for (col, &byte) in block.iter().enumerate() {
            let mut value = byte;
            for bit in 0..8 {
                let word = u32::from(value) * 0x0101_0101;
                for (group, accumulator) in accumulators.iter_mut().enumerate() {
                    *accumulator ^= word & masks[col * 8 + bit][group];
                }
                value = xtime(value);
            }
        }
        // Read the entire input tile before overwriting any of its bytes.
        for (group, &word) in accumulators.iter().enumerate() {
            block[group * 4..group * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_kernel_matches_scalar_products_for_every_byte_and_column() {
        for inverse in [false, true] {
            let matrix = if inverse { &*INVERSE } else { &*FORWARD };
            for column in 0..SIZE {
                for value in 0..=255u8 {
                    let mut backing = [0xa5; 35];
                    let tile = &mut backing[3..3 + SIZE];
                    tile.fill(0);
                    tile[column] = value;
                    let expected: [u8; SIZE] =
                        std::array::from_fn(|row| multiply(matrix[row * SIZE + column], value));
                    diffuse_tiles(tile, inverse).unwrap();
                    assert_eq!(tile, expected);
                    assert!(backing[..3].iter().all(|&byte| byte == 0xa5));
                    assert!(backing[3 + SIZE..].iter().all(|&byte| byte == 0xa5));
                }
            }
        }
    }

    #[test]
    fn matrices_are_inverses_and_single_byte_differences_activate_the_tile() {
        for row in 0..SIZE {
            for col in 0..SIZE {
                let mut value = 0;
                for k in 0..SIZE {
                    value ^= multiply(FORWARD[row * SIZE + k], INVERSE[k * SIZE + col]);
                }
                assert_eq!(value, u8::from(row == col));
            }
            for difference in 1..=255u8 {
                let mut block = [0u8; SIZE];
                block[row] = difference;
                let original = block;
                diffuse_tiles(&mut block, false).unwrap();
                assert!(block.iter().all(|x| *x != 0));
                diffuse_tiles(&mut block, true).unwrap();
                assert_eq!(block, original);
            }
        }
        assert!(diffuse_tiles(&mut [0; 17], false).is_err());
    }
    #[test]
    fn old_four_byte_counterexample_no_longer_has_four_byte_output() {
        let input = [14, 0, 0, 0, 9, 0, 0, 0, 13, 0, 0, 0, 11, 0, 0, 0];
        let mut output = input;
        diffuse_tiles(&mut output, false).unwrap();
        assert!(output.iter().filter(|x| **x != 0).count() >= 13);
        for _ in 1..4 {
            diffuse_tiles(&mut output, false).unwrap();
        }
        assert_ne!(output, input);
    }

    #[test]
    fn isolated_mds_square_is_scalar_not_a_composition_security_bound() {
        // Matrix only: no byte rotations, substitutions, masks or schedule.
        // Check the whole linear operator through its GF(256) basis.
        for column in 0..SIZE {
            let mut input = [0u8; SIZE];
            input[column] = 1;
            let mut output = input;
            diffuse_tiles(&mut output, false).unwrap();
            diffuse_tiles(&mut output, false).unwrap();
            assert_eq!(output, input.map(|byte| multiply(0x5a, byte)));
        }
    }
}
