//! The bit twiddling fdlibm does with its `__HI` / `__LO` macros, and the two helpers (`scalbn`, `copysign`) its
//! kernels share.
//!
//! The constants keep fdlibm's own decimal spelling, which is longer than a double needs.

#![allow(clippy::excessive_precision)]

/// fdlibm's `__HI(x)`: the high 32 bits of the double, sign bit included.
pub(crate) fn hi(x: f64) -> u32 {
    (x.to_bits() >> 32) as u32
}

/// fdlibm's `__LO(x)`: the low 32 bits of the double.
pub(crate) fn lo(x: f64) -> u32 {
    x.to_bits() as u32
}

/// A double from its two halves.
pub(crate) fn from_parts(high: u32, low: u32) -> f64 {
    f64::from_bits((u64::from(high) << 32) | u64::from(low))
}

/// fdlibm's `__HI(x) = high`.
pub(crate) fn with_hi(x: f64, high: u32) -> f64 {
    from_parts(high, lo(x))
}

/// fdlibm's `__LO(x) = low`.
pub(crate) fn with_lo(x: f64, low: u32) -> f64 {
    from_parts(hi(x), low)
}

/// fdlibm's `copysign(x, y)`: the magnitude of `x` with the sign of `y`.
pub(crate) fn copysign(x: f64, y: f64) -> f64 {
    f64::from_bits((x.to_bits() & !SIGN) | (y.to_bits() & SIGN))
}

/// fdlibm's `fabs`.
pub(crate) fn fabs(x: f64) -> f64 {
    f64::from_bits(x.to_bits() & !SIGN)
}

const SIGN: u64 = 1 << 63;

const TWO54: f64 = 1.80143985094819840000e+16; /* 0x43500000, 0x00000000 */
const TWOM54: f64 = 5.55111512312578270212e-17; /* 0x3C900000, 0x00000000 */
const HUGE: f64 = 1.0e+300;
const TINY: f64 = 1.0e-300;

/// fdlibm's `scalbn(x, n)`: `x * 2^n`, computed by exponent arithmetic, with fdlibm's own handling of
/// subnormal inputs and of an `n` so large it would overflow the exponent field.
pub(crate) fn scalbn(x: f64, n: i32) -> f64 {
    let mut x = x;
    let mut hx = hi(x);
    let lx = lo(x);
    let mut k = ((hx & 0x7ff0_0000) >> 20) as i32; /* extract exponent */
    if k == 0 {
        /* 0 or subnormal x */
        if (lx | (hx & 0x7fff_ffff)) == 0 {
            return x; /* +-0 */
        }
        x *= TWO54;
        hx = hi(x);
        k = ((hx & 0x7ff0_0000) >> 20) as i32 - 54;
        if n < -50000 {
            return TINY * x; /* underflow */
        }
    }
    if k == 0x7ff {
        return x + x; /* NaN or Inf */
    }
    /* fdlibm lets this overflow and catches it below, as C does */
    k = k.wrapping_add(n);
    if k > 0x7fe {
        return HUGE * copysign(HUGE, x); /* overflow */
    }
    if k > 0 {
        /* normal result */
        return with_hi(x, (hx & 0x800f_ffff) | ((k as u32) << 20));
    }
    if k <= -54 {
        if n > 50000 {
            /* in case of integer overflow in n + k */
            return HUGE * copysign(HUGE, x); /* overflow */
        }
        return TINY * copysign(TINY, x); /* underflow */
    }
    k += 54; /* subnormal result */
    with_hi(x, (hx & 0x800f_ffff) | ((k as u32) << 20)) * TWOM54
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_round_trip() {
        for bits in [0x0u64, 0x3ff0_0000_0000_0000, 0xfff8_0000_0000_0001, 0x1] {
            let x = f64::from_bits(bits);
            assert_eq!(from_parts(hi(x), lo(x)).to_bits(), bits);
        }
    }

    // Expected values worked out by hand from the exponent field.
    #[test]
    fn scalbn_matches_powers_of_two() {
        assert_eq!(scalbn(1.0, 3), 8.0);
        assert_eq!(scalbn(1.0, -1), 0.5);
        assert_eq!(scalbn(3.0, 0), 3.0);
        assert_eq!(scalbn(0.0, 100), 0.0);
        assert_eq!(scalbn(-0.0, 100).to_bits(), (-0.0f64).to_bits());
        assert!(scalbn(f64::NAN, 1).is_nan());
        assert_eq!(scalbn(1.0, 2000), f64::INFINITY);
        assert_eq!(scalbn(-1.0, 2000), f64::NEG_INFINITY);
        assert_eq!(scalbn(1.0, -2000), 0.0);
        // 2^-1074 is the smallest subnormal; 2^-1075 rounds to zero.
        assert_eq!(scalbn(1.0, -1074), f64::from_bits(1));
        assert_eq!(scalbn(1.0, -1075), 0.0);
        // a subnormal scaled back into the normal range
        assert_eq!(scalbn(f64::from_bits(1), 1074), 1.0);
        assert_eq!(scalbn(f64::from_bits(3), 1073), 1.5);
    }

    #[test]
    fn copysign_and_fabs() {
        assert_eq!(copysign(3.0, -1.0), -3.0);
        assert_eq!(copysign(-3.0, 1.0), 3.0);
        assert_eq!(copysign(3.0, -0.0), -3.0);
        assert_eq!(fabs(-3.0), 3.0);
        assert_eq!(fabs(-0.0).to_bits(), 0.0f64.to_bits());
    }
}
