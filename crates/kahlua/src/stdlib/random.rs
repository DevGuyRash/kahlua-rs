//! `RandomLib`: `newrandom()` and the two methods a random object answers.
//!
//! Upstream hands Lua a `java.util.Random` and registers one metatable for that class in `__classmetatables`,
//! with `__index` pointing at itself so `r:random()` finds the method on the object. This port keeps the object a
//! userdata carrying a `kahlua_java::Random`, and gives it that class metatable; the table and the state's
//! `seedUniquifier` live in the registry, which is a collector root and is not reachable from Lua.
//!
//! `new Random()` seeds itself from `seedUniquifier() ^ System.nanoTime()`, so a fresh object is unpredictable,
//! as in Java. The nanosecond reading comes from the state's `Clock`, so `Lua::set_clock` with a fixed clock
//! makes even an unseeded `newrandom()` repeat.

use kahlua_java::{Random, SeedUniquifier, double_hash_code, double_to_int, string_hash_code};

use crate::{Ctx, Error, Lua, NativeFn, Ret, UdRef, Value};

/// The metatable `RandomLib` registers for `java.util.Random`.
const CLASS_KEY: &str = "randomlib.class";
/// The one `Random.seedUniquifier` a JVM has, here one per state.
const UNIQUIFIER_KEY: &str = "randomlib.uniquifier";

pub fn register(lua: &mut Lua) -> Result<(), Error> {
    let class = lua.heap_mut().new_table()?;
    // RandomLib.java:36-43: the class metatable carries `random` and `seed`, but not `newrandom`.
    let methods: &[(&str, &str, NativeFn)] = &[("random", "random", random), ("seed", "seed", seed)];
    for &(key, name, function) in methods {
        lua.register_java_native(class, key, name, function, crate::vm::JavaNativeIdentity::RandomLib)?;
    }
    let index = Value::Str(lua.heap_mut().intern("__index")?);
    lua.heap_mut().rawset(class, index, Value::Table(class))?;

    let uniquifier = lua.heap_mut().new_userdata(SeedUniquifier::START)?;
    let registry = lua.registry();
    for (key, value) in [
        (CLASS_KEY, Value::Table(class)),
        (UNIQUIFIER_KEY, Value::Userdata(uniquifier)),
    ] {
        let key = Value::Str(lua.heap_mut().intern(key)?);
        lua.heap_mut().rawset(registry, key, value)?;
    }
    lua.register_java_native(
        lua.globals(),
        "newrandom",
        "newrandom",
        newrandom,
        crate::vm::JavaNativeIdentity::RandomLib,
    )?;
    Ok(())
}

/// `new Random()`, seeded as Java seeds it.
fn newrandom(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let nanos = ctx.now_nanos();
    let Value::Userdata(state) = registry_value(ctx, UNIQUIFIER_KEY) else {
        return Err(Error::runtime("RandomLib was not registered"));
    };
    let Value::Table(class) = registry_value(ctx, CLASS_KEY) else {
        return Err(Error::runtime("RandomLib was not registered"));
    };
    let random = match ctx.heap().userdata_mut::<SeedUniquifier>(state) {
        Some(uniquifier) => Random::from_clock(uniquifier, nanos),
        None => return Err(Error::runtime("RandomLib was not registered")),
    };
    let object = ctx.heap().new_userdata_with_metatable(random, class)?;
    ctx.push(Value::Userdata(object))?;
    Ok(Ret::Values(1))
}

/// `random:random()`, `random:random(upper)`, `random:random(lower, upper)`.
fn random(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let object = require_random(ctx, "random")?;
    let Some(min) = ctx.opt_number(2) else {
        let value = with_random(ctx, object, "random", Random::next_double)?;
        ctx.push(Value::Number(value))?;
        return Ok(Ret::Values(1));
    };
    // RandomLib.java:68-77 narrows both bounds to Java ints and works in int arithmetic from there.
    let (low, high) = match ctx.opt_number(3) {
        Some(max) => (double_to_int(min), double_to_int(max)),
        None => (1, double_to_int(min)),
    };
    let bound = high.wrapping_sub(low).wrapping_add(1);
    let draw = with_random(ctx, object, "random", |random| random.next_int_bound(bound))?
        // java.util.Random's own message for a bound that is not positive
        .ok_or_else(|| Error::java(crate::error::JavaException::IllegalArgument, "bound must be positive"))?;
    ctx.push(Value::Number(f64::from(low.wrapping_add(draw))))?;
    Ok(Ret::Values(1))
}

/// `random:seed(value)`: `setSeed(value.hashCode())`, which is how `math.randomseed` reaches it.
fn seed(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let object = require_random(ctx, "seed")?;
    let hash = hash_code(ctx, ctx.arg(2));
    with_random(ctx, object, "seed", |random| random.set_seed(i64::from(hash)))?;
    Ok(Ret::Values(0))
}

/// `Object.hashCode()` of the value Lua passed.
///
/// A number, a string, a boolean and nil hash exactly as Java hashes them. For a table, a function, a coroutine
/// or other userdata Java hashes identity, which no port can reproduce; this uses the reference's own index, so
/// it is stable within a run and arbitrary across runs, as Java's is.
fn hash_code(ctx: &Ctx<'_>, value: Value) -> i32 {
    match value {
        Value::Nil => 0,
        Value::Bool(true) => 1231,
        Value::Bool(false) => 1237,
        Value::Number(n) => double_hash_code(n),
        Value::Str(s) => {
            let units: Vec<u16> = ctx.vm.heap.string(s).units().collect();
            string_hash_code(&units)
        }
        Value::Table(t) => t.index as i32,
        Value::Function(f) => f.index as i32,
        Value::Thread(t) => t.index as i32,
        Value::Userdata(u) => u.index as i32,
    }
}

fn registry_value(ctx: &Ctx<'_>, key: &str) -> Value {
    ctx.vm.named_rawget(ctx.registry(), key)
}

/// `RandomLib.getRandom`: argument one must be there, and must be a random object.
fn require_random(ctx: &Ctx<'_>, name: &str) -> Result<UdRef, Error> {
    let value = ctx.require_arg(1, name)?;
    match value {
        Value::Userdata(object) if ctx.vm.heap.userdata::<Random>(object).is_some() => Ok(object),
        _ => Err(wrong_type(name)),
    }
}

fn with_random<T>(
    ctx: &mut Ctx<'_>,
    object: UdRef,
    name: &str,
    body: impl FnOnce(&mut Random) -> T,
) -> Result<T, Error> {
    match ctx.heap().userdata_mut::<Random>(object) {
        Some(random) => Ok(body(random)),
        None => Err(wrong_type(name)),
    }
}

fn wrong_type(name: &str) -> Error {
    Error::runtime(format!("First argument to {name} must be an object of type random."))
}
