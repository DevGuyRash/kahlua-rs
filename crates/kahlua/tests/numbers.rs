//! What a Lua program sees of Java's numbers now that the core reads them through `kahlua-java`.
//!
//! The upstream suite covers the arithmetic; these are the places where a Rust-shaped answer and a Java-shaped
//! answer differ, so each one would pass against a plausible stand-in and fail against the JVM.

use kahlua::{Lua, Value};

fn new_lua() -> Lua {
    let mut lua = Lua::new();
    lua.gc_stress(std::env::var_os("KAHLUA_GC_STRESS").is_some());
    lua
}

/// Runs `return <expression>` and renders the first result as `tostring` would.
fn eval(lua: &mut Lua, expression: &str) -> String {
    let source = format!("return tostring({expression})");
    let chunk = lua
        .load(&source, "fixture")
        .unwrap_or_else(|error| panic!("compile {source}: {error}"));
    match lua.call(chunk, &[]) {
        Ok(values) => match values.first() {
            Some(&Value::Str(text)) => lua.heap().string(text).to_utf8_lossy(),
            other => panic!("{expression} gave {other:?}"),
        },
        Err(error) => panic!("{expression} failed: {error}"),
    }
}

/// `tostring` is `KahluaUtil.numberToString`: a Java `long` below 1e14, and `Double.toString` above it.
#[test]
fn tostring_follows_kahlua() {
    let mut lua = new_lua();
    assert_eq!(eval(&mut lua, "3"), "3");
    assert_eq!(eval(&mut lua, "-3"), "-3");
    assert_eq!(eval(&mut lua, "1e7"), "10000000");
    assert_eq!(eval(&mut lua, "0.5"), "0.5");
    assert_eq!(eval(&mut lua, "1/3"), "0.3333333333333333");
    assert_eq!(eval(&mut lua, "0/0"), "nan");
    assert_eq!(eval(&mut lua, "1/0"), "inf");
    assert_eq!(eval(&mut lua, "-1/0"), "-inf");
    // Above 1e14 and below 1e-3 this is Double.toString, which Rust's own formatting does not match
    assert_eq!(eval(&mut lua, "1e14"), "1.0E14");
    assert_eq!(eval(&mut lua, "1e300"), "1.0E300");
    assert_eq!(eval(&mut lua, "1.5e-5"), "1.5E-5");
    assert_eq!(eval(&mut lua, "2^53"), "9.007199254740992E15");
}

/// An error value that is not a string becomes text the way Java concatenates a `Double`, which is
/// `Double.toString`, not Lua's `tostring`.
#[test]
fn a_raised_number_reads_as_java_prints_it() {
    let mut lua = new_lua();
    let source = "
        local function raise(v) error(v) end
        local results = {}
        for i, v in ipairs({1e7, 3, 0.5, 1/0, 0/0}) do
            local co = coroutine.create(function() raise(v) end)
            local ok, message = coroutine.resume(co)
            results[i] = tostring(ok) .. ':' .. message
        end
        return table.concat(results, ' ')
    ";
    let chunk = lua.load(source, "fixture").unwrap();
    let Some(&Value::Str(text)) = lua.call(chunk, &[]).unwrap().first() else {
        panic!("expected a string");
    };
    assert_eq!(
        lua.heap().string(text).to_utf8_lossy(),
        "false:1.0E7 false:3.0 false:0.5 false:Infinity false:NaN"
    );
}

/// `tonumber` is `Double.valueOf` at base 10, with Kahlua's `nan`/`inf` fallback, and `Integer.parseInt`
/// otherwise. Java's grammar is not Lua's: `0x10` is not a number, `Infinity` is, and `parseInt` reads Unicode
/// digits.
#[test]
fn tonumber_follows_javas_grammar() {
    let mut lua = new_lua();
    assert_eq!(eval(&mut lua, r#"tonumber("12")"#), "12");
    assert_eq!(eval(&mut lua, r#"tonumber("  12  ")"#), "12");
    assert_eq!(eval(&mut lua, r#"tonumber("1e2")"#), "100");
    assert_eq!(eval(&mut lua, r#"tonumber("1.5f")"#), "1.5");
    assert_eq!(eval(&mut lua, r#"tonumber("0x10")"#), "nil");
    assert_eq!(eval(&mut lua, r#"tonumber("0x1p4")"#), "16");
    assert_eq!(eval(&mut lua, r#"tonumber("Infinity")"#), "inf");
    assert_eq!(eval(&mut lua, r#"tonumber("-inf")"#), "-inf");
    assert_eq!(eval(&mut lua, r#"tonumber("xnan")"#), "nan");
    assert_eq!(eval(&mut lua, r#"tonumber("hello")"#), "nil");
    assert_eq!(eval(&mut lua, r#"tonumber("ff", 16)"#), "255");
    assert_eq!(eval(&mut lua, r#"tonumber("zz", 36)"#), "1295");
    assert_eq!(eval(&mut lua, r#"tonumber("10", 2)"#), "2");
    // base 10 is Double.valueOf, so a value past Integer.MAX_VALUE is still a number; any other base is
    // Integer.parseInt, which overflows and so gives nil
    assert_eq!(eval(&mut lua, r#"tonumber("2147483648", 10)"#), "2147483648");
    assert_eq!(eval(&mut lua, r#"tonumber("80000000", 16)"#), "nil");
    assert_eq!(eval(&mut lua, r#"tonumber("7fffffff", 16)"#), "2147483647");
    // Base 10 goes through Double.valueOf, whose digits are ASCII, so ARABIC-INDIC DIGIT ONE, TWO and THREE
    // are not a number there. Any other base goes through Integer.parseInt, which reads its digits with
    // Character.digit and so knows them: the JDK gives 291 at base 16 and 1371 at base 36. The three are built
    // with string.char, because a literal's characters would be cut to bytes by the lexer, as Kahlua's cuts them.
    let digits = "string.char(0x661, 0x662, 0x663)";
    assert_eq!(eval(&mut lua, &format!("tonumber({digits}, 10)")), "nil");
    assert_eq!(eval(&mut lua, &format!("tonumber({digits})")), "nil");
    assert_eq!(eval(&mut lua, &format!("tonumber({digits}, 16)")), "291");
    assert_eq!(eval(&mut lua, &format!("tonumber({digits}, 36)")), "1371");
    // string arithmetic coerces with the same rules
    assert_eq!(eval(&mut lua, r#""  2  " + 1"#), "3");
    assert_eq!(eval(&mut lua, r#""0x10" == 16"#), "false");
}

/// `^` is `Platform.pow`, which is `Math.pow`: a magnitude of one raised to an infinity or a NaN is NaN, and a
/// negative base with a fractional exponent is NaN.
#[test]
fn pow_follows_java() {
    let mut lua = new_lua();
    assert_eq!(eval(&mut lua, "2^10"), "1024");
    assert_eq!(eval(&mut lua, "2^0.5"), "1.4142135623730951");
    assert_eq!(eval(&mut lua, "(-8)^(1/3)"), "nan");
    assert_eq!(eval(&mut lua, "1^(1/0)"), "nan");
    assert_eq!(eval(&mut lua, "(-1)^(1/0)"), "nan");
    assert_eq!(eval(&mut lua, "1^(0/0)"), "nan");
    assert_eq!(eval(&mut lua, "(0/0)^0"), "1");
    assert_eq!(eval(&mut lua, "math.pow(2, 10)"), "1024");
    assert_eq!(eval(&mut lua, "2^1024"), "inf");
    assert_eq!(eval(&mut lua, "2^-1075"), "0");
}

/// `math.frexp` and `math.ldexp` shift a Java `int`, so the shift count wraps at 32 rather than scaling by a
/// power of two. A port that reached for `libm`'s `frexp` would answer 0.5 and 997 for the first of these.
#[test]
fn frexp_keeps_kahluas_arithmetic() {
    let mut lua = new_lua();
    assert_eq!(eval(&mut lua, "math.frexp(1e300)"), "3.125E298");
    assert_eq!(eval(&mut lua, "select(2, math.frexp(1e300))"), "997");
    // C's frexp(2) is (0.5, 2); Kahlua's is (1, 1), and the vectors say the JVM agrees
    assert_eq!(eval(&mut lua, "math.frexp(2)"), "1");
    assert_eq!(eval(&mut lua, "select(2, math.frexp(2))"), "1");
    assert_eq!(eval(&mut lua, "math.frexp(100)"), "0.78125");
    assert_eq!(eval(&mut lua, "select(2, math.frexp(100))"), "7");
    assert_eq!(eval(&mut lua, "math.ldexp(1, 33)"), "2");
    assert_eq!(eval(&mut lua, "math.ldexp(1, 1/0)"), "1");
    // math.fmod is v1 - floor(v1/|v2|)*|v2| with the sign of v1, not the IEEE remainder
    assert_eq!(eval(&mut lua, "math.fmod(-7, 3)"), "-1");
    assert_eq!(eval(&mut lua, "math.fmod(7, -3)"), "1");
    assert_eq!(eval(&mut lua, "math.fmod(5, 1/0)"), "5");
    assert_eq!(eval(&mut lua, "math.fmod(1/0, 5)"), "nan");
}

/// `math.pi`, `math.huge`, and the trigonometry that `MathLib` registers.
#[test]
fn the_math_table_is_mathlibs() {
    let mut lua = new_lua();
    assert_eq!(eval(&mut lua, "math.pi"), "3.141592653589793");
    assert_eq!(eval(&mut lua, "math.huge"), "inf");
    assert_eq!(eval(&mut lua, "-math.huge"), "-inf");
    assert_eq!(eval(&mut lua, "math.sqrt(2)"), "1.4142135623730951");
    assert_eq!(eval(&mut lua, "math.max(3, 1, 4, 1, 5)"), "5");
    assert_eq!(eval(&mut lua, "math.min(3, 1, 4, 1, 5)"), "1");
    assert_eq!(eval(&mut lua, "math.deg(math.pi)"), "180");
    assert_eq!(eval(&mut lua, "math.rad(180)"), "3.141592653589793");
    // toDegrees multiplies by one ratio rounded once, which 180/pi * pi does not undo exactly
    assert_eq!(eval(&mut lua, "math.deg(1)"), "57.29577951308232");
    assert_eq!(eval(&mut lua, "math.log10(1000)"), "3");
    assert_eq!(eval(&mut lua, "math.modf(-2.5)"), "-2");
    assert_eq!(eval(&mut lua, "select(2, math.modf(-2.5))"), "-0.5");
    // the error wording when an argument is missing or not a number, which names the function without its table
    assert!(message(&mut lua, "return math.abs()").contains("Not enough arguments"));
    assert!(
        message(&mut lua, "return math.abs({})").contains("bad argument #1 to 'abs' (double expected, got nil)"),
        "{}",
        message(&mut lua, "return math.abs({})")
    );
    assert!(
        message(&mut lua, "return math.atan2(1)").contains("Not enough arguments"),
        "atan2 wants two arguments"
    );
    assert!(
        message(&mut lua, "local r = newrandom() return r.random(3)")
            .contains("First argument to random must be an object of type random."),
        "a random method on something else"
    );
}

/// The text of the error `source` raises.
fn message(lua: &mut Lua, source: &str) -> String {
    let chunk = lua.load(source, "fixture").expect("compiles");
    match lua.call(chunk, &[]) {
        Ok(values) => panic!("{source} returned {values:?} rather than failing"),
        Err(error) => error.to_string(),
    }
}

/// `newrandom` objects are Kahlua's: one metatable for the class, `__index` to itself, and `java.util.Random`'s
/// own sequences. A plain userdata has no metatable at all.
#[test]
fn random_objects_are_java_randoms() {
    let mut lua = new_lua();
    // seed(0) seeds with Double.hashCode(0.0) = 0, and new Random(0).nextDouble() is 0.730967787376657: the
    // JVM's own answer in tests/parity/expected/random.kahlua2.txt, and the published generator worked by hand.
    assert_eq!(
        eval(
            &mut lua,
            "(function() local r = newrandom() r:seed(0) return r:random() end)()"
        ),
        "0.730967787376657"
    );
    assert_eq!(eval(&mut lua, "type(newrandom())"), "userdata");
    assert_eq!(eval(&mut lua, "getmetatable(newrandom()) ~= nil"), "true");
    assert_eq!(
        eval(&mut lua, "getmetatable(newrandom()) == getmetatable(newrandom())"),
        "true"
    );
    // math.randomseed and math.random run on one shared object, as stdlib.lua sets them up
    let source = "
        math.randomseed(1234)
        local first = {}
        for i = 1, 5 do first[i] = math.random(1, 1000) end
        math.randomseed(1234)
        for i = 1, 5 do if math.random(1, 1000) ~= first[i] then return 'differs' end end
        return 'repeats'
    ";
    let chunk = lua.load(source, "fixture").unwrap();
    let Some(&Value::Str(text)) = lua.call(chunk, &[]).unwrap().first() else {
        panic!("expected a string");
    };
    assert_eq!(lua.heap().string(text).to_utf8_lossy(), "repeats");
}

/// `math.randomseed(v)` seeds with `v.hashCode()`, so the sequence after seeding with a number is
/// `java.util.Random` seeded with that number's `Double.hashCode`. These are the JDK's own values.
#[test]
fn seeding_matches_the_jvm() {
    let mut lua = new_lua();
    // Double.valueOf(1.0).hashCode() is 0x3ff00000 = 1072693248, and five draws of 1 + new
    // Random(1072693248).nextInt(1000), worked out from java.util.Random's published generator (the seed
    // scrambled with 0x5DEECE66D, then seed * 0x5DEECE66D + 0xB over 48 bits, nextInt's rejection loop), are:
    let wanted = [497, 269, 886, 320, 44];
    let source = "
        math.randomseed(1)
        local out = {}
        for i = 1, 5 do out[i] = tostring(math.random(1, 1000)) end
        return table.concat(out, ',')
    ";
    let chunk = lua.load(source, "fixture").unwrap();
    let Some(&Value::Str(text)) = lua.call(chunk, &[]).unwrap().first() else {
        panic!("expected a string");
    };
    let got = lua.heap().string(text).to_utf8_lossy();
    let want = wanted.iter().map(i32::to_string).collect::<Vec<_>>().join(",");
    assert_eq!(got, want);
}
