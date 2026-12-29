//! Affine-equivalent inversion S-boxes: local DU=4, |Walsh|max=32, NL=112,
//! degree=7. These properties do not prove security of the complete cipher.
use crate::{Error, Result, gf256::inverse};
use zeroize::Zeroizing;

pub(crate) const SETUP_VISITS: usize = 32768;

// Fixed 56 elementary row additions. Invertible for every control string;
// not a uniform sample of GL(8,2).
fn columns(controls: &[u8]) -> Zeroizing<[u8; 8]> {
    let mut out = Zeroizing::new([0u8; 8]);
    for basis in 0..8 {
        let mut value = 1u8 << basis;
        let mut control = 0;
        for row in 0..8 {
            for source in 0..8 {
                if row == source {
                    continue;
                }
                let enabled = (controls[control >> 3] >> (control & 7)) & 1;
                value ^= (((value >> source) & 1) & enabled) << row;
                control += 1;
            }
        }
        out[basis] = value;
    }
    out
}
// Keep secret maps borrowed from zeroizing storage rather than copying them.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn linear(map: &[u8; 8], x: u8) -> u8 {
    let mut y = 0;
    for (bit, column) in map.iter().enumerate() {
        y ^= column & 0u8.wrapping_sub((x >> bit) & 1);
    }
    y
}
pub(crate) fn generate(material: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    if material.len() != 16 {
        return Err(Error::InvalidArgument("invalid S-box material length"));
    }
    let a = columns(&material[..7]);
    let b = columns(&material[7..14]);
    let mut forward = Zeroizing::new(vec![0u8; 256]);
    let mut backward = Zeroizing::new(vec![0u8; 256]);
    for x in 0..=255u8 {
        let y = linear(&b, inverse(linear(&a, x) ^ material[14])) ^ material[15];
        forward[usize::from(x)] = y;
        // Tables at setup/application remain outside any constant-time claim.
        backward[usize::from(y)] = x;
    }
    Ok((
        std::mem::take(&mut *forward),
        std::mem::take(&mut *backward),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exhaustive_local_differential_linear_and_degree_bounds() {
        for material in [
            [0u8; 16],
            [255u8; 16],
            std::array::from_fn(|i| (i * 73 + 11).to_le_bytes()[0]),
        ] {
            let (p, inv) = generate(&material).unwrap();
            for x in 0..256 {
                assert_eq!(usize::from(inv[usize::from(p[x])]), x);
            }
            let mut delta = 0;
            let mut walsh = 0;
            let mut degree = 0;
            for mask in 1..256usize {
                let mut ddt = [0u16; 256];
                let mut spectrum = [0i16; 256];
                let mut anf = [0u8; 256];
                for x in 0..256 {
                    let d = usize::from(p[x] ^ p[x ^ mask]);
                    ddt[d] += 1;
                    delta = delta.max(ddt[d]);
                    let parity = (usize::from(p[x]) & mask).count_ones() & 1;
                    spectrum[x] = if parity == 0 { 1 } else { -1 };
                    anf[x] = u8::try_from(parity).expect("parity is a bit");
                }
                for bit in 0..8 {
                    let stride = 1 << bit;
                    for base in (0..256).step_by(2 * stride) {
                        for i in 0..stride {
                            let u = spectrum[base + i];
                            let v = spectrum[base + i + stride];
                            spectrum[base + i] = u + v;
                            spectrum[base + i + stride] = u - v;
                        }
                    }
                    for i in 0..256 {
                        if i & stride != 0 {
                            anf[i] ^= anf[i ^ stride];
                        }
                    }
                }
                for i in 0..256usize {
                    walsh = walsh.max(spectrum[i].abs());
                    if anf[i] != 0 {
                        degree = degree.max(i.count_ones());
                    }
                }
            }
            assert_eq!((delta, walsh, degree), (4, 32, 7));
        }
        assert!(generate(&[0; 15]).is_err());
    }
}
