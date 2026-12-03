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
use crate::{Ctx, Error, Lua, Ret, Value, vm::NativeCode};

pub fn register(lua: &mut Lua) -> Result<(), Error> {
    let table = lua.heap_mut().new_table()?;
    for (key, value) in [("pi", std::f64::consts::PI), ("huge", f64::INFINITY)] {
        let key = Value::Str(lua.heap_mut().intern(key)?);
        lua.heap_mut().rawset(table, key, Value::Number(value))?;
    }
    // MathLib.java:36-61 names them in this order, and registers them in it.
    let unary = |name, eval| (name, NativeCode::UnaryMath { name, eval });
    let functions = [
        unary("abs", strict::abs),
        unary("acos", strict::acos),
        unary("asin", strict::asin),
        unary("atan", strict::atan),
        ("atan2", NativeCode::Host(atan2)),
        unary("ceil", strict::ceil),
        unary("cos", strict::cos),
        unary("cosh", strict::cosh),
        unary("deg", strict::to_degrees),
        unary("exp", strict::exp),
        unary("floor", strict::floor),
        ("fmod", NativeCode::Host(fmod)),
        ("frexp", NativeCode::Host(frexp)),
        ("ldexp", NativeCode::Host(ldexp)),
        unary("log", strict::log),
        unary("log10", strict::log10),
        ("modf", NativeCode::Host(modf)),
        ("pow", NativeCode::Host(pow)),
        unary("rad", strict::to_radians),
        unary("sin", strict::sin),
        unary("sinh", strict::sinh),
        unary("sqrt", strict::sqrt),
        unary("tan", strict::tan),
        unary("tanh", strict::tanh),
    ];
    for (key, code) in functions {
        lua.register_java_code(
            table,
            key,
            &format!("math.{key}"),
            code,
            crate::vm::JavaNativeIdentity::MathLib,
        )?;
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

/// A result as `MathLib` hands it back, boxed through `KahluaUtil.toDouble` (`Dialect::boxed`).
fn number(ctx: &mut Ctx<'_>, value: f64) -> Result<Ret, Error> {
    let value = ctx.vm.dialect.boxed(value);
    ctx.push(Value::Number(value))?;
    Ok(Ret::Values(1))
}

fn pair(ctx: &mut Ctx<'_>, first: f64, second: f64) -> Result<Ret, Error> {
    let dialect = ctx.vm.dialect;
    ctx.push(Value::Number(dialect.boxed(first)))?;
    ctx.push(Value::Number(dialect.boxed(second)))?;
    Ok(Ret::Values(2))
}

pub(crate) fn unary(ctx: &mut Ctx<'_>, name: &str, eval: fn(f64) -> f64) -> Result<Ret, Error> {
    let x = one(ctx, name)?;
    number(ctx, eval(x))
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
