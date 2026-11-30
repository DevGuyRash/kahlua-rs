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

use crate::big::{Big, difference, term};

const FRAC_BITS: u32 = 52;
const FRAC_MASK: u64 = (1 << FRAC_BITS) - 1;
const HIDDEN: u64 = 1 << FRAC_BITS;
const EXP_MASK: i32 = 0x7ff;
/// Doubles carry at most 17 significant decimal digits.
const MAX_DIGITS: i32 = 17;

/// `Double.toString(double)`.
pub fn double_to_string(d: f64) -> String {
    let bits = d.to_bits();
    let negative = bits >> 63 != 0;
    let exp_field = ((bits >> FRAC_BITS) as i32) & EXP_MASK;
    let frac = bits & FRAC_MASK;

    if exp_field == EXP_MASK {
        if frac != 0 {
            return "NaN".to_string();
        }
        return if negative {
            "-Infinity".to_string()
        } else {
            "Infinity".to_string()
        };
    }
    if exp_field == 0 && frac == 0 {
        return if negative {
            "-0.0".to_string()
        } else {
            "0.0".to_string()
        };
    }
    let (significand, exponent) = shortest(exp_field, frac);
    layout(negative, significand, exponent)
}

/// `KahluaUtil.numberToString`: Lua's `tostring` for a number.
///
/// Kahlua prints `nan`, `inf` and `-inf` rather than Java's words for them, prints an integral value of magnitude
/// below 1e14 as a Java `long` (so `tostring(3.0)` is `"3"`, and `tostring(-0.0)` is `"0"`), and leaves everything
/// else to `Double.toString`.
pub fn number_to_string(d: f64) -> String {
    if d.is_nan() {
        return "nan".to_string();
    }
    if d.is_infinite() {
        return if d.to_bits() >> 63 != 0 {
            "-inf".to_string()
        } else {
            "inf".to_string()
        };
    }
    if d.floor() == d && d.abs() < 1e14 {
        return crate::double_to_long(d).to_string();
    }
    double_to_string(d)
}

/// The decimals that read back as one double: `lower` and `upper` over the scale `2^scale`, each end included
/// only when `closed`.
struct Interval {
    lower: u64,
    upper: u64,
    scale: i32,
    closed: bool,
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
fn layout(negative: bool, significand: u64, exponent: i32) -> String {
    let text = significand.to_string();
    let len = text.len() as i32;
    let point = exponent + len - 1;
    let mut out = String::with_capacity(26);
    if negative {
        out.push('-');
    }
    if (-3..=6).contains(&point) {
        if exponent >= 0 {
            out.push_str(&text);
            for _ in 0..exponent {
                out.push('0');
            }
            out.push_str(".0");
        } else if len > -exponent {
            let split = (len + exponent) as usize;
            out.push_str(&text[..split]);
            out.push('.');
            out.push_str(&text[split..]);
        } else {
            out.push_str("0.");
            for _ in 0..(-exponent - len) {
                out.push('0');
            }
            out.push_str(&text);
        }
    } else {
        out.push_str(&text[..1]);
        out.push('.');
        if len > 1 {
            out.push_str(&text[1..]);
        } else {
            out.push('0');
        }
        out.push('E');
        out.push_str(&point.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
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
