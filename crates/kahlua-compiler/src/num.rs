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
//! The grammar `read_numeral` can hand us is narrow: `[0-9.]+` then an optional `[Ee][+-]?` then `[0-9A-Za-z_]*`.
//! Whitespace, a sign and `NaN`/`Infinity` can never reach here, so they are rejected rather than parsed.
//!
//! These belong in `kahlua-java` beside the rest of `Double.valueOf`; they live here until that crate has them.

/// `LexState.str2d`: the value of a numeral, or `None` for a malformed number.
pub(crate) fn str2d(units: &[u16]) -> Option<f64> {
    // read_numeral only ever collects ASCII, so a non-ASCII unit cannot be part of a numeral.
    let mut text = String::with_capacity(units.len());
    for &u in units {
        if u >= 0x80 {
            return None;
        }
        text.push(u as u8 as char);
    }
    if let Some(hex) = text.strip_prefix("0x") {
        // Java's Long.parseLong(s, 16): an optional sign, at least one digit, and no overflow.
        i64::from_str_radix(hex, 16).ok().map(|v| v as f64)
    } else {
        parse_double(&text)
    }
}

/// Java's `Double.parseDouble` over the forms a numeral can take: a decimal literal with an optional fraction,
/// exponent and `f`/`F`/`d`/`D` suffix, or a hexadecimal significand with a mandatory binary exponent.
fn parse_double(text: &str) -> Option<f64> {
    let b = text.as_bytes();
    let (hex, rest) = match b {
        [b'0', b'x' | b'X', rest @ ..] => (true, rest),
        _ => (false, b),
    };
    // Split off the float type suffix, which Java allows on every form.
    let rest = match rest {
        [head @ .., b'f' | b'F' | b'd' | b'D'] if hex || !head.is_empty() => head,
        _ => rest,
    };
    if hex {
        parse_hex_double(rest)
    } else {
        parse_decimal_double(rest)
    }
}

/// `Digits [. Digits] | . Digits`, then an optional `[eE][+-]?Digits`.
fn parse_decimal_double(b: &[u8]) -> Option<f64> {
    let (int, b) = take_digits(b);
    let (frac, b) = match b {
        [b'.', tail @ ..] => take_digits(tail),
        _ => (&b[..0], b),
    };
    if int.is_empty() && frac.is_empty() {
        return None;
    }
    let exp = match b {
        [] => 0,
        [b'e' | b'E', tail @ ..] => {
            let (negative, tail) = take_sign(tail);
            let (digits, tail) = take_digits(tail);
            if digits.is_empty() || !tail.is_empty() {
                return None;
            }
            // An exponent too large for an i32 saturates; the value then overflows to infinity or underflows to
            // zero anyway, exactly as Java's own clamping does.
            let magnitude: i32 = std::str::from_utf8(digits).ok()?.parse().unwrap_or(i32::MAX / 2);
            if negative { -magnitude } else { magnitude }
        }
        _ => return None,
    };
    // Rust's f64 parser rounds the exact decimal value to nearest, even, as Java's does.
    let int = std::str::from_utf8(int).ok()?;
    let frac = std::str::from_utf8(frac).ok()?;
    format!("{int}.{frac}e{exp}").parse().ok()
}

/// `HexDigits [. HexDigits] | . HexDigits`, then a mandatory `[pP][+-]?Digits`.
fn parse_hex_double(b: &[u8]) -> Option<f64> {
    let (int, b) = take_while(b, u8::is_ascii_hexdigit);
    let (frac, b) = match b {
        [b'.', tail @ ..] => take_while(tail, u8::is_ascii_hexdigit),
        _ => (&b[..0], b),
    };
    if int.is_empty() && frac.is_empty() {
        return None;
    }
    let (negative, b) = match b {
        [b'p' | b'P', tail @ ..] => take_sign(tail),
        _ => return None, // Java requires the binary exponent
    };
    let (digits, b) = take_digits(b);
    if digits.is_empty() || !b.is_empty() {
        return None;
    }
    let magnitude: i32 = std::str::from_utf8(digits).ok()?.parse().unwrap_or(i32::MAX / 2);
    let exponent = if negative { -magnitude } else { magnitude };
    Some(hex_significand_to_f64(int, frac, exponent))
}

/// `0x<int>.<frac>p<exponent>` as an f64, rounded once from the exact value.
///
/// The hexadecimal digits are an exact integer scaled by a power of two, so the value is written out as an exact
/// decimal and handed to Rust's correctly rounding parser. That keeps the one rounding step Java performs.
fn hex_significand_to_f64(int: &[u8], frac: &[u8], exponent: i32) -> f64 {
    let mut digits: Vec<u8> = vec![0]; // most significant decimal digit first
    let mut nonzero = false;
    for &d in int.iter().chain(frac) {
        let value = (d as char).to_digit(16).unwrap_or(0);
        nonzero |= value != 0;
        decimal_mul_add(&mut digits, 16, value);
    }
    if !nonzero {
        return 0.0;
    }
    // The value is `digits * 2^exponent2`.
    let exponent2 = exponent.saturating_sub(4 * frac.len() as i32);
    // Bound the work: beyond these the value is certainly infinite or certainly below half of the smallest
    // subnormal, so no rounding decision is left to make.
    let magnitude = exponent2 as i64 + 4 * (int.len() + frac.len()) as i64;
    if magnitude > 1200 {
        return f64::INFINITY;
    }
    if magnitude < -1200 {
        return 0.0;
    }
    let mut point = 0i32; // decimal digits that belong after the point
    if exponent2 >= 0 {
        for _ in 0..exponent2 {
            decimal_mul_add(&mut digits, 2, 0);
        }
    } else {
        for _ in 0..-exponent2 {
            decimal_mul_add(&mut digits, 5, 0);
        }
        point = -exponent2;
    }
    let mut text = String::with_capacity(digits.len() + 16);
    for d in &digits {
        text.push((b'0' + d) as char);
    }
    text.push_str("e-");
    text.push_str(&point.to_string());
    text.parse().unwrap_or(f64::INFINITY)
}

/// `digits = digits * factor + addend`, over decimal digits held most significant first.
fn decimal_mul_add(digits: &mut Vec<u8>, factor: u32, addend: u32) {
    let mut carry = addend;
    for d in digits.iter_mut().rev() {
        let value = u32::from(*d) * factor + carry;
        *d = (value % 10) as u8;
        carry = value / 10;
    }
    while carry > 0 {
        digits.insert(0, (carry % 10) as u8);
        carry /= 10;
    }
}

fn take_digits(b: &[u8]) -> (&[u8], &[u8]) {
    take_while(b, u8::is_ascii_digit)
}

fn take_while(b: &[u8], mut keep: impl FnMut(&u8) -> bool) -> (&[u8], &[u8]) {
    let end = b.iter().position(|c| !keep(c)).unwrap_or(b.len());
    b.split_at(end)
}

fn take_sign(b: &[u8]) -> (bool, &[u8]) {
    match b {
        [b'-', tail @ ..] => (true, tail),
        [b'+', tail @ ..] => (false, tail),
        _ => (false, b),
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
        // Java's Double.parseDouble takes no leading sign from the lexer and no whitespace.
        assert_eq!(d(" 1"), None);
        assert_eq!(d("-1"), None);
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
        assert_eq!(d("0X1"), None);
        assert_eq!(d("0X1p"), None);
    }
}
