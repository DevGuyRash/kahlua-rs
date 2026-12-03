use crate::{
    Ctx, Error, Lua, Ret, Value,
    java::{self, class},
    vm::{Name, NativeCode},
};

pub fn register(lua: &mut Lua) -> Result<(), Error> {
    let functions = [
        ("print", NativeCode::Host(print)),
        ("select", NativeCode::Select),
        ("type", NativeCode::Host(type_of)),
        ("tostring", NativeCode::ToString),
        ("tonumber", NativeCode::Host(tonumber)),
        ("getmetatable", NativeCode::Host(getmetatable)),
        ("setmetatable", NativeCode::Host(setmetatable)),
        ("error", NativeCode::Host(error)),
        ("unpack", NativeCode::Host(unpack)),
        ("setfenv", NativeCode::Host(setfenv)),
        ("getfenv", NativeCode::Host(getfenv)),
        ("rawequal", NativeCode::Host(rawequal)),
        ("rawset", NativeCode::Host(rawset)),
        ("rawget", NativeCode::Host(rawget)),
        ("collectgarbage", NativeCode::Host(collectgarbage)),
        ("debugstacktrace", NativeCode::Host(debugstacktrace)),
        ("bytecodeloader", NativeCode::Host(bytecodeloader)),
    ];
    lua.register_java_code(
        lua.globals(),
        "pcall",
        "pcall",
        NativeCode::ProtectedCall,
        crate::vm::JavaNativeIdentity::BaseLib,
    )?;
    for (name, code) in functions {
        lua.register_java_code(lua.globals(), name, name, code, crate::vm::JavaNativeIdentity::BaseLib)?;
    }
    Ok(())
}

pub(super) fn require_count(ctx: &Ctx<'_>, n: usize) -> Result<(), Error> {
    if ctx.nargs() < n {
        Err(Error::runtime("Not enough arguments"))
    } else {
        Ok(())
    }
}

fn result(ctx: &mut Ctx<'_>, value: Value) -> Result<Ret, Error> {
    ctx.push(value)?;
    Ok(Ret::Values(1))
}

fn print(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let key = Value::Str(ctx.heap().intern("tostring")?);
    let fun = ctx.index(Value::Table(ctx.globals()), key)?;
    ctx.push(fun)?;
    let mut line = String::new();
    for n in 1..=ctx.nargs() {
        if n > 1 {
            line.push('\t');
        }
        let value = ctx.call_meta(fun, [ctx.arg(n), Value::Nil, Value::Nil])?;
        line.push_str(&ctx.vm.heap.java_string(value, false));
    }
    ctx.vm.output.write_line(&line);
    Ok(Ret::Values(0))
}

pub(crate) fn select(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    require_count(ctx, 1)?;
    let arg = ctx.arg(1);
    let is_count = match arg {
        Value::Str(string) => ctx.heap().string(string).units().next() == Some(u16::from(b'#')),
        _ => false,
    };
    if is_count {
        return result(ctx, Value::Number((ctx.nargs() - 1) as f64));
    }
    // `BaseLib.select` hands `rawTonumber(arg1)` straight to `fromDouble`, so anything that is not a number
    // and not a numeric string is a null there.
    let index = ctx.opt_number(1).ok_or_else(|| java::from_double_null(ctx.dialect()))?;
    Ok(Ret::Values(select_suffix(index, ctx.nargs())))
}

pub(crate) fn select_suffix(index: f64, nargs: usize) -> usize {
    let index = index as i32;
    let n = nargs as i32;
    if (1..n).contains(&index) {
        (n - index) as usize
    } else {
        0
    }
}

fn type_of(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    require_count(ctx, 1)?;
    ctx.push_str(ctx.arg(1).type_name())?;
    Ok(Ret::Values(1))
}

pub(crate) fn tostring(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    require_count(ctx, 1)?;
    let value = ctx.tostring_value(ctx.arg(1))?;
    result(ctx, value)
}

fn tonumber(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    require_count(ctx, 1)?;
    let arg = ctx.arg(1);
    // A number comes back as it went in; a string's number is boxed through `KahluaUtil.toDouble`.
    let dialect = ctx.vm.dialect;
    let value = if let (1, Value::Number(n)) = (ctx.nargs(), arg) {
        Some(n)
    } else if ctx.nargs() == 1 {
        ctx.opt_number(1).map(|n| dialect.boxed(n))
    } else {
        let text = match arg {
            Value::Str(s) => Some(s),
            Value::Nil => None,
            _ => return Err(ctx.vm.cast_error(arg, class::STRING)),
        };
        let base = ctx
            .opt_number(2)
            .ok_or_else(|| Error::runtime("Argument 2 must be a number"))?;
        let radix = base as i32;
        if f64::from(radix) != base {
            return Err(Error::runtime("base is not an integer"));
        }
        if !(2..=36).contains(&radix) {
            return Err(Error::runtime("base out of range"));
        }
        // A nil got past the cast, as a Java null does, and `KahluaUtil.tonumber` is where it fails.
        let text = text.ok_or_else(|| java::tonumber_null(dialect, radix))?;
        let units: Vec<u16> = ctx.heap().string(text).units().collect();
        kahlua_java::tonumber(&units, radix as u32).map(|n| dialect.boxed(n))
    };
    result(ctx, value.map_or(Value::Nil, Value::Number))
}

fn getmetatable(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    require_count(ctx, 1)?;
    let value = ctx.arg(1);
    let protected = ctx.vm.meta(value, Name::Metatable)?;
    let meta = if protected.is_nil() {
        ctx.vm.metatable(value).map_or(Value::Nil, Value::Table)
    } else {
        protected
    };
    result(ctx, meta)
}

fn setmetatable(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    require_count(ctx, 2)?;
    let object = ctx.arg(1);
    let new_meta = match ctx.arg(2) {
        Value::Table(table) => Some(table),
        Value::Nil => None,
        value => return Err(ctx.vm.cast_error(value, class::KAHLUA_TABLE)),
    };
    if object.is_nil() {
        return Err(Error::runtime("Expected table, got nil"));
    }
    if let Some(old_meta) = ctx.vm.metatable(object) {
        let key = Value::Str(ctx.vm.name(Name::Metatable));
        if !ctx.index(Value::Table(old_meta), key)?.is_nil() {
            return Err(Error::runtime("cannot change a protected metatable"));
        }
    }
    let Value::Table(table) = object else {
        return Err(Error::runtime("Could not set metatable for object"));
    };
    ctx.heap().set_metatable(table, new_meta);
    result(ctx, object)
}

fn error(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    if ctx.nargs() == 0 {
        return Ok(Ret::Values(0));
    }
    let mut error = Error::raised(ctx.arg(1));
    error.by_error = true;
    // BaseLib.java:282–289 treats the second argument as a trace prefix, even when it is a number.
    if let Some(prefix) = ctx.vm.raw_string(ctx.arg(2))? {
        error.text_mut().prefix = Some(ctx.heap().string(prefix).units().collect());
    }
    Err(error)
}

/// The table argument of a `BaseLib` method, or `None` for a nil, which Java's cast lets through.
fn table_arg(ctx: &Ctx<'_>, n: usize) -> Result<Option<crate::TableRef>, Error> {
    match ctx.arg(n) {
        Value::Table(table) => Ok(Some(table)),
        Value::Nil => Ok(None),
        value => Err(ctx.vm.cast_error(value, class::KAHLUA_TABLE)),
    }
}

/// A `KahluaTable` method on the table a `BaseLib` method was handed, which is null when it was nil.
fn base_table(ctx: &Ctx<'_>, table: Option<crate::TableRef>, method: &str) -> Result<crate::TableRef, Error> {
    table.ok_or_else(|| java::invoke_with(ctx.dialect(), method, java::Null::NamedSlot(java::METHOD_TABLE, "t")))
}

fn unpack(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    require_count(ctx, 1)?;
    let table = table_arg(ctx, 1)?;
    let bound = |ctx: &Ctx<'_>, n| match ctx.arg(n) {
        Value::Number(n) => Ok(Some(n as i32)),
        Value::Nil => Ok(None),
        value => Err(ctx.vm.cast_error(value, class::DOUBLE)),
    };
    // Kahlua reads the bounds in this order, and only asks the table for its length when the last one is
    // absent, so `unpack(nil, 1, 2)` fails at the first `rawget` instead (BaseLib.java:242–276).
    let first = bound(ctx, 2)?.unwrap_or(1);
    let last = match bound(ctx, 3)? {
        Some(last) => last,
        None => {
            let table = base_table(ctx, table, java::TABLE_LEN)?;
            ctx.heap().length(table)? as i32
        }
    };
    let count = last.wrapping_sub(first).wrapping_add(1).max(0) as usize;
    // Kahlua writes the results over the arguments (`setTop(nReturnValues)`), so a result costs no
    // stack slot of its own and `unpack` reaches the same length against the same limit.
    ctx.set_top(count)?;
    for i in 0..count {
        let table = base_table(ctx, table, java::TABLE_RAWGET)?;
        let key = Value::Number(f64::from(first.wrapping_add(i as i32)));
        let value = ctx.heap().get(table, key)?;
        ctx.set_slot(i, value)?;
    }
    Ok(Ret::Values(count))
}

fn setfenv(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    require_count(ctx, 2)?;
    let arg = ctx.arg(1);
    if ctx.arg(2).is_nil() {
        return Err(Error::runtime("expected a table"));
    }
    // `BaseLib.setfenv` asserts the new environment is not null itself, and the nil case above is that
    // assertion, so what is left here is a value of the wrong type.
    let env = base_table(ctx, table_arg(ctx, 2)?, java::TABLE_LEN)?;
    let lua_function = match arg {
        Value::Function(f) if !f.is_native() => Some(f),
        _ => None,
    };
    let function = if let Some(f) = lua_function {
        f
    } else {
        let level = ctx
            .opt_number(1)
            .ok_or_else(|| Error::runtime("expected a lua function or a number"))? as i32;
        if level == 0 {
            ctx.vm.set_environment(env);
            return Ok(Ret::Values(0));
        }
        if level < 0 {
            return Err(Error::runtime("Level must be non-negative"));
        }
        let function = ctx.vm.frame_at(level as usize)?;
        if function.is_native() {
            return Err(Error::runtime(format!("No closure found at this level: {level}")));
        }
        function
    };
    ctx.vm.heap.closures.get_mut(function.arena_handle()).env = env;
    result(ctx, arg)
}

fn getfenv(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let arg = if ctx.nargs() == 0 {
        Value::Number(1.0)
    } else {
        ctx.arg(1)
    };
    let env = match arg {
        Value::Nil => ctx.globals(),
        Value::Function(f) if f.is_native() => ctx.globals(),
        Value::Function(f) => ctx.vm.heap.closure(f).env,
        _ => {
            let level = ctx
                .vm
                .raw_number(arg)
                .ok_or_else(|| Error::runtime("Expected number"))? as i32;
            if level < 0 {
                return Err(Error::runtime("level must be non-negative"));
            }
            let function = ctx.vm.frame_at(level as usize)?;
            if function.is_native() {
                ctx.globals()
            } else {
                ctx.vm.heap.closure(function).env
            }
        }
    };
    result(ctx, Value::Table(env))
}

fn rawequal(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    require_count(ctx, 2)?;
    result(ctx, Value::Bool(ctx.arg(1) == ctx.arg(2)))
}

fn rawset(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    require_count(ctx, 3)?;
    let table = base_table(ctx, table_arg(ctx, 1)?, java::TABLE_RAWSET)?;
    let (key, value) = (ctx.arg(2), ctx.arg(3));
    ctx.heap().rawset(table, key, value)?;
    result(ctx, Value::Table(table))
}

fn rawget(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    require_count(ctx, 2)?;
    let table = base_table(ctx, table_arg(ctx, 1)?, java::TABLE_RAWGET)?;
    let key = ctx.arg(2);
    let value = ctx.heap().get(table, key)?;
    result(ctx, value)
}

fn collectgarbage(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let arg = ctx.arg(1);
    let option = match arg {
        Value::Nil => Some("collect"),
        Value::Str(s) => ["step", "collect", "count"]
            .into_iter()
            .find(|option| ctx.heap().string(s).is(option.encode_utf16())),
        _ => None,
    };
    match option {
        Some("step" | "collect") => {
            ctx.vm.request_collection();
            Ok(Ret::Values(0))
        }
        Some("count") => {
            let used = ctx.vm.heap.memory_used();
            let total = ctx.vm.heap.limit.unwrap_or(used).max(used);
            for bytes in [used, total - used, total] {
                ctx.push(Value::Number(bytes as f64 / 1024.0))?;
            }
            Ok(Ret::Values(3))
        }
        _ => {
            let mut message: Vec<_> = "invalid option: ".encode_utf16().collect();
            ctx.vm.heap.append_java_units(&mut message, arg, false);
            Err(Error::runtime_units(message))
        }
    }
}

fn debugstacktrace(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let thread = match ctx.arg(1) {
        Value::Nil => ctx.vm.current,
        Value::Thread(co) => co,
        value => return Err(ctx.vm.cast_error(value, class::COROUTINE)),
    };
    let bound = |n, default| {
        ctx.opt_number(n)
            .map_or(default, |value| (value as i32).max(0) as usize)
    };
    let trace = ctx
        .vm
        .trace(thread, bound(2, 0), bound(3, i32::MAX as usize), bound(4, 0));
    let trace = ctx.heap().intern_units(&trace)?;
    ctx.push(Value::Str(trace))?;
    Ok(Ret::Values(1))
}

fn bytecodeloader(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let module = ctx.check_str(1, "loader")?;
    let module = ctx.heap().string(module).to_utf8_lossy();
    let env = ctx.globals();
    // `BaseLib.bytecodeloader` reads `package.classpath` without checking either, so an environment with no
    // `package` table fails at the `rawget` and one without a `classpath` at `classpath.length()`.
    let package = match ctx.vm.named_get(env, "package")? {
        Value::Table(package) => package,
        Value::Nil => {
            return Err(java::invoke_with(
                ctx.dialect(),
                java::TABLE_RAWGET,
                java::Null::NamedSlot(java::METHOD_TABLE, "packageTable"),
            ));
        }
        value => return Err(ctx.vm.cast_error(value, class::KAHLUA_TABLE)),
    };
    let classpath = match ctx.vm.named_get(package, "classpath")? {
        Value::Str(path) => ctx.heap().string(path).to_utf8_lossy(),
        Value::Nil => {
            return Err(java::invoke_with(
                ctx.dialect(),
                java::STRING_LENGTH,
                java::Null::NamedSlot(java::LOADER_CLASSPATH, "classpath"),
            ));
        }
        value => return Err(ctx.vm.cast_error(value, class::STRING)),
    };
    if let Some(load) = ctx.vm.bytecode_loader {
        for dir in classpath.split(';').filter(|dir| !dir.is_empty()) {
            let separator = if dir.ends_with('/') { "" } else { "/" };
            let path = format!("{dir}{separator}{module}.lbc");
            if let Some(proto) = load(&path)? {
                let closure = ctx.vm.load_proto(&proto, "", env)?;
                return result(ctx, Value::Function(closure));
            }
        }
    }
    ctx.push_str(&format!("Could not find the bytecode for '{module}' in classpath"))?;
    Ok(Ret::Values(1))
}
