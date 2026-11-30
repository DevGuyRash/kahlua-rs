//! `java.util.Random`, bit for bit.
//!
//! Kahlua's `RandomLib` hands Lua a `java.util.Random` object: `newrandom()` makes one, `math.random` calls
//! `nextDouble` or `nextInt(bound)` on it, and `math.randomseed(v)` calls `setSeed(v.hashCode())`. Any program
//! that seeds a generator and expects a known sequence depends on this exact arithmetic: a 48-bit linear
//! congruential generator, the top bits of each step, and the Marsaglia polar method for `nextGaussian` over
//! `StrictMath.log` and `StrictMath.sqrt`.

use crate::strict;

const MULTIPLIER: u64 = 0x5_deec_e66d;
const ADDEND: u64 = 0xb;
const MASK: u64 = (1 << 48) - 1;
/// `java.util.Random.DOUBLE_UNIT`, 2^-53.
const DOUBLE_UNIT: f64 = 1.0 / (1u64 << 53) as f64;

/// The state `new Random()` draws on: a `long` the JVM multiplies for each generator it creates.
///
/// `java.util.Random` keeps one of these per JVM and exclusive-ors it with `System.nanoTime()`. Both halves are
/// arguments here, so a host that wants the same sequence twice can give the same clock reading twice.
pub struct SeedUniquifier {
    state: i64,
}

impl SeedUniquifier {
    /// The value a fresh JVM starts from.
    pub const START: SeedUniquifier = SeedUniquifier {
        state: 8_682_522_807_148_012,
    };

    /// Multiplies the state and returns it, as `Random.seedUniquifier()` does.
    pub fn advance(&mut self) -> i64 {
        self.state = self.state.wrapping_mul(1_181_783_497_276_652_981);
        self.state
    }
}

/// A `java.util.Random`.
pub struct Random {
    /// The 48 bits of generator state, already scrambled.
    seed: u64,
    /// `nextGaussian` makes two values at a time and keeps the second.
    next_gaussian: Option<f64>,
}

impl Random {
    /// `new Random(long seed)`.
    pub fn new(seed: i64) -> Random {
        Random {
            seed: scramble(seed),
            next_gaussian: None,
        }
    }

    /// `new Random()`: `seedUniquifier() ^ System.nanoTime()`.
    pub fn from_clock(uniquifier: &mut SeedUniquifier, nano_time: i64) -> Random {
        Random::new(uniquifier.advance() ^ nano_time)
    }

    /// `setSeed(long)`, which also throws away the cached second gaussian.
    pub fn set_seed(&mut self, seed: i64) {
        self.seed = scramble(seed);
        self.next_gaussian = None;
    }

    /// `next(int bits)`: one step of the generator, keeping its top `bits` bits.
    pub fn next_bits(&mut self, bits: u32) -> i32 {
        debug_assert!((1..=32).contains(&bits));
        self.seed = self.seed.wrapping_mul(MULTIPLIER).wrapping_add(ADDEND) & MASK;
        (self.seed >> (48 - bits)) as i32
    }

    /// `nextInt()`.
    pub fn next_int(&mut self) -> i32 {
        self.next_bits(32)
    }

    /// `nextInt(int bound)`, or `None` where Java throws `IllegalArgumentException` for a bound that is not
    /// positive.
    ///
    /// A power-of-two bound takes the top bits of one step; any other bound takes a remainder and draws again
    /// when the draw came from the short tail of the range, so that every value is equally likely.
    pub fn next_int_bound(&mut self, bound: i32) -> Option<i32> {
        if bound <= 0 {
            return None;
        }
        let mut r = self.next_bits(31);
        let m = bound - 1;
        if bound & m == 0 {
            // bound is a power of two
            r = ((i64::from(bound) * i64::from(r)) >> 31) as i32;
        } else {
            let mut u = r;
            loop {
                r = u % bound;
                if u.wrapping_sub(r).wrapping_add(m) >= 0 {
                    break;
                }
                u = self.next_bits(31);
            }
        }
        Some(r)
    }

    /// `nextLong()`.
    pub fn next_long(&mut self) -> i64 {
        let high = i64::from(self.next_bits(32)) << 32;
        high.wrapping_add(i64::from(self.next_bits(32)))
    }

    /// `nextBoolean()`.
    pub fn next_boolean(&mut self) -> bool {
        self.next_bits(1) != 0
    }

    /// `nextDouble()`, in `[0, 1)`.
    pub fn next_double(&mut self) -> f64 {
        let high = i64::from(self.next_bits(26)) << 27;
        let low = i64::from(self.next_bits(27));
        (high + low) as f64 * DOUBLE_UNIT
    }

    /// `nextFloat()`, in `[0, 1)`.
    pub fn next_float(&mut self) -> f32 {
        self.next_bits(24) as f32 / (1u32 << 24) as f32
    }

    /// `nextGaussian()`: mean 0, standard deviation 1, by the polar method.
    pub fn next_gaussian(&mut self) -> f64 {
        if let Some(value) = self.next_gaussian.take() {
            return value;
        }
        let mut v1;
        let mut v2;
        let mut s;
        loop {
            v1 = 2.0 * self.next_double() - 1.0;
            v2 = 2.0 * self.next_double() - 1.0;
            s = v1 * v1 + v2 * v2;
            if s < 1.0 && s != 0.0 {
                break;
            }
        }
        let multiplier = strict::sqrt(-2.0 * strict::log(s) / s);
        self.next_gaussian = Some(v2 * multiplier);
        v1 * multiplier
    }
}

/// `Random.initialScramble`.
fn scramble(seed: i64) -> u64 {
    (seed as u64 ^ MULTIPLIER) & MASK
}

#[cfg(test)]
mod tests {
    use super::*;

    // The first value of Random(0).nextInt() is -1155484576; this is the arithmetic that gives it:
    // seed = (0 ^ 0x5DEECE66D) = 25214903917, then seed = (seed * 0x5DEECE66D + 0xB) & (2^48 - 1).
    #[test]
    fn first_step_by_hand() {
        let seed = (25_214_903_917u64.wrapping_mul(0x5_deec_e66d).wrapping_add(0xb)) & MASK;
        let expected = (seed >> 16) as i32;
        let mut r = Random::new(0);
        assert_eq!(r.next_int(), expected);
    }

    #[test]
    fn bound_must_be_positive() {
        let mut r = Random::new(1);
        assert_eq!(r.next_int_bound(0), None);
        assert_eq!(r.next_int_bound(-5), None);
        // a bound of 1 can only give 0
        assert_eq!(r.next_int_bound(1), Some(0));
    }

    #[test]
    fn set_seed_restarts_the_sequence() {
        let mut a = Random::new(42);
        let first = a.next_int();
        a.next_int();
        a.set_seed(42);
        assert_eq!(a.next_int(), first);
    }

    #[test]
    fn uniquifier_starts_where_the_jvm_does() {
        let mut u = SeedUniquifier::START;
        assert_eq!(
            u.advance(),
            8_682_522_807_148_012i64.wrapping_mul(1_181_783_497_276_652_981)
        );
    }
}
