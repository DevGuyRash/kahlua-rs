//! The natives the game's Kahlua has and upstream's does not.
//!
//! Every one is reproduced from what `tests/parity/*.lua` recorded in the game's own Kahlua
//! (`tests/parity/expected/*.pz.txt`); none is copied or decompiled from the game. The comment on each one
//! names the probe line that fixes its behaviour.

use kahlua::{Ctx, Error, Lua, Ret, TableRef, Value};

/// Adds what the game's libraries have beyond upstream's.
pub fn register(lua: &mut Lua) -> Result<(), Error> {
    let Value::Table(table) = lua.get_global("table") else {
        return Err(Error::runtime("the table library is missing"));
    };
    register_table(lua, table)?;
    Ok(())
}

fn register_table(lua: &mut Lua, table: TableRef) -> Result<(), Error> {
    // `tests/parity/globals.lua`: `table ipairs function` in the game, absent upstream, and the game's own
    // stdlib.lua is `ipairs = table.ipairs` where upstream's defines ipairs in Lua.
    lua.register_in(table, "ipairs", "ipairs", ipairs)?;
    Ok(())
}

/// `table.ipairs(t)`: the iterator, the table and 0, as Lua 5.1's `ipairs` returns them.
///
/// `tests/parity/tables.lua` fixes what it walks: it stops at the first nil (`ipairs hole`), and whether it
/// reaches through `__index` is recorded by `ipairs through __index`.
fn ipairs(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let table = ctx.require_arg(1, "ipairs")?;
    let step = ctx.new_native("ipairs_iterator", ipairs_step, &[])?;
    ctx.push(Value::Function(step))?;
    ctx.push(table)?;
    ctx.push(Value::Number(0.0))?;
    Ok(Ret::Values(3))
}

fn ipairs_step(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let table = ctx.arg(1);
    let index = match ctx.arg(2) {
        Value::Number(index) => index + 1.0,
        other => {
            return Err(Error::runtime(format!(
                "ipairs expected a number, got {}",
                other.type_name()
            )));
        }
    };
    let value = ctx.index(table, Value::Number(index))?;
    if value.is_nil() {
        return Ok(Ret::Values(0));
    }
    ctx.push(Value::Number(index))?;
    ctx.push(value)?;
    Ok(Ret::Values(2))
}
