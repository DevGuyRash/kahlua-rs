//! The natives the game's Kahlua has and upstream's does not.
//!
//! Every one is reproduced from what `tests/parity/*.lua` recorded in the game's own Kahlua
//! (`tests/parity/expected/*.pz.txt`); none is copied or decompiled from the game. The comment on each one
//! names the recorded lines that fix its behaviour, and `tests/parity/expected/globals.pz.txt` is what says
//! which names exist at all: beyond upstream the game has `table.ipairs`, `string.trim`, `string.split`,
//! `string.contains` and `string.sort`, and it lacks `math.random`, `math.randomseed`, `serialize`,
//! `deserialize` and `pp`, which follows from its own `stdlib.lua` and from loading no `serialize.lua`.

use kahlua::{Ctx, Error, Lua, Ret, Value};

/// Adds what the game's libraries have beyond upstream's.
pub fn register(lua: &mut Lua) -> Result<(), Error> {
    let Value::Table(table) = lua.get_global("table") else {
        return Err(Error::runtime("the table library is missing"));
    };
    // table.ipairs: `globals.pz.txt` has it, and the install's own stdlib.lua is `ipairs = table.ipairs`
    // where upstream's defines ipairs in Lua.
    lua.register_in(table, "ipairs", "table.ipairs", ipairs)?;

    let Value::Table(string) = lua.get_global("string") else {
        return Err(Error::runtime("the string library is missing"));
    };
    let functions: &[(&str, kahlua::NativeFn)] =
        &[("trim", trim), ("split", split), ("contains", contains), ("sort", sort)];
    for &(key, function) in functions {
        lua.register_in(string, key, &format!("string.{key}"), function)?;
    }
    Ok(())
}

/// `table.ipairs(t)`: the iterator, the table and 0, as Lua 5.1's `ipairs` returns them.
///
/// `tables.pz.txt` fixes what it walks: `ipairs walk 1a,2b,3c`, `ipairs hole 1a 1` (it stops at the first
/// nil), `ipairs empty 0`, and `ipairs through __index [] 0` — it reads the table raw, where the `ipairs`
/// upstream defines in Lua reads `t[i]` and so goes through `__index`. `ipairs nil` fails with
/// "Expected a table", the wording `table.pairs` uses for the same refusal.
fn ipairs(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let table = ctx.arg(1);
    if !matches!(table, Value::Table(_)) {
        return Err(Error::runtime("Expected a table"));
    }
    let step = ctx.new_native("ipairs_iterator", ipairs_step, &[])?;
    ctx.push(Value::Function(step))?;
    ctx.push(table)?;
    ctx.push(Value::Number(0.0))?;
    Ok(Ret::Values(3))
}

fn ipairs_step(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let Value::Table(table) = ctx.arg(1) else {
        return Err(Error::runtime("Expected a table"));
    };
    let index = match ctx.arg(2) {
        Value::Number(index) => index + 1.0,
        other => {
            return Err(Error::runtime(format!("Expected a number, got {}", other.type_name())));
        }
    };
    let value = ctx.heap().rawget(table, Value::Number(index));
    if value.is_nil() {
        return Ok(Ret::Values(0));
    }
    ctx.push(Value::Number(index))?;
    ctx.push(value)?;
    Ok(Ret::Values(2))
}

/// `string.trim(s)`: `strings.pz.txt` has `trim "  padded  "` as `padded` and `trim "\t x \n"` as `x`, so it
/// strips from both ends every unit up to and including a space, which is Java's own `String.trim`.
fn trim(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let text = ctx.check_str(1, "trim")?;
    let units: Vec<u16> = ctx.heap().string(text).units().collect();
    let mut start = 0;
    let mut end = units.len();
    while start < end && units[start] <= u16::from(b' ') {
        start += 1;
    }
    while end > start && units[end - 1] <= u16::from(b' ') {
        end -= 1;
    }
    let trimmed = ctx.heap().intern_units(&units[start..end])?;
    ctx.push(Value::Str(trimmed))?;
    Ok(Ret::Values(1))
}

/// `string.split(s, separator)`: the parts between occurrences of the separator, with the empty parts at the
/// end dropped.
///
/// `strings.pz.txt` fixes every rule here: `a,b,c` splits into three, `""` into one empty part, `abc` into
/// one part, `a,b,` into **two** (the empty part at the end is dropped), `,a` into two (an empty part at the
/// start is kept), `a,,b` into three, `a::b::c` on `::` into three, `aaa` on `a` into **none** (every part
/// was empty), and `abc` on the empty separator into three. That is Java's `String.split(regex)` with its
/// limit of zero.
///
/// The separator the game takes is a Java regular expression — `split "a.b" "."` records no parts at all,
/// which only a pattern that matches any character explains. This takes it as the literal text it almost
/// always is in a mod; a host that needs a pattern separator splits the string itself. A separator with no
/// regular-expression metacharacter behaves identically either way.
fn split(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let text = ctx.check_str(1, "split")?;
    let separator = ctx.check_str(2, "split")?;
    let units: Vec<u16> = ctx.heap().string(text).units().collect();
    let pattern: Vec<u16> = ctx.heap().string(separator).units().collect();
    let parts = ctx.heap().new_table()?;
    let mut index = 1.0;
    let mut start = 0;
    let mut at = 0;
    let step = pattern.len().max(1);
    while at + step <= units.len() {
        if pattern.is_empty() {
            // Java's split("") cuts between every pair of units, and not before the first.
            if at > 0 {
                let part = ctx.heap().intern_units(&units[start..at])?;
                ctx.heap().rawset(parts, Value::Number(index), Value::Str(part))?;
                index += 1.0;
                start = at;
            }
            at += 1;
            continue;
        }
        if units[at..at + pattern.len()] == pattern[..] {
            let part = ctx.heap().intern_units(&units[start..at])?;
            ctx.heap().rawset(parts, Value::Number(index), Value::Str(part))?;
            index += 1.0;
            at += pattern.len();
            start = at;
        } else {
            at += 1;
        }
    }
    let last = ctx.heap().intern_units(&units[start..])?;
    ctx.heap().rawset(parts, Value::Number(index), Value::Str(last))?;
    // Java's split with a limit of zero drops the empty parts at the end.
    while index >= 1.0 {
        match ctx.heap().rawget(parts, Value::Number(index)) {
            Value::Str(text) if ctx.heap().string(text).is_empty() => {
                ctx.heap().rawset(parts, Value::Number(index), Value::Nil)?;
                index -= 1.0;
            }
            _ => break,
        }
    }
    ctx.push(Value::Table(parts))?;
    Ok(Ret::Values(1))
}

/// `string.contains(s, part)`: `strings.pz.txt` has `contains "hello" "ell"` true and `contains "hello" "xyz"`
/// false, so it is a plain search, not a pattern.
fn contains(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let text = ctx.check_str(1, "contains")?;
    let part = ctx.check_str(2, "contains")?;
    let units: Vec<u16> = ctx.heap().string(text).units().collect();
    let needle: Vec<u16> = ctx.heap().string(part).units().collect();
    let found = needle.is_empty()
        || units
            .windows(needle.len().max(1))
            .any(|window| window == needle.as_slice());
    ctx.push(Value::Bool(found))?;
    Ok(Ret::Values(1))
}

/// `string.sort(a, b)`: whether `a` sorts after `b`, which is the comparator a descending `table.sort` wants.
///
/// `strings.pz.txt` fixes it: `sort "b" "a"` is true, `sort "a" "b"` false, `sort "a" "a"` false, and
/// `sort 2 10` is true, which only a comparison of the texts explains, "2" coming after "10". The refusals
/// recorded there are `bad argument #1 to 'sort' (string expected, got nil)` for a table and
/// `missing argument #2 to 'sort'` for one argument, so both are strings the way `check_str` requires them.
fn sort(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let first = ctx.check_str(1, "sort")?;
    let second = ctx.check_str(2, "sort")?;
    let (left, right) = (
        ctx.heap().string(first).units().collect::<Vec<u16>>(),
        ctx.heap().string(second).units().collect::<Vec<u16>>(),
    );
    ctx.push(Value::Bool(left > right))?;
    Ok(Ret::Values(1))
}
