use crate::{
    Ctx, Error, Lua, NativeFn, Ret, Value, ValueType,
    vm::{Coroutine, NativeCode},
};

pub fn register(lua: &mut Lua) -> Result<(), Error> {
    let table = lua.heap_mut().new_table()?;
    // CoroutineLib's names, in its order: the table walks them in the order they were set.
    lua.register_java_native(
        table,
        "create",
        "coroutine.create",
        create,
        crate::vm::JavaNativeIdentity::CoroutineLib,
    )?;
    lua.register_java_code(
        table,
        "resume",
        "coroutine.resume",
        NativeCode::Resume,
        crate::vm::JavaNativeIdentity::CoroutineLib,
    )?;
    let functions: &[(&str, &str, NativeFn)] = &[
        ("yield", "coroutine.yield", yield_values),
        ("status", "coroutine.status", status),
        ("running", "coroutine.running", running),
    ];
    for &(key, name, function) in functions {
        lua.register_java_native(table, key, name, function, crate::vm::JavaNativeIdentity::CoroutineLib)?;
    }
    let key = Value::Str(lua.heap_mut().intern("__index")?);
    lua.heap_mut().rawset(table, key, Value::Table(table))?;
    lua.set_type_metatable(ValueType::Thread, Some(table));
    lua.set_global("coroutine", Value::Table(table))
}

fn create(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let value = ctx.require_arg(1, "create")?;
    let Value::Function(function) = value else {
        return Err(Error::runtime("argument must be a lua function"));
    };
    if function.is_native() {
        return Err(Error::runtime("argument must be a lua function"));
    }
    let co = ctx
        .vm
        .heap
        .new_coroutine(Coroutine::new(ctx.globals(), Some(function)), 0)?;
    ctx.push(Value::Thread(co))?;
    Ok(Ret::Values(1))
}

fn yield_values(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    Ok(Ret::Yield(ctx.nargs()))
}

fn status(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let Value::Thread(co) = ctx.require_arg(1, "status")? else {
        return Err(Error::runtime("argument must be a coroutine"));
    };
    let status = if co == ctx.vm.current {
        "running"
    } else {
        ctx.vm.co(co).status()
    };
    ctx.push_str(status)?;
    Ok(Ret::Values(1))
}

fn running(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let co = ctx.vm.current;
    ctx.push(if co == ctx.vm.main {
        Value::Nil
    } else {
        Value::Thread(co)
    })?;
    Ok(Ret::Values(1))
}
