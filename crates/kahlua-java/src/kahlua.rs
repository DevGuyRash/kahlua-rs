//! Kahlua's own numeric helpers, the ones `MathLib` and `KahluaUtil` define rather than borrow from Java.
//!
//! These are quirky on purpose. `frexp` finds the exponent with `ceil(log(x)/log(2))` and then shifts a Java
//! `int` by it, so the shift count is taken modulo 32 and `frexp(1e300)` divides by 32 rather than by 2^997;
//! `ldexp` does the same. `round` goes to even. `fmod` is `v1 - floor(v1/v2)*v2`, not the IEEE remainder. A port
//! that "fixed" any of this would run Lua programs differently from the game, so none of it is fixed.

use crate::cast::{double_to_int, double_to_long};
use crate::parse::{parse_double, parse_int};
use crate::strict;

/// `KahluaUtil.isNegative`: `Double.doubleToLongBits(v) < 0`, which is false for every NaN because
/// `doubleToLongBits` collapses NaN to one positive bit pattern.
pub fn is_negative(value: f64) -> bool {
    if value.is_nan() {
        return false;
    }
    (value.to_bits() as i64) < 0
}

/// `KahluaUtil.round` and `MathLib.round`: to the nearest integer, halves to even.
pub fn round(x: f64) -> f64 {
    if x < 0.0 {
        return -round(-x);
    }
    let shifted = x + 0.5;
    let floor = shifted.floor();
    if floor == shifted {
        return floor - (double_to_long(floor) & 1) as f64;
    }
    floor
}

/// `KahluaUtil.ipow`: `base^exponent` in Java `long` arithmetic, 1 for a zero or negative exponent, wrapping on
/// overflow as the JVM does.
pub fn ipow(base: i64, exponent: i32) -> i64 {
    if exponent <= 0 {
        return 1;
    }
    let mut base = base;
    let mut exponent = exponent;
    let mut result = if exponent & 1 != 0 { base } else { 1 };
    exponent >>= 1;
    while exponent != 0 {
        base = base.wrapping_mul(base);
        if exponent & 1 != 0 {
            result = result.wrapping_mul(base);
        }
        exponent >>= 1;
    }
    result
}

/// `math.modf`: the integral and fractional parts, both carrying the sign of the argument.
pub fn modf(x: f64) -> (f64, f64) {
    let negate = is_negative(x);
    let x = if negate { -x } else { x };
    let integral = x.floor();
    let fractional = if integral.is_infinite() { 0.0 } else { x - integral };
    if negate {
        (-integral, -fractional)
    } else {
        (integral, fractional)
    }
}

/// `math.fmod`: `v1 - floor(v1/|v2|)*|v2|`, with the sign of `v1`, and NaN whenever `v1` is not finite.
pub fn fmod(v1: f64, v2: f64) -> f64 {
    if v1.is_infinite() || v1.is_nan() {
        return f64::NAN;
    }
    if v2.is_infinite() {
        return v1;
    }
    let v2 = v2.abs();
    let negate = is_negative(v1);
    let v1 = if negate { -v1 } else { v1 };
    let result = v1 - (v1 / v2).floor() * v2;
    if negate { -result } else { result }
}

/// `math.frexp`, as `MathLib` computes it: `e = ceil(log(x)/log(2))` and `m = x / (1 << (int) e)`, where the
/// shift is a Java `int` shift and so wraps at 32.
pub fn frexp(x: f64) -> (f64, f64) {
    if x.is_infinite() || x.is_nan() {
        return (x, 0.0);
    }
    let ln2_inv = 1.0 / strict::log(2.0);
    let e = (strict::log(x) * ln2_inv).ceil();
    let divisor = 1i32.wrapping_shl(double_to_int(e) as u32);
    (x / f64::from(divisor), e)
}

/// `math.ldexp`, as `MathLib` computes it: `m * (1 << (int) exponent)`, the shift again a Java `int` shift, and
/// `m` unchanged when `m + exponent` is not finite.
pub fn ldexp(m: f64, exponent: f64) -> f64 {
    let sum = m + exponent;
    if sum.is_infinite() || sum.is_nan() {
        return m;
    }
    let shift = 1i32.wrapping_shl(double_to_int(exponent) as u32);
    m * f64::from(shift)
}

/// `KahluaUtil.tonumber`: `Double.valueOf` at base 10 and `Integer.parseInt` at any other base, and when that
/// throws, a last look for a string ending in `nan` or `inf`.
///
/// Kahlua lowercases with `String.toLowerCase()`, which follows the default locale; this folds ASCII only, so a
/// JVM running in a Turkish locale would read `INF` differently from this. The radix is the caller's to check:
/// Kahlua rejects anything outside 2 to 36 before reaching here, and an out-of-range radix lands in the same
/// fallback it would in Java, since `Integer.parseInt` throws for it.
pub fn tonumber(units: &[u16], radix: u32) -> Option<f64> {
    let parsed = if radix == 10 {
        parse_double(units)
    } else {
        parse_int(units, radix).map(f64::from)
    };
    if parsed.is_some() {
        return parsed;
    }
    if ends_with_ascii_lowercase(units, b"nan") {
        return Some(f64::NAN);
    }
    if ends_with_ascii_lowercase(units, b"inf") {
        return Some(if units[0] == u16::from(b'-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    None
}

fn ends_with_ascii_lowercase(units: &[u16], word: &[u8]) -> bool {
    if units.len() < word.len() {
        return false;
    }
    units[units.len() - word.len()..]
        .iter()
        .zip(word)
        .all(|(&unit, &want)| unit < 0x80 && (unit as u8).to_ascii_lowercase() == want)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Halves go to even: 0.5 and 1.5 both round to the even neighbour.
    #[test]
    fn round_goes_to_even() {
        assert_eq!(round(0.5), 0.0);
        assert_eq!(round(1.5), 2.0);
        assert_eq!(round(2.5), 2.0);
        assert_eq!(round(3.5), 4.0);
        assert_eq!(round(-0.5), 0.0);
        assert_eq!(round(-1.5), -2.0);
        assert_eq!(round(1.4), 1.0);
        assert_eq!(round(1.6), 2.0);
        assert!(round(f64::NAN).is_nan());
    }

    // 0^0 is 1 and a negative exponent is 1, as the documentation of ipow says.
    #[test]
    fn ipow_corners() {
        assert_eq!(ipow(0, 0), 1);
        assert_eq!(ipow(5, -1), 1);
        assert_eq!(ipow(10, 3), 1000);
        assert_eq!(ipow(2, 62), 1i64 << 62);
        assert_eq!(ipow(-2, 3), -8);
    }

    #[test]
    fn modf_and_fmod_keep_the_sign() {
        assert_eq!(modf(3.25), (3.0, 0.25));
        assert_eq!(modf(-3.25), (-3.0, -0.25));
        assert_eq!(modf(f64::INFINITY), (f64::INFINITY, 0.0));
        assert_eq!(fmod(7.0, 3.0), 1.0);
        assert_eq!(fmod(-7.0, 3.0), -1.0);
        assert_eq!(fmod(7.0, -3.0), 1.0);
        assert!(fmod(f64::INFINITY, 3.0).is_nan());
        assert_eq!(fmod(3.0, f64::INFINITY), 3.0);
    }

    #[test]
    fn tonumber_falls_back_to_nan_and_inf() {
        let units = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        assert_eq!(tonumber(&units("1.5"), 10), Some(1.5));
        assert_eq!(tonumber(&units("ff"), 16), Some(255.0));
        assert!(tonumber(&units("nan"), 10).unwrap().is_nan());
        assert!(tonumber(&units("xNaN"), 10).unwrap().is_nan());
        assert_eq!(tonumber(&units("inf"), 10), Some(f64::INFINITY));
        assert_eq!(tonumber(&units("-inf"), 10), Some(f64::NEG_INFINITY));
        assert_eq!(tonumber(&units("hello"), 10), None);
        assert_eq!(tonumber(&units(""), 10), None);
    }
}
