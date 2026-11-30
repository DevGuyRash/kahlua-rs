//! `MathLib`: Kahlua's math library.
//!
//! Every transcendental function here is `kahlua_java::strict`, that is fdlibm, where Kahlua calls
//! `java.lang.Math`. HotSpot's `Math` may differ from fdlibm in the last bit and does so per machine, so this is
//! the one place the port is deliberately steadier than the original; `docs/architecture.md` says why.
//!
//! `fmod`, `frexp`, `ldexp` and `modf` are Kahlua's own arithmetic rather than C's, quirks kept: `frexp` finds
//! the exponent with `ceil(log(x)/log(2))` and then shifts a Java `int` by it, so the count wraps at 32 and
//! `frexp(1e300)` divides by 32 rather than by 2^997, and `ldexp` does the same. `math.max` and `math.min` are
//! not here; `stdlib.lua` defines them in Lua, as upstream does.

use kahlua_java::{fmod as kahlua_fmod, frexp as kahlua_frexp, ldexp as kahlua_ldexp, modf as kahlua_modf, strict};

use super::base::require_count;
use crate::{Ctx, Error, Lua, NativeFn, Ret, Value};

pub fn register(lua: &mut Lua) -> Result<(), Error> {
    let table = lua.heap_mut().new_table()?;
    for (key, value) in [("pi", std::f64::consts::PI), ("huge", f64::INFINITY)] {
        let key = Value::Str(lua.heap_mut().intern(key)?);
        lua.heap_mut().rawset(table, key, Value::Number(value))?;
    }
    // MathLib.java:36-61 names them in this order, and registers them in it.
    let functions: &[(&str, &str, NativeFn)] = &[
        ("abs", "math.abs", abs),
        ("acos", "math.acos", acos),
        ("asin", "math.asin", asin),
        ("atan", "math.atan", atan),
        ("atan2", "math.atan2", atan2),
        ("ceil", "math.ceil", ceil),
        ("cos", "math.cos", cos),
        ("cosh", "math.cosh", cosh),
        ("deg", "math.deg", deg),
        ("exp", "math.exp", exp),
        ("floor", "math.floor", floor),
        ("fmod", "math.fmod", fmod),
        ("frexp", "math.frexp", frexp),
        ("ldexp", "math.ldexp", ldexp),
        ("log", "math.log", log),
        ("log10", "math.log10", log10),
        ("modf", "math.modf", modf),
        ("pow", "math.pow", pow),
        ("rad", "math.rad", rad),
        ("sin", "math.sin", sin),
        ("sinh", "math.sinh", sinh),
        ("sqrt", "math.sqrt", sqrt),
        ("tan", "math.tan", tan),
        ("tanh", "math.tanh", tanh),
    ];
    for &(key, name, function) in functions {
        lua.register_in(table, key, name, function)?;
    }
    lua.set_global("math", Value::Table(table))
}

/// One number argument, as `MathLib` takes it: the count first, then the coercion, and the error names the
/// function without its table, as `names[ABS]` does.
fn one(ctx: &mut Ctx<'_>, name: &str) -> Result<f64, Error> {
    require_count(ctx, 1)?;
    ctx.check_number(1, name)
}

fn two(ctx: &mut Ctx<'_>, name: &str) -> Result<(f64, f64), Error> {
    require_count(ctx, 2)?;
    Ok((ctx.check_number(1, name)?, ctx.check_number(2, name)?))
}

fn number(ctx: &mut Ctx<'_>, value: f64) -> Result<Ret, Error> {
    ctx.push(Value::Number(value))?;
    Ok(Ret::Values(1))
}

fn pair(ctx: &mut Ctx<'_>, first: f64, second: f64) -> Result<Ret, Error> {
    ctx.push(Value::Number(first))?;
    ctx.push(Value::Number(second))?;
    Ok(Ret::Values(2))
}

macro_rules! unary {
    ($($rust:ident => $lua:literal, $call:path;)*) => {
        $(fn $rust(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
            let x = one(ctx, $lua)?;
            number(ctx, $call(x))
        })*
    };
}

unary! {
    abs => "abs", strict::abs;
    acos => "acos", strict::acos;
    asin => "asin", strict::asin;
    atan => "atan", strict::atan;
    ceil => "ceil", strict::ceil;
    cos => "cos", strict::cos;
    cosh => "cosh", strict::cosh;
    deg => "deg", strict::to_degrees;
    exp => "exp", strict::exp;
    floor => "floor", strict::floor;
    log => "log", strict::log;
    log10 => "log10", strict::log10;
    rad => "rad", strict::to_radians;
    sin => "sin", strict::sin;
    sinh => "sinh", strict::sinh;
    sqrt => "sqrt", strict::sqrt;
    tan => "tan", strict::tan;
    tanh => "tanh", strict::tanh;
}

fn atan2(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let (y, x) = two(ctx, "atan2")?;
    number(ctx, strict::atan2(y, x))
}

fn pow(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let (x, y) = two(ctx, "pow")?;
    number(ctx, strict::pow(x, y))
}

fn fmod(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let (x, y) = two(ctx, "fmod")?;
    number(ctx, kahlua_fmod(x, y))
}

fn ldexp(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let (m, e) = two(ctx, "ldexp")?;
    number(ctx, kahlua_ldexp(m, e))
}

fn frexp(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let x = one(ctx, "frexp")?;
    let (mantissa, exponent) = kahlua_frexp(x);
    pair(ctx, mantissa, exponent)
}

fn modf(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let x = one(ctx, "modf")?;
    let (integral, fractional) = kahlua_modf(x);
    pair(ctx, integral, fractional)
}
