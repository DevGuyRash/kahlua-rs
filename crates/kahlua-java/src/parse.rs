//! `Double.valueOf(String)`, `Integer.parseInt(String, int)` and `Long.parseLong(String, int)`.
//!
//! The grammar is Java's, which is wider than Lua's: surrounding whitespace is trimmed, `NaN` and `Infinity` are
//! words, hex floats such as `0x1.8p3` are numbers, and a trailing `d`, `D`, `f` or `F` is allowed and *ignored*
//! (`Double.parseDouble("1.1f")` is the double 1.1, not the float widened). Anything Java rejects with
//! `NumberFormatException` is `None` here.
//!
//! Input is UTF-16 code units because a Kahlua string is a Java string. Only ASCII digits count in a double:
//! Java matches the significand with `\p{Digit}` and `\p{XDigit}`, which are the ASCII classes. `parseInt` is
//! the exception, since it reads digits with `Character.digit`, which knows every Unicode decimal digit.
//!
//! Decimal to binary rounding is left to the standard library's own correctly rounded conversion. Both it and
//! `FloatingDecimal` implement the same IEEE 754 operation, round-to-nearest-even on the exact decimal value, so
//! the results agree by specification rather than by luck. The grammar, the exponent limits and the hex floats
//! are all done here.

use crate::digits::char_digit;

const PLUS: u16 = b'+' as u16;
const MINUS: u16 = b'-' as u16;
const POINT: u16 = b'.' as u16;
const ZERO: u16 = b'0' as u16;
const NINE: u16 = b'9' as u16;

/// `Double.valueOf(String)` / `Double.parseDouble(String)`.
pub fn parse_double(units: &[u16]) -> Option<f64> {
    let trimmed = trim(units);
    if trimmed.is_empty() {
        return None;
    }
    let (negative, rest) = match trimmed[0] {
        PLUS => (false, &trimmed[1..]),
        MINUS => (true, &trimmed[1..]),
        _ => (false, trimmed),
    };
    if rest.is_empty() {
        return None;
    }
    match rest[0] {
        c if c == b'N' as u16 => {
            if same_ascii(rest, b"NaN") {
                Some(f64::NAN)
            } else {
                None
            }
        }
        c if c == b'I' as u16 => {
            if same_ascii(rest, b"Infinity") {
                Some(if negative { f64::NEG_INFINITY } else { f64::INFINITY })
            } else {
                None
            }
        }
        ZERO if rest.len() > 1 && (rest[1] == b'x' as u16 || rest[1] == b'X' as u16) => parse_hex(negative, &rest[2..]),
        _ => parse_decimal(negative, rest),
    }
}

/// `String.trim()`: drops leading and trailing code units up to and including U+0020.
fn trim(units: &[u16]) -> &[u16] {
    let mut start = 0;
    let mut end = units.len();
    while start < end && units[start] <= 0x20 {
        start += 1;
    }
    while end > start && units[end - 1] <= 0x20 {
        end -= 1;
    }
    &units[start..end]
}

fn same_ascii(units: &[u16], word: &[u8]) -> bool {
    units.len() == word.len() && units.iter().zip(word).all(|(&u, &w)| u == u16::from(w))
}

fn is_digit(unit: u16) -> bool {
    (ZERO..=NINE).contains(&unit)
}

/// One optional `d`, `D`, `f` or `F`, and then the end of the string.
fn suffix_then_end(s: &[u16], at: usize) -> bool {
    if at == s.len() {
        return true;
    }
    if at + 1 != s.len() {
        return false;
    }
    let c = s[at];
    c == b'f' as u16 || c == b'F' as u16 || c == b'd' as u16 || c == b'D' as u16
}

/// `Digits . Digits? ExponentPart? Suffix?` and its variants, with the sign already taken off.
fn parse_decimal(negative: bool, s: &[u16]) -> Option<f64> {
    let mut digits: Vec<u8> = Vec::with_capacity(s.len());
    let mut fraction_digits = 0i64;
    let mut seen_point = false;
    let mut seen_digit = false;
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if is_digit(c) {
            digits.push((c - ZERO) as u8);
            if seen_point {
                fraction_digits += 1;
            }
            seen_digit = true;
        } else if c == POINT {
            if seen_point {
                return None;
            }
            seen_point = true;
        } else {
            break;
        }
        i += 1;
    }
    if !seen_digit {
        return None;
    }

    let mut exponent = 0i64;
    if i < s.len() && (s[i] == b'e' as u16 || s[i] == b'E' as u16) {
        i += 1;
        let mut negative_exponent = false;
        if i < s.len() && (s[i] == PLUS || s[i] == MINUS) {
            negative_exponent = s[i] == MINUS;
            i += 1;
        }
        let first = i;
        while i < s.len() && is_digit(s[i]) {
            exponent = exponent.saturating_mul(10).saturating_add(i64::from(s[i] - ZERO));
            i += 1;
        }
        if i == first {
            return None;
        }
        if negative_exponent {
            exponent = -exponent;
        }
    }
    if !suffix_then_end(s, i) {
        return None;
    }
    Some(from_decimal(
        negative,
        &digits,
        exponent.saturating_sub(fraction_digits),
    ))
}

/// The value of `digits * 10^exponent`, correctly rounded.
fn from_decimal(negative: bool, digits: &[u8], exponent: i64) -> f64 {
    let mut first = 0;
    while first < digits.len() && digits[first] == 0 {
        first += 1;
    }
    let mut last = digits.len();
    let mut trailing = 0i64;
    while last > first && digits[last - 1] == 0 {
        last -= 1;
        trailing += 1;
    }
    let significant = &digits[first..last];
    if significant.is_empty() {
        return signed(negative, 0.0);
    }
    let mut exponent = exponent.saturating_add(trailing);
    // The value lies in [10^(net-1), 10^net), which settles the extremes outright and keeps the exponent small
    // enough afterwards that no library's own exponent clamp can be reached.
    let net = exponent.saturating_add(significant.len() as i64);
    if net > 400 {
        return signed(negative, f64::INFINITY);
    }
    if net < -400 {
        return signed(negative, 0.0);
    }

    // No binary midpoint between two doubles needs more than 768 decimal digits to be told apart, so beyond 800
    // digits a single nonzero digit standing for "there is more" rounds the same way as the whole tail.
    const KEEP: usize = 800;
    let keep = significant.len().min(KEEP);
    let mut text = String::with_capacity(keep + 24);
    for &d in &significant[..keep] {
        text.push(char::from(b'0' + d));
    }
    if significant.len() > keep {
        exponent = exponent.saturating_add((significant.len() - keep) as i64);
        if significant[keep..].iter().any(|&d| d != 0) {
            text.push('1');
            exponent -= 1;
        }
    }
    text.push('e');
    text.push_str(&exponent.to_string());
    let parsed = text.parse::<f64>();
    debug_assert!(parsed.is_ok(), "built an unparseable number: {text}");
    signed(negative, parsed.unwrap_or(0.0))
}

fn signed(negative: bool, value: f64) -> f64 {
    if negative { -value } else { value }
}

/// `0x` `HexDigits` `.`? `p` `SignedInteger` `Suffix?`, with the sign and the `0x` already taken off.
///
/// Java matches this with a regular expression, so the shape is strict: the `p` exponent is required, at least
/// one hex digit must appear on one side of the point or the other, and only one suffix letter may follow.
fn parse_hex(negative: bool, s: &[u16]) -> Option<f64> {
    let mut mantissa = 0u64;
    let mut sticky = false;
    let mut dropped = 0i64;
    let mut count = 0usize;
    let mut after_point = 0i64;
    let mut i = 0;
    while i < s.len() {
        match hex_value(s[i]) {
            Some(d) => {
                push_hex(&mut mantissa, &mut sticky, &mut dropped, d);
                count += 1;
                i += 1;
            }
            None => break,
        }
    }
    if i < s.len() && s[i] == POINT {
        i += 1;
        while i < s.len() {
            match hex_value(s[i]) {
                Some(d) => {
                    push_hex(&mut mantissa, &mut sticky, &mut dropped, d);
                    count += 1;
                    after_point += 4;
                    i += 1;
                }
                None => break,
            }
        }
    }
    if count == 0 {
        return None;
    }
    if i >= s.len() || (s[i] != b'p' as u16 && s[i] != b'P' as u16) {
        return None;
    }
    i += 1;
    let mut negative_exponent = false;
    if i < s.len() && (s[i] == PLUS || s[i] == MINUS) {
        negative_exponent = s[i] == MINUS;
        i += 1;
    }
    let first = i;
    let mut exponent = 0i64;
    while i < s.len() && is_digit(s[i]) {
        exponent = exponent.saturating_mul(10).saturating_add(i64::from(s[i] - ZERO));
        i += 1;
    }
    if i == first {
        return None;
    }
    if negative_exponent {
        exponent = -exponent;
    }
    if !suffix_then_end(s, i) {
        return None;
    }
    if mantissa == 0 {
        return Some(signed(negative, 0.0));
    }
    let scale = exponent.saturating_add(dropped).saturating_sub(after_point);
    Some(signed(negative, from_binary(mantissa, sticky, scale)))
}

fn hex_value(unit: u16) -> Option<u32> {
    match unit {
        c if (ZERO..=NINE).contains(&c) => Some(u32::from(c - ZERO)),
        c if (b'a' as u16..=b'f' as u16).contains(&c) => Some(u32::from(c - b'a' as u16) + 10),
        c if (b'A' as u16..=b'F' as u16).contains(&c) => Some(u32::from(c - b'A' as u16) + 10),
        _ => None,
    }
}

/// Appends a hex digit to the mantissa, or, once the mantissa is full, remembers only that something nonzero was
/// there. Keeping 60 bits leaves a guard bit and more over the 53 a double holds.
fn push_hex(mantissa: &mut u64, sticky: &mut bool, dropped: &mut i64, d: u32) {
    if *mantissa >> 60 != 0 {
        if d != 0 {
            *sticky = true;
        }
        *dropped += 4;
    } else {
        *mantissa = (*mantissa << 4) | u64::from(d);
    }
}

/// The double nearest `mantissa * 2^scale` (plus a residue below `2^scale` when `sticky`), halves to even.
fn from_binary(mantissa: u64, sticky: bool, scale: i64) -> f64 {
    debug_assert!(mantissa != 0);
    let bits = 64 - i64::from(mantissa.leading_zeros());
    let leading = scale.saturating_add(bits - 1);
    if leading > 1024 {
        return f64::INFINITY;
    }
    if leading < -1080 {
        return 0.0;
    }
    let drop = (bits - 53).max(-1074 - scale);
    if drop > 64 {
        // below half of the smallest subnormal
        return 0.0;
    }
    let (mut keep, mut exponent) = if drop <= 0 {
        // every bit fits and the exponent is in range, so the value is exact
        (mantissa << (-drop) as u32, scale + drop)
    } else {
        let drop = drop as u32;
        let wide = u128::from(mantissa);
        let rest = wide & ((1u128 << drop) - 1);
        let half = 1u128 << (drop - 1);
        let mut keep = (wide >> drop) as u64;
        if rest > half || (rest == half && (sticky || keep & 1 == 1)) {
            keep += 1;
        }
        (keep, scale + i64::from(drop))
    };
    if keep >> 53 != 0 {
        keep >>= 1;
        exponent += 1;
    }
    if keep < 1 << 52 {
        // subnormal, which only happens with exponent == -1074
        return f64::from_bits(keep);
    }
    let field = exponent + 1075;
    if field >= 0x7ff {
        return f64::INFINITY;
    }
    f64::from_bits(((field as u64) << 52) | (keep - (1 << 52)))
}

/// `Integer.parseInt(String, int radix)`.
pub fn parse_int(units: &[u16], radix: u32) -> Option<i32> {
    if !(2..=36).contains(&radix) || units.is_empty() {
        return None;
    }
    let (negative, body) = split_sign(units);
    if body.is_empty() {
        return None;
    }
    let limit = if negative { i32::MIN } else { -i32::MAX };
    let radix32 = radix as i32;
    let multmin = limit / radix32;
    let mut result = 0i32;
    for &unit in body {
        let digit = char_digit(unit, radix)? as i32;
        if result < multmin {
            return None;
        }
        let scaled = result.checked_mul(radix32);
        debug_assert!(scaled.is_some());
        result = scaled?;
        if result < limit + digit {
            return None;
        }
        result -= digit;
    }
    Some(if negative { result } else { -result })
}

/// `Long.parseLong(String, int radix)`, which the compiler needs for `0x` number literals.
pub fn parse_long(units: &[u16], radix: u32) -> Option<i64> {
    if !(2..=36).contains(&radix) || units.is_empty() {
        return None;
    }
    let (negative, body) = split_sign(units);
    if body.is_empty() {
        return None;
    }
    let limit = if negative { i64::MIN } else { -i64::MAX };
    let radix64 = i64::from(radix);
    let multmin = limit / radix64;
    let mut result = 0i64;
    for &unit in body {
        let digit = i64::from(char_digit(unit, radix)?);
        if result < multmin {
            return None;
        }
        let scaled = result.checked_mul(radix64);
        debug_assert!(scaled.is_some());
        result = scaled?;
        if result < limit + digit {
            return None;
        }
        result -= digit;
    }
    Some(if negative { result } else { -result })
}

fn split_sign(units: &[u16]) -> (bool, &[u16]) {
    match units[0] {
        MINUS => (true, &units[1..]),
        PLUS => (false, &units[1..]),
        _ => (false, units),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Option<f64> {
        parse_double(&s.encode_utf16().collect::<Vec<u16>>())
    }

    fn i(s: &str, radix: u32) -> Option<i32> {
        parse_int(&s.encode_utf16().collect::<Vec<u16>>(), radix)
    }

    // The grammar in the Double.valueOf documentation, case by case.
    #[test]
    fn accepts_javas_grammar() {
        assert_eq!(p("1"), Some(1.0));
        assert_eq!(p("1."), Some(1.0));
        assert_eq!(p(".5"), Some(0.5));
        assert_eq!(p("+1.5e2"), Some(150.0));
        assert_eq!(p("  -2.5\t"), Some(-2.5));
        assert_eq!(p("1.1f"), Some(1.1));
        assert_eq!(p("0x1.8p3"), Some(12.0));
        assert_eq!(p("NaN").map(f64::is_nan), Some(true));
        assert_eq!(p("-Infinity"), Some(f64::NEG_INFINITY));
        assert_eq!(p("-0.0").map(f64::to_bits), Some((-0.0f64).to_bits()));
    }

    #[test]
    fn rejects_what_java_rejects() {
        for s in [
            "", " ", ".", "-", "+", "1e", "1e+", "e5", "1.2.3", "0x", "0x1", "0xp3", "1,5", "1_000", "nan", "inf",
            "infinity", "--1", "1 2", "1fd", "\u{a0}1",
        ] {
            assert_eq!(p(s), None, "{s:?} should not parse");
        }
        // an unpaired surrogate is not a digit
        assert_eq!(parse_double(&[0xd83d]), None);
    }

    #[test]
    fn hex_floats_round_half_to_even() {
        // 0x1.00000000000008p0 is exactly halfway between 1 and the next double, so it goes to 1
        assert_eq!(p("0x1.00000000000008p0"), Some(1.0));
        // one bit further up and it goes to the next double
        assert_eq!(p("0x1.00000000000018p0"), Some(1.0000000000000004));
        assert_eq!(p("0x1p-1074"), Some(f64::from_bits(1)));
        assert_eq!(p("0x1p-1075"), Some(0.0));
        assert_eq!(p("0x1.8p-1075"), Some(f64::from_bits(1)));
        assert_eq!(p("0x1p1024"), Some(f64::INFINITY));
        assert_eq!(p("0x1.fffffffffffffp1023"), Some(f64::MAX));
    }

    #[test]
    fn integers_and_their_limits() {
        assert_eq!(i("0", 10), Some(0));
        assert_eq!(i("-0", 10), Some(0));
        assert_eq!(i("2147483647", 10), Some(i32::MAX));
        assert_eq!(i("2147483648", 10), None);
        assert_eq!(i("-2147483648", 10), Some(i32::MIN));
        assert_eq!(i("-2147483649", 10), None);
        assert_eq!(i("ff", 16), Some(255));
        assert_eq!(i("FF", 16), Some(255));
        assert_eq!(i("zz", 36), Some(1295));
        assert_eq!(i(" 1", 10), None);
        assert_eq!(i("1", 1), None);
        assert_eq!(i("1", 37), None);
        let long = "9223372036854775807".encode_utf16().collect::<Vec<u16>>();
        assert_eq!(parse_long(&long, 10), Some(i64::MAX));
    }
}
