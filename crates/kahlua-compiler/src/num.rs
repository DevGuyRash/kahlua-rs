//! Number literals exactly as Kahlua's `LexState.str2d` reads them:
//!
//! ```java
//! if (str.startsWith("0x")) d = Long.parseLong(str.substring(2), 16);
//! else                      d = Double.parseDouble(str);
//! ```
//!
//! So a literal is read by Java's `Long.parseLong` with radix 16 or by Java's `Double.parseDouble`, and anything
//! either of them rejects is a malformed number. This is not Lua 5.1's `luaO_str2d`; `lib.rs`'s tests and the
//! report list where the two part.
//!
//! Both of those live in `kahlua-java`, beside the rest of Java's number grammar.

/// `0x`, as `String.startsWith` matches it: lowercase, and nowhere but the front.
const HEX_PREFIX: [u16; 2] = [b'0' as u16, b'x' as u16];

/// `LexState.str2d`: the value of a numeral, or `None` for a malformed number.
///
/// The grammar `read_numeral` can hand this is narrow: `[0-9.]+` then an optional `[Ee][+-]?` then
/// `[0-9A-Za-z_]*`. Java's own parsers take more than that (surrounding whitespace, a leading sign, `NaN` and
/// `Infinity`), and they are asked here exactly as Kahlua asks them, so the lexer alone decides what reaches them.
pub(crate) fn str2d(units: &[u16]) -> Option<f64> {
    match units.strip_prefix(&HEX_PREFIX) {
        Some(hex) => kahlua_java::parse_long(hex, 16).map(|value| value as f64),
        None => kahlua_java::parse_double(units),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Option<f64> {
        let units: Vec<u16> = s.encode_utf16().collect();
        str2d(&units)
    }

    #[test]
    fn decimal_literals_read_as_java_reads_them() {
        assert_eq!(d("0"), Some(0.0));
        assert_eq!(d("1"), Some(1.0));
        assert_eq!(d("12.25"), Some(12.25));
        assert_eq!(d(".5"), Some(0.5));
        assert_eq!(d("5."), Some(5.0));
        assert_eq!(d("1e3"), Some(1000.0));
        assert_eq!(d("1E-3"), Some(0.001));
        assert_eq!(d("1e+3"), Some(1000.0));
        // Java's float type suffixes are part of Double.parseDouble's grammar.
        assert_eq!(d("1d"), Some(1.0));
        assert_eq!(d("1f"), Some(1.0));
        assert_eq!(d("1.5D"), Some(1.5));
        // An exponent beyond the range of a double is infinity, not an error.
        assert_eq!(d("1e400"), Some(f64::INFINITY));
        assert_eq!(d("1e-400"), Some(0.0));
        // The shortest double that is not exactly representable still rounds as Java rounds it.
        assert_eq!(d("0.1"), Some(0.1));
        assert_eq!(d("9007199254740993"), Some(9007199254740992.0));
    }

    #[test]
    fn malformed_literals_are_rejected() {
        assert_eq!(d("1e"), None);
        assert_eq!(d("1e+"), None);
        assert_eq!(d("1.2.3"), None);
        assert_eq!(d("1abc"), None);
        assert_eq!(d("_1"), None);
        assert_eq!(d("1_000"), None);
        assert_eq!(d("."), None);
        assert_eq!(d(""), None);
        // Java's Double.parseDouble trims whitespace and takes a sign; the lexer can hand it neither.
        assert_eq!(d(" 1 "), Some(1.0));
        assert_eq!(d("-1"), Some(-1.0));
        assert_eq!(d("NaN").map(f64::is_nan), Some(true));
        assert_eq!(d("-Infinity"), Some(f64::NEG_INFINITY));
    }

    #[test]
    fn hexadecimal_literals_go_through_long_parse_long() {
        assert_eq!(d("0x0"), Some(0.0));
        assert_eq!(d("0xff"), Some(255.0));
        assert_eq!(d("0xFF"), Some(255.0));
        assert_eq!(d("0x7fffffffffffffff"), Some(9223372036854775807f64));
        // Overflowing a signed long is a malformed number in Kahlua, where Lua 5.1 wraps with strtoul.
        assert_eq!(d("0xffffffffffffffff"), None);
        assert_eq!(d("0x"), None);
        assert_eq!(d("0xg"), None);
        // Lowercase 0x never reaches the hexadecimal float parser, so a binary exponent is malformed.
        assert_eq!(d("0x1p4"), None);
    }

    #[test]
    fn an_uppercase_hexadecimal_float_goes_through_double_parse_double() {
        // "0X..." misses startsWith("0x"), so Java's hexadecimal floating point grammar applies.
        assert_eq!(d("0X1p4"), Some(16.0));
        assert_eq!(d("0X1.8p1"), Some(3.0));
        assert_eq!(d("0X10P-4"), Some(1.0));
        assert_eq!(d("0X.8p1"), Some(1.0));
        assert_eq!(d("0X0p0"), Some(0.0));
        assert_eq!(d("0X1p1024"), Some(f64::INFINITY));
        assert_eq!(d("0X1p-1074"), Some(f64::from_bits(1)));
        assert_eq!(d("0X1p-1075"), Some(0.0));
        // Rounding to nearest, even, from the exact value: 2^53 + 1 rounds down, 2^53 + 3 rounds up.
        assert_eq!(d("0X20000000000001p0"), Some(9007199254740992.0));
        assert_eq!(d("0X20000000000003p0"), Some(9007199254740996.0));
        // A hexadecimal significand without a binary exponent is malformed, as it is in Java.
        assert_eq!(d("0X10"), None);
        assert_eq!(d("0X1p"), None);
    }

    /// The literals `read_numeral` can actually hand to Java's parser, worked out by hand. Of a hexadecimal
    /// float it can only ever deliver `0X<hex digits>p<digits>`: the first loop takes digits and points, so a
    /// point after the `X` ends the token, and only an `Ee` exponent may carry a sign.
    #[test]
    fn the_literals_the_lexer_can_reach() {
        assert_eq!(d("0X1p4"), Some(16.0)); // 1 * 2^4
        assert_eq!(d("0X10p0"), Some(16.0)); // 0x10
        assert_eq!(d("0XFFp8"), Some(65280.0)); // 255 * 256
        assert_eq!(d("0X1p1024"), Some(f64::INFINITY)); // one past the largest exponent
        assert_eq!(d("0X1fffffffffffffp0"), Some(9007199254740991.0)); // 2^53 - 1, exactly held
        assert_eq!(d("1e3d"), Some(1000.0));
        assert_eq!(d("1.5F"), Some(1.5));
        assert_eq!(d("5e-324"), Some(f64::from_bits(1))); // the smallest subnormal
        assert_eq!(d("2.2250738585072014e-308"), Some(f64::MIN_POSITIVE)); // the smallest normal
        assert_eq!(d("1e308"), Some(1e308));
        assert_eq!(d("0x7fffffffffffffff"), Some(9223372036854775808.0)); // the long rounds on its way
        assert_eq!(d("0x10"), Some(16.0));
        // A point or a signed binary exponent cuts the token, so these never reach the parser whole.
        assert_eq!(d("0X1"), None); // a hexadecimal significand without Java's mandatory binary exponent
        assert_eq!(d("0X1p"), None);
    }
}
