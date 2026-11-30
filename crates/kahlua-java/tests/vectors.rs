//! Every expected value here came out of OpenJDK 27, written down by `tests/data/Gen.java` in one run. Nothing in
//! these tables was produced by the code under test.
//!
//! Rerun the generator from the repository root with
//! `java crates/kahlua-java/tests/data/Gen.java crates/kahlua-java/tests/data`
//! (it rewrites every `*_data.rs` beside it).
//!
//! `Gen.java` transcribes the Kahlua methods it is the oracle for (`numberToString`, `tonumber`, `round`, `modf`,
//! `fmod`, `frexp`, `ldexp`, `ipow`) from Kahlua2's own source, so those expectations are Kahlua's code running
//! on a real JVM rather than a reading of it.

#[path = "data/char_digit_data.rs"]
mod char_digit_data;
#[path = "data/dtoa_data.rs"]
mod dtoa_data;
#[path = "data/kahlua_math_data.rs"]
mod kahlua_math_data;
#[path = "data/parse_data.rs"]
mod parse_data;
#[path = "data/parse_int_data.rs"]
mod parse_int_data;
#[path = "data/random_data.rs"]
mod random_data;
#[path = "data/strict_math_data.rs"]
mod strict_math_data;
#[path = "data/utf8_data.rs"]
mod utf8_data;

use kahlua_java::{
    Random, SeedUniquifier, char_digit, decode_utf8, double_hash_code, double_to_int, double_to_long, double_to_short,
    double_to_string, fmod, frexp, ipow, ldexp, modf, number_to_string, parse_double, parse_int, parse_long, round,
    strict, string_hash_code, tonumber,
};

/// UTF-16 code units, as a Kahlua string is.
fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// Both NaN, or the same bits. NaN payloads are not specified and carry no meaning.
fn same(a: f64, b: f64) -> bool {
    (a.is_nan() && b.is_nan()) || a.to_bits() == b.to_bits()
}

fn show(bits: u64) -> String {
    format!("0x{bits:016x} ({})", f64::from_bits(bits))
}

// ----------------------------------------------------------------- Double.toString

#[test]
fn double_to_string_matches_the_jdk() {
    for &(bits, expected) in dtoa_data::TO_STRING {
        let actual = double_to_string(f64::from_bits(bits));
        assert_eq!(actual, expected, "Double.toString of {}", show(bits));
    }
    assert!(dtoa_data::TO_STRING.len() > 6000);
}

#[test]
fn number_to_string_matches_kahlua() {
    for &(bits, expected) in dtoa_data::NUMBER_TO_STRING {
        let actual = number_to_string(f64::from_bits(bits));
        assert_eq!(actual, expected, "numberToString of {}", show(bits));
    }
}

/// Nothing a double renders as comes near the buffer a rendering writes into, over every vector and
/// every shape the layouts can take.
#[test]
fn a_rendering_fits_the_buffer_it_is_written_into() {
    let mut longest = 0;
    for &(bits, text) in dtoa_data::TO_STRING {
        longest = longest.max(text.len());
        assert!(
            text.len() <= kahlua_java::MAX_NUMBER_TEXT,
            "Double.toString of {} is {} bytes",
            show(bits),
            text.len()
        );
    }
    for &(bits, text) in dtoa_data::NUMBER_TO_STRING {
        longest = longest.max(text.len());
        let mut out = [0u8; kahlua_java::MAX_NUMBER_TEXT];
        let len = kahlua_java::write_number(f64::from_bits(bits), &mut out);
        assert_eq!(&out[..len], text.as_bytes(), "numberToString of {}", show(bits));
    }
    // Room to spare, so a shape no vector covers cannot reach the end either.
    assert!(
        longest + 4 <= kahlua_java::MAX_NUMBER_TEXT,
        "longest rendering is {longest}"
    );
}

/// The significant digits of a Java rendering: its mantissa without the sign, the point, the
/// exponent, and the zeros at either end that carry no significance.
fn significant_digits(text: &str) -> usize {
    let mantissa = text.split(['E', 'e']).next().expect("a rendering has a mantissa");
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    digits.trim_start_matches('0').trim_end_matches('0').len().max(1)
}

/// Over a wide sweep of doubles, the rendering reads back as its own double and no shorter decimal
/// would. That is the whole of "the shortest decimal that round-trips", checked against Rust's own
/// correctly rounded formatter and this crate's parser rather than against the renderer's workings.
///
/// The nearest `n`-digit decimal to a value is the likeliest of all `n`-digit decimals to read back
/// as it, so one failing to read back rules out every decimal of that length.
#[test]
fn rendering_is_the_shortest_decimal_that_reads_back() {
    let mut random = Random::new(0x5f3e_1c2b_a970_4d61);
    let mut checked = 0;
    for step in 0..40_000u64 {
        // A spread of exponents and significands, with the whole bit pattern thrown in as well.
        let bits = match step % 4 {
            0 => random.next_long() as u64,
            1 => ((step % 2047) << 52) | (random.next_long() as u64 & ((1 << 52) - 1)),
            2 => (1023u64 << 52) | (random.next_long() as u64 & ((1 << 52) - 1)),
            _ => random.next_long() as u64 & 0x000f_ffff_ffff_ffff,
        };
        let value = f64::from_bits(bits);
        if !value.is_finite() {
            continue;
        }
        checked += 1;
        let text = double_to_string(value);
        let back = parse_double(&units(&text)).expect("every rendering parses");
        assert_eq!(back.to_bits(), bits, "{text} read back as {}", show(back.to_bits()));
        let digits = significant_digits(&text);
        if digits > 1 {
            let shorter = format!("{value:.*e}", digits - 2);
            let nearest = parse_double(&units(&shorter)).expect("a shorter decimal parses");
            assert_ne!(
                nearest.to_bits(),
                bits,
                "{} renders as {text} but the shorter {shorter} reads back as it too",
                show(bits)
            );
        }
    }
    assert!(checked > 30_000, "only {checked} doubles were finite");
}

/// Every rendering must read back as the double it came from, which is what "shortest that round-trips" means.
#[test]
fn rendering_round_trips() {
    for &(bits, text) in dtoa_data::TO_STRING {
        let value = f64::from_bits(bits);
        if value.is_nan() || value.is_infinite() {
            continue;
        }
        let back = parse_double(&units(text)).expect("every rendering parses");
        assert_eq!(back.to_bits(), bits, "{text} read back as {}", show(back.to_bits()));
    }
}

// ----------------------------------------------------------------- Double.valueOf

#[test]
fn parse_double_matches_the_jdk() {
    for &(text, expected) in parse_data::PARSE_DOUBLE {
        let actual = parse_double(&units(text));
        match (actual, expected) {
            (None, None) => {}
            (Some(a), Some(e)) => {
                assert!(
                    same(a, f64::from_bits(e)),
                    "parseDouble {text:?}: want {}, got {}",
                    show(e),
                    show(a.to_bits())
                );
            }
            _ => panic!(
                "parseDouble {text:?}: want {:?}, got {:?}",
                expected.map(show),
                actual.map(|a| show(a.to_bits()))
            ),
        }
    }
}

#[test]
fn parse_double_round_trips_the_jdks_own_renderings() {
    for &(text, expected) in parse_data::PARSE_ROUND_TRIP {
        let actual = parse_double(&units(text)).expect("the JDK accepted it");
        assert_eq!(actual.to_bits(), expected, "parseDouble {text:?}");
    }
}

/// The `f` suffix is allowed and ignored: `Double.parseDouble("1.1f")` is the double 1.1, not the float.
#[test]
fn the_float_suffix_does_not_round_to_float() {
    let as_double = parse_double(&units("1.1f")).unwrap();
    assert_eq!(as_double, 1.1);
    let as_float = parse_data::PARSE_FLOAT_WIDENED
        .iter()
        .find(|(text, _)| *text == "1.1f")
        .and_then(|&(_, bits)| bits)
        .map(f64::from_bits)
        .unwrap();
    assert_ne!(as_double.to_bits(), as_float.to_bits());
}

#[test]
fn tonumber_matches_kahlua() {
    for &(text, radix, expected) in parse_data::TONUMBER {
        let actual = tonumber(&units(text), radix as u32);
        match (actual, expected) {
            (None, None) => {}
            (Some(a), Some(e)) => {
                assert!(
                    same(a, f64::from_bits(e)),
                    "tonumber({text:?}, {radix}): want {}, got {}",
                    show(e),
                    show(a.to_bits())
                );
            }
            _ => panic!("tonumber({text:?}, {radix}): want {expected:?}, got {actual:?}"),
        }
    }
}

// ----------------------------------------------------------------- Integer.parseInt

#[test]
fn parse_int_matches_the_jdk() {
    for &(text, radix, expected) in parse_int_data::PARSE_INT {
        let radix = u32::try_from(radix).unwrap_or(u32::MAX);
        assert_eq!(parse_int(&units(text), radix), expected, "parseInt({text:?}, {radix})");
    }
}

#[test]
fn parse_long_matches_the_jdk() {
    for &(text, radix, expected) in parse_int_data::PARSE_LONG {
        let radix = u32::try_from(radix).unwrap_or(u32::MAX);
        assert_eq!(
            parse_long(&units(text), radix),
            expected,
            "parseLong({text:?}, {radix})"
        );
    }
}

/// The Unicode digits `Character.digit` knows, reached through `parseInt` as Java reaches them.
#[test]
fn unicode_digits_count_as_digits() {
    assert_eq!(parse_int(&units("\u{661}\u{662}\u{663}"), 10), Some(123));
    assert_eq!(parse_int(&units("\u{ff11}\u{ff12}\u{ff13}"), 10), Some(123));
    assert_eq!(char_digit(0xff26, 16), Some(15));
    assert_eq!(char_digit(0x2460, 10), None);
}

// ----------------------------------------------------------------- java.util.Random

#[test]
fn next_bits_matches_the_jdk() {
    for (seed_index, &seed) in random_data::SEEDS.iter().enumerate() {
        for (i, &expected) in random_data::NEXT_BITS[seed_index].iter().enumerate() {
            let bits = i as u32 + 1;
            let mut r = Random::new(seed);
            assert_eq!(r.next_bits(bits), expected, "Random({seed}).next({bits})");
        }
    }
}

#[test]
fn next_int_and_bounds_match_the_jdk() {
    for (seed_index, &seed) in random_data::SEEDS.iter().enumerate() {
        let mut r = Random::new(seed);
        for (i, &expected) in random_data::NEXT_INT[seed_index].iter().enumerate() {
            assert_eq!(r.next_int(), expected, "Random({seed}).nextInt() #{i}");
        }
        for (bound_index, &bound) in random_data::BOUNDS.iter().enumerate() {
            let mut r = Random::new(seed);
            for (i, &expected) in random_data::NEXT_INT_BOUND[seed_index][bound_index].iter().enumerate() {
                assert_eq!(
                    r.next_int_bound(bound),
                    Some(expected),
                    "Random({seed}).nextInt({bound}) #{i}"
                );
            }
        }
    }
}

#[test]
fn the_derived_streams_match_the_jdk() {
    for (seed_index, &seed) in random_data::SEEDS.iter().enumerate() {
        let mut r = Random::new(seed);
        for (i, &expected) in random_data::NEXT_LONG[seed_index].iter().enumerate() {
            assert_eq!(r.next_long(), expected, "Random({seed}).nextLong() #{i}");
        }
        let mut r = Random::new(seed);
        for (i, &expected) in random_data::NEXT_DOUBLE[seed_index].iter().enumerate() {
            assert_eq!(r.next_double().to_bits(), expected, "Random({seed}).nextDouble() #{i}");
        }
        let mut r = Random::new(seed);
        for (i, &expected) in random_data::NEXT_FLOAT[seed_index].iter().enumerate() {
            assert_eq!(r.next_float().to_bits(), expected, "Random({seed}).nextFloat() #{i}");
        }
        let mut r = Random::new(seed);
        for (i, &expected) in random_data::NEXT_BOOLEAN[seed_index].iter().enumerate() {
            assert_eq!(r.next_boolean(), expected, "Random({seed}).nextBoolean() #{i}");
        }
        let mut r = Random::new(seed);
        for (i, &expected) in random_data::NEXT_GAUSSIAN[seed_index].iter().enumerate() {
            assert_eq!(
                r.next_gaussian().to_bits(),
                expected,
                "Random({seed}).nextGaussian() #{i}"
            );
        }
    }
}

/// One interleaved script, which pins `setSeed` throwing away the cached second gaussian.
#[test]
fn an_interleaved_script_matches_the_jdk() {
    let script = random_data::MIXED;
    let mut r = Random::new(1234567);
    assert_eq!(r.next_int(), script[0] as i32, "nextInt");
    assert_eq!(r.next_double().to_bits(), script[1], "nextDouble");
    assert_eq!(r.next_gaussian().to_bits(), script[2], "nextGaussian");
    assert_eq!(r.next_gaussian().to_bits(), script[3], "the cached second gaussian");
    r.set_seed(99);
    assert_eq!(r.next_gaussian().to_bits(), script[4], "nextGaussian after setSeed");
    assert_eq!(r.next_gaussian().to_bits(), script[5], "the cached second gaussian");
    assert_eq!(r.next_int_bound(10), Some(script[6] as i32), "nextInt(10)");
    assert_eq!(r.next_long(), script[7] as i64, "nextLong");
    assert_eq!(r.next_boolean(), script[8] == 1, "nextBoolean");
    assert_eq!(u64::from(r.next_float().to_bits()), script[9], "nextFloat");
    r.set_seed(7);
    assert_eq!(r.next_int(), script[10] as i32, "nextInt after setSeed");
    assert_eq!(r.next_gaussian().to_bits(), script[11], "nextGaussian");
    assert_eq!(r.next_gaussian().to_bits(), script[12], "the cached second gaussian");
    r.set_seed(7);
    assert_eq!(
        r.next_gaussian().to_bits(),
        script[13],
        "setSeed drops the cached gaussian"
    );
}

#[test]
fn the_seed_uniquifier_chain_matches_the_jdk() {
    let mut uniquifier = SeedUniquifier::START;
    for (i, &expected) in random_data::SEED_UNIQUIFIER.iter().enumerate() {
        assert_eq!(uniquifier.advance(), expected, "seedUniquifier #{i}");
    }
    // new Random() is that value exclusive-ored with the clock, and nothing else
    let mut one = SeedUniquifier::START;
    let mut from_clock = Random::from_clock(&mut one, 12345);
    let mut explicit = Random::new(random_data::SEED_UNIQUIFIER[0] ^ 12345);
    assert_eq!(from_clock.next_long(), explicit.next_long());
}

#[test]
fn the_hash_codes_kahlua_seeds_with_match_the_jdk() {
    for &(bits, expected) in random_data::DOUBLE_HASH {
        assert_eq!(
            double_hash_code(f64::from_bits(bits)),
            expected,
            "Double({}).hashCode()",
            show(bits)
        );
    }
    for &(text, expected) in random_data::STRING_HASH {
        assert_eq!(string_hash_code(&units(text)), expected, "{text:?}.hashCode()");
    }
}

// ----------------------------------------------------------------- Kahlua's helpers

#[test]
fn round_modf_and_frexp_match_kahlua() {
    for &(x, expected) in kahlua_math_data::ROUND {
        let actual = round(f64::from_bits(x));
        assert!(
            same(actual, f64::from_bits(expected)),
            "round({}): want {}, got {}",
            show(x),
            show(expected),
            show(actual.to_bits())
        );
    }
    for &(x, integral, fractional) in kahlua_math_data::MODF {
        let (a, b) = modf(f64::from_bits(x));
        assert!(
            same(a, f64::from_bits(integral)),
            "modf({}) integral: want {}, got {}",
            show(x),
            show(integral),
            show(a.to_bits())
        );
        assert!(
            same(b, f64::from_bits(fractional)),
            "modf({}) fractional: want {}, got {}",
            show(x),
            show(fractional),
            show(b.to_bits())
        );
    }
}

/// Kahlua's `frexp` and `ldexp` are built on `Math.log` and on Java `int` shifts, quirks included.
#[test]
fn frexp_and_ldexp_match_kahlua() {
    for &(x, mantissa, exponent) in kahlua_math_data::FREXP {
        let (m, e) = frexp(f64::from_bits(x));
        assert!(
            same(e, f64::from_bits(exponent)),
            "frexp({}) exponent: want {}, got {}",
            show(x),
            show(exponent),
            show(e.to_bits())
        );
        assert!(
            same(m, f64::from_bits(mantissa)),
            "frexp({}) mantissa: want {}, got {}",
            show(x),
            show(mantissa),
            show(m.to_bits())
        );
    }
    for &(m, e, expected) in kahlua_math_data::LDEXP {
        let actual = ldexp(f64::from_bits(m), f64::from_bits(e));
        assert!(
            same(actual, f64::from_bits(expected)),
            "ldexp({}, {}): want {}, got {}",
            show(m),
            show(e),
            show(expected),
            show(actual.to_bits())
        );
    }
}

#[test]
fn fmod_matches_kahlua() {
    for &(a, b, expected) in kahlua_math_data::FMOD {
        let actual = fmod(f64::from_bits(a), f64::from_bits(b));
        assert!(
            same(actual, f64::from_bits(expected)),
            "fmod({}, {}): want {}, got {}",
            show(a),
            show(b),
            show(expected),
            show(actual.to_bits())
        );
    }
}

#[test]
fn ipow_matches_kahlua() {
    for &(base, exponent, expected) in kahlua_math_data::IPOW {
        assert_eq!(ipow(base, exponent), expected, "ipow({base}, {exponent})");
    }
}

#[test]
fn narrowing_conversions_match_java() {
    for &(bits, as_long, as_int, as_short) in kahlua_math_data::CASTS {
        let x = f64::from_bits(bits);
        assert_eq!(double_to_long(x), as_long, "(long) {}", show(bits));
        assert_eq!(double_to_int(x), as_int, "(int) {}", show(bits));
        assert_eq!(double_to_short(x), as_short, "(short) {}", show(bits));
    }
}

// ----------------------------------------------------------------- StrictMath

/// Checks one function against its table, and returns how many arguments it covered.
fn check1(name: &str, args: &[u64], expected: &[u64], f: fn(f64) -> f64) -> usize {
    assert_eq!(args.len(), expected.len(), "{name}: table lengths differ");
    for (&arg, &want) in args.iter().zip(expected) {
        let actual = f(f64::from_bits(arg));
        assert!(
            same(actual, f64::from_bits(want)),
            "{name}({}): want {}, got {}",
            show(arg),
            show(want),
            show(actual.to_bits())
        );
    }
    args.len()
}

fn check2(name: &str, a: &[u64], b: &[u64], expected: &[u64], f: fn(f64, f64) -> f64) -> usize {
    assert_eq!(a.len(), b.len(), "{name}: table lengths differ");
    assert_eq!(a.len(), expected.len(), "{name}: table lengths differ");
    for ((&x, &y), &want) in a.iter().zip(b).zip(expected) {
        let actual = f(f64::from_bits(x), f64::from_bits(y));
        assert!(
            same(actual, f64::from_bits(want)),
            "{name}({}, {}): want {}, got {}",
            show(x),
            show(y),
            show(want),
            show(actual.to_bits())
        );
    }
    a.len()
}

/// The trigonometric arguments include what fdlibm branches on: values either side of each multiple of pi/2, of
/// 0.3, 0.6744, 0.975, 1.1875 and 2.4375, subnormals, both infinities, several NaN payloads, and arguments whose
/// reduction cancels so deeply that it needs the whole 2/pi table.
#[test]
fn sin_cos_and_tan_match_strictmath() {
    let args = strict_math_data::ARGS_TRIG;
    check1("sin", args, strict_math_data::SIN, strict::sin);
    check1("cos", args, strict_math_data::COS, strict::cos);
    check1("tan", args, strict_math_data::TAN, strict::tan);
}

#[test]
fn the_inverse_functions_match_strictmath() {
    check1(
        "asin",
        strict_math_data::ARGS_UNIT,
        strict_math_data::ASIN,
        strict::asin,
    );
    check1(
        "acos",
        strict_math_data::ARGS_UNIT,
        strict_math_data::ACOS,
        strict::acos,
    );
    check1(
        "atan",
        strict_math_data::ARGS_WIDE,
        strict_math_data::ATAN,
        strict::atan,
    );
    check2(
        "atan2",
        strict_math_data::ARGS_ATAN2_Y,
        strict_math_data::ARGS_ATAN2_X,
        strict_math_data::ATAN2,
        strict::atan2,
    );
}

#[test]
fn exp_and_its_relatives_match_strictmath() {
    let args = strict_math_data::ARGS_EXP;
    assert_eq!(check1("exp", args, strict_math_data::EXP, strict::exp), args.len());
    check1("expm1", args, strict_math_data::EXPM1, strict::expm1);
    check1("sinh", args, strict_math_data::SINH, strict::sinh);
    check1("cosh", args, strict_math_data::COSH, strict::cosh);
    check1("tanh", args, strict_math_data::TANH, strict::tanh);
}

#[test]
fn log_and_log10_match_strictmath() {
    let args = strict_math_data::ARGS_LOG;
    check1("log", args, strict_math_data::LOG, strict::log);
    check1("log10", args, strict_math_data::LOG10, strict::log10);
}

#[test]
fn pow_matches_strictmath() {
    check2(
        "pow",
        strict_math_data::ARGS_POW_X,
        strict_math_data::ARGS_POW_Y,
        strict_math_data::POW,
        strict::pow,
    );
}

/// The two corners where Java's specification parts from C99: `pow(1.0, NaN)` is NaN, and so is any
/// `pow(+-1.0, +-inf)`, where C99 and musl say 1.0. fdlibm agrees with Java on the first and with C99 on the
/// second, so both are worth pinning on their own.
#[test]
fn pow_follows_javas_rules_at_one() {
    assert!(strict::pow(1.0, f64::NAN).is_nan());
    assert!(strict::pow(1.0, f64::INFINITY).is_nan());
    assert!(strict::pow(1.0, f64::NEG_INFINITY).is_nan());
    assert!(strict::pow(-1.0, f64::INFINITY).is_nan());
    assert!(strict::pow(-1.0, f64::NEG_INFINITY).is_nan());
    // but a zero exponent still wins over everything
    assert_eq!(strict::pow(f64::NAN, 0.0), 1.0);
    assert_eq!(strict::pow(f64::INFINITY, -0.0), 1.0);
}

#[test]
fn the_exact_operations_match_strictmath() {
    let args = strict_math_data::ARGS_EXACT;
    check1("sqrt", args, strict_math_data::SQRT, strict::sqrt);
    check1("floor", args, strict_math_data::FLOOR, strict::floor);
    check1("ceil", args, strict_math_data::CEIL, strict::ceil);
    check1("abs", args, strict_math_data::ABS, strict::abs);
    check1("rint", args, strict_math_data::RINT, strict::rint);
}

#[test]
fn the_angle_conversions_match_strictmath() {
    let args = strict_math_data::ARGS_WIDE;
    check1("toDegrees", args, strict_math_data::TO_DEGREES, strict::to_degrees);
    check1("toRadians", args, strict_math_data::TO_RADIANS, strict::to_radians);
}

/// Hex digit pairs as bytes, hex quadruples as UTF-16 units: how `utf8_data.rs` writes a case down.
fn hex<const WIDTH: usize>(text: &str) -> Vec<u32> {
    text.as_bytes()
        .chunks(WIDTH)
        .map(|digits| u32::from_str_radix(std::str::from_utf8(digits).expect("hex digits"), 16).expect("hex"))
        .collect()
}

#[test]
fn decode_utf8_is_the_string_constructor() {
    for &(input, expected) in utf8_data::DECODE_UTF8 {
        let bytes: Vec<u8> = hex::<2>(input).into_iter().map(|byte| byte as u8).collect();
        let want: Vec<u16> = hex::<4>(expected).into_iter().map(|unit| unit as u16).collect();
        assert_eq!(decode_utf8(&bytes), want, "new String(bytes, \"UTF-8\") of {input}");
    }
}

#[test]
fn character_digit_matches_java_for_every_unit_and_radix() {
    // DIGIT_RANGES holds every UTF-16 unit with a Character.digit(c, 36), as (first, last, value of first).
    let mut value_36 = vec![None; 0x10000];
    for &(first, last, start) in char_digit_data::DIGIT_RANGES {
        for unit in first..=last {
            value_36[usize::from(unit)] = Some(u32::from(start) + u32::from(unit - first));
        }
    }
    for unit in 0..=u16::MAX {
        for radix in 2..=36 {
            // Character.digit(c, radix) is the radix-36 value when it is below the radix, else -1.
            let expected = value_36[usize::from(unit)].filter(|&v| v < radix);
            assert_eq!(char_digit(unit, radix), expected, "unit {unit:#06x} radix {radix}");
        }
    }
}
