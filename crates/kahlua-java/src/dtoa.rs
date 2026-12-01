//! `Double.toString(double)`, and Kahlua's `numberToString` on top of it.
//!
//! Since JDK 19 `Double.toString` is specified, not merely described, and the specification is Raffaello
//! Giulietti's: of all the decimals that read back as the double, take the shortest; of those, the one closest to
//! the double; of two equally close, the one whose significand is even. One extra clause matters at the bottom of
//! the range: when the shortest length is below 2, decimals of length 1 *and* 2 are considered together, which is
//! why `Double.MIN_VALUE` prints as `4.9E-324` and not as `5E-324`.
//!
//! This finds that decimal directly from the definition, with exact integer arithmetic, rather than through a
//! table-driven shortest-decimal algorithm: a double is `m * 2^e`, its rounding interval has exact integer
//! bounds, and "is this decimal inside the interval" and "which of these two decimals is closer" are then exact
//! comparisons of big integers. It is slower than Schubfach by a good margin and much easier to be sure of, and
//! `numberToString` sends every integral value below 1e14 down a path that never comes here.

use core::cmp::Ordering;
use core::fmt::Write;

use crate::big::{Big, difference, term};

/// The most bytes [`write_number`] or [`write_double`] writes. Java's longest `Double.toString` is
/// `-2.2250738585072014E-308`, 24 bytes; Kahlua's long form and the plain decimal layouts are
/// shorter, and `writes_within_the_buffer` holds every shape to this.
pub const MAX_NUMBER_TEXT: usize = 32;

/// A fixed ASCII buffer, so a number is rendered without allocating. Every layout here writes
/// ASCII and nothing here writes past [`MAX_NUMBER_TEXT`].
struct Buffer<'a> {
    out: &'a mut [u8; MAX_NUMBER_TEXT],
    len: usize,
}

impl Write for Buffer<'_> {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let end = self.len + text.len();
        let room = self.out.get_mut(self.len..end).ok_or(core::fmt::Error)?;
        room.copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// The decimal digits of `n`, written into `digits` from the right; returns where they start.
fn digits_of(n: u64, digits: &mut [u8; 20]) -> usize {
    let mut n = n;
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            return at;
        }
    }
}

const FRAC_BITS: u32 = 52;
const FRAC_MASK: u64 = (1 << FRAC_BITS) - 1;
const HIDDEN: u64 = 1 << FRAC_BITS;
const EXP_MASK: i32 = 0x7ff;
/// Doubles carry at most 17 significant decimal digits.
const MAX_DIGITS: i32 = 17;

/// `Double.toString(double)`.
pub fn double_to_string(d: f64) -> String {
    let mut text = [0u8; MAX_NUMBER_TEXT];
    let len = write_double(d, &mut text);
    owned(&text, len)
}

/// `Double.toString(double)` into a caller's buffer. Returns how many bytes it wrote, all ASCII.
pub fn write_double(d: f64, out: &mut [u8; MAX_NUMBER_TEXT]) -> usize {
    let bits = d.to_bits();
    let negative = bits >> 63 != 0;
    let exp_field = ((bits >> FRAC_BITS) as i32) & EXP_MASK;
    let frac = bits & FRAC_MASK;

    let mut buffer = Buffer { out, len: 0 };
    let written = if exp_field == EXP_MASK {
        if frac != 0 {
            buffer.write_str("NaN")
        } else if negative {
            buffer.write_str("-Infinity")
        } else {
            buffer.write_str("Infinity")
        }
    } else if exp_field == 0 && frac == 0 {
        buffer.write_str(if negative { "-0.0" } else { "0.0" })
    } else {
        let (m, e) = if exp_field == 0 {
            (frac, -1074)
        } else {
            (frac | HIDDEN, exp_field - 1075)
        };
        let (significand, exponent) = shortest_by_rust(f64::from_bits(bits & !(1 << 63)))
            .filter(|&(_, q)| !may_be_a_tie(m, e, q))
            .unwrap_or_else(|| shortest(exp_field, frac));
        layout(&mut buffer, negative, significand, exponent)
    };
    written.expect("a number's text fits in MAX_NUMBER_TEXT bytes");
    buffer.len
}

/// The ASCII a `write_*` call left in a buffer, as a `String`.
fn owned(text: &[u8; MAX_NUMBER_TEXT], len: usize) -> String {
    core::str::from_utf8(&text[..len])
        .expect("a number's text is ASCII")
        .to_string()
}

/// `KahluaUtil.numberToString`: Lua's `tostring` for a number.
///
/// Kahlua prints `nan`, `inf` and `-inf` rather than Java's words for them, prints an integral value of magnitude
/// below 1e14 as a Java `long` (so `tostring(3.0)` is `"3"`, and `tostring(-0.0)` is `"0"`), and leaves everything
/// else to `Double.toString`.
pub fn number_to_string(d: f64) -> String {
    let mut text = [0u8; MAX_NUMBER_TEXT];
    let len = write_number(d, &mut text);
    owned(&text, len)
}

/// `KahluaUtil.numberToString` into a caller's buffer. Returns how many bytes it wrote, all ASCII.
///
/// A Lua program that prints or concatenates numbers does so through here, so the common shapes
/// cost no allocation at all.
pub fn write_number(d: f64, out: &mut [u8; MAX_NUMBER_TEXT]) -> usize {
    if d.is_nan() {
        out[..3].copy_from_slice(b"nan");
        return 3;
    }
    if d.is_infinite() {
        return if d.to_bits() >> 63 != 0 {
            out[..4].copy_from_slice(b"-inf");
            4
        } else {
            out[..3].copy_from_slice(b"inf");
            3
        };
    }
    if d.floor() == d && d.abs() < 1e14 {
        let long = crate::double_to_long(d);
        let mut digits = [0u8; 20];
        let at = digits_of(long.unsigned_abs(), &mut digits);
        let mut buffer = Buffer { out, len: 0 };
        if long < 0 {
            buffer.write_char('-').expect("a long's text fits");
        }
        buffer
            .write_str(core::str::from_utf8(&digits[at..]).expect("digits are ASCII"))
            .expect("a long's text fits");
        return buffer.len;
    }
    write_double(d, out)
}

/// The decimals that read back as one double: `lower` and `upper` over the scale `2^scale`, each end included
/// only when `closed`.
struct Interval {
    lower: u64,
    upper: u64,
    scale: i32,
    closed: bool,
}

/// The same decimal as [`shortest`], from Rust's own formatting where the two agree: Rust prints the shortest
/// decimal that reads back as `d`, and among those the closest to it, which is the specification's choice whenever
/// that decimal has two digits or more. A one-digit decimal is where the specification also weighs the two-digit
/// ones (so `Double.MIN_VALUE` is `4.9E-324`, not `5.0E-324`), and that case is left to the exact search.
fn shortest_by_rust(d: f64) -> Option<(u64, i32)> {
    let mut text = [0u8; MAX_NUMBER_TEXT];
    let mut buffer = Buffer { out: &mut text, len: 0 };
    write!(buffer, "{d:e}").ok()?;
    let len = buffer.len;
    let text = &text[..len];
    let e = text.iter().position(|&b| b == b'e')?;
    let mut significand = 0u64;
    let mut count = 0i32;
    for &b in &text[..e] {
        if b.is_ascii_digit() {
            significand = significand * 10 + u64::from(b - b'0');
            count += 1;
        }
    }
    let exponent: i32 = core::str::from_utf8(&text[e + 1..]).ok()?.parse().ok()?;
    (count >= 2).then_some((significand, exponent - (count - 1)))
}

/// Whether `m * 2^e` could lie exactly halfway between two decimals whose last digit has the scale `10^q`, the
/// one case where Rust's choice and the specification's (the even one) can part. A midpoint ends in a 5 one place
/// below that scale, so the value times `10^(1-q)` would be a whole number; when it is not, there is no tie.
fn may_be_a_tie(m: u64, e: i32, q: i32) -> bool {
    let zeros = m.trailing_zeros() as i32;
    let (odd, e) = (m >> zeros, e + zeros);
    let k = 1 - q;
    if k >= 0 {
        // odd * 2^e * 2^k * 5^k is whole when the power of two is not negative.
        return e + k >= 0;
    }
    // odd * 2^e / (2^-k * 5^-k): the twos must cover 2^-k and the odd part must hold 5^-k.
    let need = -k;
    if e < need {
        return false;
    }
    let mut rest = odd;
    for _ in 0..need {
        if rest % 5 != 0 {
            return false;
        }
        rest /= 5;
    }
    true
}

/// The decimal `significand * 10^exponent` that `Double.toString` selects, with no trailing zero in the
/// significand.
fn shortest(exp_field: i32, frac: u64) -> (u64, i32) {
    let (m, e) = if exp_field == 0 {
        (frac, -1074)
    } else {
        (frac | HIDDEN, exp_field - 1075)
    };

    // The rounding interval, over the scale 2^(e-2): the double is 4m, its neighbours are 2 away, and the one
    // below is only 1 away when the significand is the smallest normal one and the exponent can still fall.
    // Round-half-to-even puts a midpoint inside the interval exactly when m is even.
    let value = 4 * m;
    let interval = Interval {
        lower: if frac == 0 && exp_field > 1 {
            value - 1
        } else {
            value - 2
        },
        upper: value + 2,
        scale: e - 2,
        closed: m & 1 == 0,
    };

    let k = decimal_exponent(m, e);

    // The lengths that round-trip are the lengths from some minimum upwards, so the minimum can be bisected.
    let mut low = 1;
    let mut high = MAX_DIGITS;
    while low < high {
        let mid = (low + high) / 2;
        if candidate(m, e, k, mid, &interval).is_some() {
            high = mid;
        } else {
            low = mid + 1;
        }
    }
    let best = candidate(m, e, k, low, &interval).expect("17 digits always read back as the same double");
    let best = if low == 1 {
        // The specification considers lengths 1 and 2 together when 1 suffices.
        match candidate(m, e, k, 2, &interval) {
            Some(two) => closer(m, e, best, two),
            None => best,
        }
    } else {
        best
    };
    canonical(best)
}

/// The best `digits`-digit decimal inside the rounding interval, if there is one.
fn candidate(m: u64, e: i32, k: i32, digits: i32, interval: &Interval) -> Option<(u64, i32)> {
    let q = k - digits + 1;
    let floor = scaled_floor(m, e, q);
    let mut best: Option<(u64, i32)> = None;
    for s in [floor, floor + 1] {
        if inside(s, q, interval) {
            best = Some(match best {
                None => (s, q),
                Some(other) => closer(m, e, other, (s, q)),
            });
        }
    }
    best
}

/// `floor(m * 2^e / 10^q)`, which is between `10^(digits-1)` and `10^digits` by the choice of `q`.
///
/// What this divides by is only ever a power of two times a power of five, so it is a shift and a
/// chain of single-word divisions rather than a division by a big integer. Floor division by one
/// factor and then by the rest is floor division by the product, so the two run one after the other.
fn scaled_floor(m: u64, e: i32, q: i32) -> u64 {
    let mut value = Big::from_u64(m);
    if q < 0 {
        value.mul_pow10(q.unsigned_abs());
    }
    if e > 0 {
        value.shl(e as u32);
    }
    let twos = if e < 0 { e.unsigned_abs() } else { 0 } + if q > 0 { q.unsigned_abs() } else { 0 };
    value.shr(twos);
    if q > 0 {
        value.div_pow5(q.unsigned_abs());
    }
    value.as_u64()
}

/// Does `s * 10^q` read back as this double?
fn inside(s: u64, q: i32, interval: &Interval) -> bool {
    let pow2_floor = interval.scale.min(0);
    let pow10_floor = q.min(0);
    let x = term(s, 0, q, pow2_floor, pow10_floor);
    let low = term(interval.lower, interval.scale, 0, pow2_floor, pow10_floor);
    let high = term(interval.upper, interval.scale, 0, pow2_floor, pow10_floor);
    let above = match x.compare(&low) {
        Ordering::Less => false,
        Ordering::Equal => interval.closed,
        Ordering::Greater => true,
    };
    let below = match x.compare(&high) {
        Ordering::Greater => false,
        Ordering::Equal => interval.closed,
        Ordering::Less => true,
    };
    above && below
}

/// Of two decimals, the one closer to `m * 2^e`; of two equally close, the one with the even significand.
fn closer(m: u64, e: i32, a: (u64, i32), b: (u64, i32)) -> (u64, i32) {
    let pow2_floor = e.min(0);
    let pow10_floor = a.1.min(b.1).min(0);
    let value = term(m, e, 0, pow2_floor, pow10_floor);
    let da = difference(&value, &term(a.0, 0, a.1, pow2_floor, pow10_floor));
    let db = difference(&value, &term(b.0, 0, b.1, pow2_floor, pow10_floor));
    match da.compare(&db) {
        Ordering::Less => a,
        Ordering::Greater => b,
        Ordering::Equal => {
            let (sa, _) = canonical(a);
            let (sb, _) = canonical(b);
            if sa % 2 == 0 {
                a
            } else if sb % 2 == 0 {
                b
            } else {
                // Two equally close decimals both of odd significand would need a double with about five bits of
                // precision; no double is like that, so this is unreachable. Prefer the shorter one.
                if sa <= sb { a } else { b }
            }
        }
    }
}

/// Strips the trailing zeros a decimal must not have.
fn canonical((s, q): (u64, i32)) -> (u64, i32) {
    let mut s = s;
    let mut q = q;
    while s % 10 == 0 && s != 0 {
        s /= 10;
        q += 1;
    }
    (s, q)
}

/// `floor(log10(m * 2^e))`, exactly: estimated from the binary exponent, then corrected by comparison.
fn decimal_exponent(m: u64, e: i32) -> i32 {
    let log2 = 63 - m.leading_zeros() as i32 + e;
    let mut k = (f64::from(log2) * core::f64::consts::LOG10_2).floor() as i32;
    while compare_to_pow10(m, e, k) == Ordering::Less {
        k -= 1;
    }
    while compare_to_pow10(m, e, k + 1) != Ordering::Less {
        k += 1;
    }
    k
}

/// `m * 2^e` against `10^j`.
fn compare_to_pow10(m: u64, e: i32, j: i32) -> Ordering {
    let pow2_floor = e.min(0);
    let pow10_floor = j.min(0);
    let value = term(m, e, 0, pow2_floor, pow10_floor);
    let power = term(1, 0, j, pow2_floor, pow10_floor);
    value.compare(&power)
}

/// Java's layout: plain decimal with at least one fractional digit when the magnitude is in `[1e-3, 1e7)`,
/// otherwise `d.dddE[-]n`.
fn layout<W: Write>(out: &mut W, negative: bool, significand: u64, exponent: i32) -> core::fmt::Result {
    let mut digits = [0u8; 20];
    let at = digits_of(significand, &mut digits);
    let text = core::str::from_utf8(&digits[at..]).expect("digits are ASCII");
    let len = text.len() as i32;
    let point = exponent + len - 1;
    if negative {
        out.write_char('-')?;
    }
    if (-3..=6).contains(&point) {
        if exponent >= 0 {
            out.write_str(text)?;
            for _ in 0..exponent {
                out.write_char('0')?;
            }
            out.write_str(".0")?;
        } else if len > -exponent {
            let split = (len + exponent) as usize;
            out.write_str(&text[..split])?;
            out.write_char('.')?;
            out.write_str(&text[split..])?;
        } else {
            out.write_str("0.")?;
            for _ in 0..(-exponent - len) {
                out.write_char('0')?;
            }
            out.write_str(text)?;
        }
    } else {
        out.write_str(&text[..1])?;
        out.write_char('.')?;
        if len > 1 {
            out.write_str(&text[1..])?;
        } else {
            out.write_char('0')?;
        }
        out.write_char('E')?;
        let mut exponent_digits = [0u8; 20];
        if point < 0 {
            out.write_char('-')?;
        }
        let at = digits_of(point.unsigned_abs().into(), &mut exponent_digits);
        out.write_str(core::str::from_utf8(&exponent_digits[at..]).expect("digits are ASCII"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn rusts_shortest_decimal_is_the_exact_search_wherever_it_answers() {
        // The exact search follows the specification step by step, so it is the oracle for the fast path, over
        // random bit patterns of every exponent and over random values near powers of ten.
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut checked = 0;
        for i in 0..400_000 {
            let bits = if i % 2 == 0 {
                next()
            } else {
                (next() % 600 + 1).to_string().parse::<f64>().unwrap().to_bits() ^ (next() & 0xff)
            };
            let d = f64::from_bits(bits & !(1 << 63));
            if !d.is_finite() || d == 0.0 {
                continue;
            }
            let exp_field = ((d.to_bits() >> super::FRAC_BITS) as i32) & super::EXP_MASK;
            let frac = d.to_bits() & super::FRAC_MASK;
            let (m, e) = if exp_field == 0 {
                (frac, -1074)
            } else {
                (frac | super::HIDDEN, exp_field - 1075)
            };
            if let Some(fast) = super::shortest_by_rust(d).filter(|&(_, q)| !super::may_be_a_tie(m, e, q)) {
                assert_eq!(
                    super::canonical(fast),
                    super::shortest(exp_field, frac),
                    "{d:e} ({:#x})",
                    d.to_bits()
                );
                checked += 1;
            }
        }
        assert!(checked > 300_000, "only {checked} values took the fast path");
    }

    use super::*;

    // Layouts quoted in the Double.toString documentation and in the Lua manual's examples.
    #[test]
    fn documented_layouts() {
        assert_eq!(double_to_string(0.0), "0.0");
        assert_eq!(double_to_string(-0.0), "-0.0");
        assert_eq!(double_to_string(f64::NAN), "NaN");
        assert_eq!(double_to_string(f64::INFINITY), "Infinity");
        assert_eq!(double_to_string(f64::NEG_INFINITY), "-Infinity");
        assert_eq!(double_to_string(1.0), "1.0");
        assert_eq!(double_to_string(-1.0), "-1.0");
        assert_eq!(double_to_string(100.0), "100.0");
        assert_eq!(double_to_string(1.5), "1.5");
        assert_eq!(double_to_string(0.001), "0.001");
        assert_eq!(double_to_string(0.0001), "1.0E-4");
        assert_eq!(double_to_string(1234567.0), "1234567.0");
        assert_eq!(double_to_string(12345678.0), "1.2345678E7");
        assert_eq!(double_to_string(1e7), "1.0E7");
        assert_eq!(double_to_string(f64::MAX), "1.7976931348623157E308");
        assert_eq!(double_to_string(f64::MIN_POSITIVE), "2.2250738585072014E-308");
        assert_eq!(double_to_string(f64::from_bits(1)), "4.9E-324");
        assert_eq!(double_to_string(1.0 / 3.0), "0.3333333333333333");
    }

    #[test]
    fn kahlua_number_shapes() {
        assert_eq!(number_to_string(3.0), "3");
        assert_eq!(number_to_string(-3.0), "-3");
        assert_eq!(number_to_string(-0.0), "0");
        assert_eq!(number_to_string(f64::NAN), "nan");
        assert_eq!(number_to_string(f64::INFINITY), "inf");
        assert_eq!(number_to_string(f64::NEG_INFINITY), "-inf");
        assert_eq!(number_to_string(1e14), "1.0E14");
        assert_eq!(number_to_string(99999999999999.0), "99999999999999");
        assert_eq!(number_to_string(0.5), "0.5");
    }
}
