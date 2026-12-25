//! GF(2^8), polynomial 0x11b. Fixed loops without operand-indexed tables.
//! No claim about constant-time execution of the entire cipher.
#[inline]
pub(crate) fn xtime(x: u8) -> u8 {
    (x << 1) ^ (0x1b & 0u8.wrapping_sub(x >> 7))
}
#[inline]
pub(crate) fn multiply(mut a: u8, mut b: u8) -> u8 {
    let mut result = 0;
    for _ in 0..8 {
        result ^= a & 0u8.wrapping_sub(b & 1);
        a = xtime(a);
        b >>= 1;
    }
    result
}
pub(crate) fn inverse(x: u8) -> u8 {
    let x2 = multiply(x, x);
    let x3 = multiply(x2, x);
    let x6 = multiply(x3, x3);
    let x12 = multiply(x6, x6);
    let x15 = multiply(x12, x3);
    let x30 = multiply(x15, x15);
    let x60 = multiply(x30, x30);
    let x120 = multiply(x60, x60);
    let x240 = multiply(x120, x120);
    let x252 = multiply(x240, x12);
    multiply(x252, x2)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn field_arithmetic_matches_polynomial_long_division() {
        for a in 0..=255u8 {
            for b in 0..=255u8 {
                let mut p = 0u16;
                for i in 0..8 {
                    if b & (1 << i) != 0 {
                        p ^= u16::from(a) << i;
                    }
                }
                for i in (8..=14).rev() {
                    if p & (1 << i) != 0 {
                        p ^= 0x11b << (i - 8);
                    }
                }
                assert_eq!(u16::from(multiply(a, b)), p);
            }
            assert_eq!(multiply(a, inverse(a)), u8::from(a != 0));
        }
    }
}
