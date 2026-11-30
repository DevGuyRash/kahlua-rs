//! The globals a host installs on top of a profile: a seeded generator and the millisecond clock.
//!
//! Neither is part of [`crate::profile`]: the game's Java side installs them, so a Kahlua built from the
//! install has neither, and a profile that added them would no longer be the environment the probes record.
//! A lab that wants a run to repeat installs them itself, with a seed of its own.

use kahlua::{Ctx, Error, Lua, Ret, Value};
use kahlua_java::{Random, double_to_int};

/// `ZombRand(n)`: an integer in `[0, n)`. `ZombRand(low, high)`: an integer in `[low, high)`.
///
/// The draws come from one `java.util.Random` seeded with `seed`, so a run repeats exactly. An empty or
/// backwards range answers `low` rather than failing, which is what a mod's `ZombRand(0)` relies on; that
/// much is a convention rather than something a bare Kahlua can be asked, and a host that knows the game's
/// own answer registers its own function over the same name.
pub fn install_random(lua: &mut Lua, seed: i64) -> Result<(), Error> {
    let state = lua.heap_mut().new_userdata(Random::new(seed))?;
    let function = lua.create_closure("ZombRand", zomb_rand, &[Value::Userdata(state)])?;
    lua.set_global("ZombRand", Value::Function(function))?;
    let float = lua.create_closure("ZombRandFloat", zomb_rand_float, &[Value::Userdata(state)])?;
    lua.set_global("ZombRandFloat", Value::Function(float))
}

/// `getTimestampMs()`: the state's clock in milliseconds, as Java's `System.currentTimeMillis`.
///
/// With `Lua::set_clock(Clock::Fixed { .. })` it counts in steps instead of reading the machine's clock, so a
/// run that stores or prints times repeats.
pub fn install_clock(lua: &mut Lua) -> Result<(), Error> {
    lua.register("getTimestampMs", timestamp_ms)?;
    Ok(())
}

fn generator(ctx: &mut Ctx<'_>, name: &str) -> Result<kahlua::UdRef, Error> {
    match ctx.upvalue(0) {
        Value::Userdata(state) => Ok(state),
        _ => Err(ctx.error_str(format!("{name} was registered without its generator"))),
    }
}

fn zomb_rand(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let state = generator(ctx, "ZombRand")?;
    let first = double_to_int(ctx.check_number(1, "ZombRand")?);
    let second = ctx.opt_number(2).map(double_to_int);
    let (low, high) = match second {
        Some(high) => (first, high),
        None => (0, first),
    };
    let span = high.saturating_sub(low);
    let draw = match ctx.heap().userdata_mut::<Random>(state) {
        Some(random) => low.saturating_add(random.next_int_bound(span).unwrap_or(0)),
        None => return Err(ctx.error_str("ZombRand was registered without its generator")),
    };
    ctx.push(Value::Number(f64::from(draw)))?;
    Ok(Ret::Values(1))
}

/// `ZombRandFloat(low, high)`: a double in `[low, high)`, or in `[0, 1)` with no arguments.
fn zomb_rand_float(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let state = generator(ctx, "ZombRandFloat")?;
    let low = ctx.opt_number(1).unwrap_or(0.0);
    let high = ctx
        .opt_number(2)
        .unwrap_or_else(|| if ctx.nargs() >= 1 { low } else { 1.0 });
    let draw = match ctx.heap().userdata_mut::<Random>(state) {
        Some(random) => random.next_double(),
        None => return Err(ctx.error_str("ZombRandFloat was registered without its generator")),
    };
    ctx.push(Value::Number(low + draw * (high - low)))?;
    Ok(Ret::Values(1))
}

fn timestamp_ms(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let now = ctx.now_ms();
    ctx.push(Value::Number(now as f64))?;
    Ok(Ret::Values(1))
}
