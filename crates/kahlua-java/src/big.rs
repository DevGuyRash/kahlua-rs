//! A fixed-size unsigned integer, big enough for the exact comparisons `Double.toString` needs.
//!
//! Rendering a double needs exact arithmetic on values as large as `m * 10^341` and `2^1074 * 10^325`, which is
//! about 1190 bits, so 24 words of 64 bits leaves room to spare. Nothing here allocates and nothing here is
//! generic: it does what `dtoa` asks for and no more.

use core::cmp::Ordering;

const WORDS: usize = 24;

/// 10^0 .. 10^18, the powers of ten that fit in a `u64`.
const POW10: [u64; 19] = [
    1,
    10,
    100,
    1_000,
    10_000,
    100_000,
    1_000_000,
    10_000_000,
    100_000_000,
    1_000_000_000,
    10_000_000_000,
    100_000_000_000,
    1_000_000_000_000,
    10_000_000_000_000,
    100_000_000_000_000,
    1_000_000_000_000_000,
    10_000_000_000_000_000,
    100_000_000_000_000_000,
    1_000_000_000_000_000_000,
];

#[derive(Clone, Copy)]
pub(crate) struct Big {
    word: [u64; WORDS],
    /// Words in use; the value is zero when this is zero.
    len: usize,
}

impl Big {
    pub(crate) fn from_u64(x: u64) -> Big {
        let mut b = Big {
            word: [0; WORDS],
            len: 0,
        };
        if x != 0 {
            b.word[0] = x;
            b.len = 1;
        }
        b
    }

    pub(crate) fn is_zero(&self) -> bool {
        self.len == 0
    }

    /// Multiplies by `x`, panicking rather than wrapping if the product does not fit.
    pub(crate) fn mul_u64(&mut self, x: u64) {
        if x == 0 || self.len == 0 {
            *self = Big::from_u64(0);
            return;
        }
        let mut carry = 0u64;
        for i in 0..self.len {
            let p = u128::from(self.word[i]) * u128::from(x) + u128::from(carry);
            self.word[i] = p as u64;
            carry = (p >> 64) as u64;
        }
        if carry != 0 {
            assert!(self.len < WORDS, "kahlua-java: bignum too small");
            self.word[self.len] = carry;
            self.len += 1;
        }
    }

    /// Multiplies by `10^k`.
    pub(crate) fn mul_pow10(&mut self, k: u32) {
        let mut k = k as usize;
        while k >= POW10.len() {
            self.mul_u64(POW10[POW10.len() - 1]);
            k -= POW10.len() - 1;
        }
        if k > 0 {
            self.mul_u64(POW10[k]);
        }
    }

    /// Multiplies by `2^bits`.
    pub(crate) fn shl(&mut self, bits: u32) {
        if self.len == 0 || bits == 0 {
            return;
        }
        let words = (bits / 64) as usize;
        let sh = bits % 64;
        let new_len = self.len + words + usize::from(sh > 0);
        assert!(new_len <= WORDS, "kahlua-java: bignum too small");
        if sh == 0 {
            for i in (0..self.len).rev() {
                self.word[i + words] = self.word[i];
            }
        } else {
            self.word[self.len + words] = self.word[self.len - 1] >> (64 - sh);
            for i in (1..self.len).rev() {
                self.word[i + words] = (self.word[i] << sh) | (self.word[i - 1] >> (64 - sh));
            }
            self.word[words] = self.word[0] << sh;
        }
        self.word[..words].fill(0);
        self.len = new_len;
        self.trim();
    }

    pub(crate) fn compare(&self, other: &Big) -> Ordering {
        if self.len != other.len {
            return self.len.cmp(&other.len);
        }
        for i in (0..self.len).rev() {
            if self.word[i] != other.word[i] {
                return self.word[i].cmp(&other.word[i]);
            }
        }
        Ordering::Equal
    }

    /// Subtracts `other`, which must not be greater than `self`.
    pub(crate) fn sub(&mut self, other: &Big) {
        debug_assert!(self.compare(other) != Ordering::Less);
        let mut borrow = false;
        for i in 0..self.len {
            let (d, b1) = self.word[i].overflowing_sub(other.word[i]);
            let (d, b2) = d.overflowing_sub(u64::from(borrow));
            self.word[i] = d;
            borrow = b1 || b2;
        }
        debug_assert!(!borrow);
        self.trim();
    }

    /// `floor(self / divisor)`, which the caller knows fits in a `u64`.
    pub(crate) fn div_floor(&self, divisor: &Big) -> u64 {
        debug_assert!(!divisor.is_zero());
        let mut q = 0u64;
        let mut bit = 1u64 << 62;
        while bit != 0 {
            let candidate = q | bit;
            let mut product = *divisor;
            product.mul_u64(candidate);
            if product.compare(self) != Ordering::Greater {
                q = candidate;
            }
            bit >>= 1;
        }
        q
    }

    fn trim(&mut self) {
        while self.len > 0 && self.word[self.len - 1] == 0 {
            self.len -= 1;
        }
    }
}

/// `coefficient * 2^(pow2 - pow2_floor) * 10^(pow10 - pow10_floor)`, the shape every comparison in `dtoa` takes:
/// a value is written as a coefficient with a power of two and a power of ten, and two values are compared after
/// both have been multiplied by the same `2^-pow2_floor * 10^-pow10_floor` to clear the negative exponents.
pub(crate) fn term(coefficient: u64, pow2: i32, pow10: i32, pow2_floor: i32, pow10_floor: i32) -> Big {
    debug_assert!(pow2 >= pow2_floor && pow10 >= pow10_floor);
    let mut b = Big::from_u64(coefficient);
    b.mul_pow10((pow10 - pow10_floor) as u32);
    b.shl((pow2 - pow2_floor) as u32);
    b
}

/// `|a - b|`.
pub(crate) fn difference(a: &Big, b: &Big) -> Big {
    let mut out;
    if a.compare(b) == Ordering::Less {
        out = *b;
        out.sub(a);
    } else {
        out = *a;
        out.sub(b);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(x: u64) -> Big {
        Big::from_u64(x)
    }

    #[test]
    fn multiplies_and_compares() {
        let mut a = of(3);
        a.mul_u64(5);
        assert_eq!(a.compare(&of(15)), Ordering::Equal);
        let mut b = of(1);
        b.mul_pow10(18);
        assert_eq!(b.compare(&of(1_000_000_000_000_000_000)), Ordering::Equal);
        assert_eq!(of(1).compare(&of(2)), Ordering::Less);
        assert_eq!(of(2).compare(&of(1)), Ordering::Greater);
        assert!(of(0).is_zero());
    }

    #[test]
    fn shifts_across_word_boundaries() {
        // 3 * 2^64 is one word of zeros followed by 3
        let mut a = of(3);
        a.shl(64);
        let mut b = of(3);
        b.mul_u64(1 << 32);
        b.mul_u64(1 << 32);
        assert_eq!(a.compare(&b), Ordering::Equal);

        let mut c = of(1);
        c.shl(100);
        let mut d = of(1 << 50);
        d.mul_u64(1 << 50);
        assert_eq!(c.compare(&d), Ordering::Equal);
    }

    #[test]
    fn subtracts_with_borrow() {
        let mut a = of(1);
        a.shl(64); // 2^64
        a.sub(&of(1)); // 2^64 - 1
        assert_eq!(a.compare(&of(u64::MAX)), Ordering::Equal);
    }

    // 10^30 / 7 = 142857142857142857142857142857 (truncated), checked by hand:
    // 7 * 142857142857142857142857142857 = 999999999999999999999999999999.
    #[test]
    fn divides() {
        let mut m = of(1);
        m.mul_pow10(18);
        assert_eq!(m.div_floor(&of(7)), 142_857_142_857_142_857);
        let mut n = of(1);
        n.mul_pow10(30);
        assert_eq!(n.div_floor(&of(1_000_000_000_000)), 1_000_000_000_000_000_000);
        let mut big = of(1);
        big.shl(1000);
        let mut half = of(1);
        half.shl(940);
        assert_eq!(big.div_floor(&half), 1 << 60);
    }

    #[test]
    fn difference_is_symmetric() {
        let a = of(10);
        let b = of(3);
        assert_eq!(difference(&a, &b).compare(&of(7)), Ordering::Equal);
        assert_eq!(difference(&b, &a).compare(&of(7)), Ordering::Equal);
    }

    #[test]
    fn term_scales_both_ways() {
        // 3 * 2^-2 * 10^-1 against 5 * 2^0 * 10^0, scaled by 2^2 * 10^1: 3 against 200
        let a = term(3, -2, -1, -2, -1);
        let b = term(5, 0, 0, -2, -1);
        assert_eq!(a.compare(&of(3)), Ordering::Equal);
        assert_eq!(b.compare(&of(200)), Ordering::Equal);
    }
}
