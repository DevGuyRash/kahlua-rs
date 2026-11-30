//! Java's narrowing conversions from `double`, and the two `hashCode` methods Kahlua feeds to `Random.setSeed`.

/// Java's `(long) d` (that is `Double.longValue()`): toward zero, NaN to 0, out of range to the nearest end of
/// the range. Rust's `as` conversion is defined the same way, so this is a rename that documents the equivalence.
pub fn double_to_long(d: f64) -> i64 {
    d as i64
}

/// Java's `(int) d` (that is `Double.intValue()`). Java converts `double` to `int` directly, with the same
/// saturating rules, so this is not `double_to_long` truncated.
pub fn double_to_int(d: f64) -> i32 {
    d as i32
}

/// Java's `(short) d` (that is `Double.shortValue()`), which the JLS defines as `double` to `int` and then `int`
/// to `short`: the low 16 bits of the saturated `int`, so 65536.0 becomes 0 and 1e18 becomes -1.
pub fn double_to_short(d: f64) -> i16 {
    double_to_int(d) as i16
}

/// `Double.hashCode()`: the bits folded in half. `math.randomseed(n)` passes this to `Random.setSeed`.
///
/// The bits are `Double.doubleToLongBits`, not the raw ones, so every NaN hashes alike.
pub fn double_hash_code(d: f64) -> i32 {
    let bits = if d.is_nan() { 0x7ff8_0000_0000_0000 } else { d.to_bits() };
    (bits ^ (bits >> 32)) as u32 as i32
}

/// `String.hashCode()`: `s[0]*31^(n-1) + s[1]*31^(n-2) + ... + s[n-1]`, over UTF-16 code units, wrapping as Java's
/// `int` arithmetic does. `math.randomseed(s)` passes this to `Random.setSeed`.
pub fn string_hash_code(units: &[u16]) -> i32 {
    let mut h = 0i32;
    for &unit in units {
        h = h.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    // Worked out by hand from the JLS rules for narrowing conversions.
    #[test]
    fn narrowing_saturates_like_java() {
        assert_eq!(double_to_long(1.9), 1);
        assert_eq!(double_to_long(-1.9), -1);
        assert_eq!(double_to_long(f64::NAN), 0);
        assert_eq!(double_to_long(f64::INFINITY), i64::MAX);
        assert_eq!(double_to_long(f64::NEG_INFINITY), i64::MIN);
        assert_eq!(double_to_int(1e18), i32::MAX);
        assert_eq!(double_to_int(-1e18), i32::MIN);
        assert_eq!(double_to_int(f64::NAN), 0);
        // (short) 1e18 is (short) Integer.MAX_VALUE, whose low 16 bits are all ones
        assert_eq!(double_to_short(1e18), -1);
        assert_eq!(double_to_short(65536.0), 0);
        assert_eq!(double_to_short(-32769.0), 32767);
    }

    // "abc" hashes to 96354: 97*31^2 + 98*31 + 99 = 93217 + 3038 + 99.
    #[test]
    fn string_hash_is_javas() {
        assert_eq!(string_hash_code(&[]), 0);
        assert_eq!(string_hash_code(&[b'a' as u16]), 97);
        assert_eq!(string_hash_code(&[b'a' as u16, b'b' as u16, b'c' as u16]), 96354);
    }

    // Double.hashCode(1.0): bits 0x3ff0000000000000 folded gives 0x3ff00000.
    #[test]
    fn double_hash_is_javas() {
        assert_eq!(double_hash_code(1.0), 0x3ff0_0000);
        assert_eq!(double_hash_code(0.0), 0);
        assert_eq!(double_hash_code(-0.0), i32::MIN);
    }
}
