//! Kahlua2's `LuaCompiler` functions: `loadstring`. (`loadstream` reads a Java `Reader` or `InputStream`, which has
//! no counterpart here; a host loads text with `Lua::load`.)

use crate::{Error, Lua, NativeFn, Ret, Value, vm::Ctx};

pub fn register(lua: &mut Lua) -> Result<(), Error> {
    let functions: &[(&str, NativeFn)] = &[("loadstring", loadstring)];
    for &(name, function) in functions {
        lua.register(name, function)?;
    }
    Ok(())
}

/// `loadstring(source [, name])`: the compiled chunk as a function over the caller's environment, or `nil` and the
/// message, as `LuaCompiler.loadstring` catches every failure into a second result.
fn loadstring(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    if ctx.nargs() < 1 {
        return failed(ctx, "not enough arguments");
    }
    let source = match ctx.arg(1) {
        // `LuaCompiler.loadstring` hands the lexer `source.getBytes("UTF-8")` through an `InputStreamReader`,
        // which is a round trip for any text and turns a lone surrogate into a question mark.
        Value::Str(s) => {
            let units = ctx.heap().string(s).units().collect::<Vec<u16>>();
            kahlua_java::decode_utf8(&kahlua_java::encode_utf8(&units))
        }
        Value::Nil => return failed(ctx, "No source given"),
        // `(String) callFrame.get(0)` on anything else, whose ClassCastException `loadstring` catches into
        // its second result.
        value => {
            let message = ctx.vm.cast_error(value, crate::java::class::STRING);
            let message = message.message.unwrap_or_default();
            return failed(ctx, &message);
        }
    };
    let name = match ctx.arg(2) {
        _ if ctx.nargs() < 2 => None,
        Value::Str(s) => Some(ctx.heap().string(s).to_utf8_lossy()),
        Value::Nil => None,
        // `(String) callFrame.get(1)`: the same ClassCastException, caught into the second result, so a name of
        // the wrong type refuses the chunk rather than compiling it anonymously.
        value => {
            let message = ctx.vm.cast_error(value, crate::java::class::STRING);
            let message = message.message.unwrap_or_default();
            return failed(ctx, &message);
        }
    };
    let compiled = match &name {
        Some(name) => kahlua_compiler::compile_units(&source, name),
        None => kahlua_compiler::compile_anonymous_units(&source),
    };
    match compiled {
        Ok(proto) => {
            let chunk = name.unwrap_or_else(|| proto.source.to_string());
            let env = ctx.environment();
            let function = ctx.load_proto(&proto, &chunk, env)?;
            ctx.push(Value::Function(function))?;
            Ok(Ret::Values(1))
        }
        Err(error) => failed(ctx, error.message()),
    }
}

fn failed(ctx: &mut Ctx<'_>, message: &str) -> Result<Ret, Error> {
    ctx.push(Value::Nil)?;
    ctx.push_str(message)?;
    Ok(Ret::Values(2))
}
