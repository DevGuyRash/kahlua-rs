use kahlua::{Dialect, Error, ErrorKind, Lua, Ret, Value};
use kahlua_compiler::{compile_units_with_names, dump, load_binary};

fn dialect() -> Dialect {
    Dialect {
        token_function_names: true,
        java_error_messages: true,
        coroutine_error_halts: true,
        tostring_writes_entries: true,
        ..Dialect::default()
    }
}

fn run(lua: &mut Lua, source: &str, name: &str) -> Result<Vec<Value>, Error> {
    let root = lua.load(source, name)?;
    lua.call(root, &[])
}

fn string(lua: &Lua, value: Value) -> String {
    let Value::Str(text) = value else {
        panic!("expected a string, got {value:?}");
    };
    lua.heap().string(text).to_utf8_lossy()
}

#[test]
fn compiler_names_are_for_diagnostics_and_the_host_gets_the_source_position() {
    let mut lua = Lua::new_bare();
    lua.set_dialect(Dialect {
        token_function_names: true,
        ..Dialect::default()
    });
    for (source, frame) in [
        (
            "local function inner() local t; return t.x end\nreturn inner()",
            "inner",
        ),
        ("return (function() local t; return t.x end)()", "null"),
    ] {
        let error = run(&mut lua, source, "host.lua").unwrap_err();
        assert_eq!(error.chunk.as_deref(), Some("host.lua"));
        assert_eq!(error.line, Some(1));
        assert_eq!(error.traceback, format!("at {frame}:1\n"));
    }
}

#[test]
fn java_error_messages_add_classes_at_the_correct_call_boundaries() {
    let mut lua = Lua::new_bare();
    lua.set_dialect(Dialect {
        java_error_messages: true,
        ..Dialect::default()
    });
    let error = run(&mut lua, "local missing; missing()", "f").unwrap_err();
    assert_eq!(
        error.message.as_deref(),
        Some("Object tried to call nil in f java.lang.RuntimeException")
    );
    let error = run(&mut lua, "local t; return t.y", "f").unwrap_err();
    assert_eq!(
        error.message.as_deref(),
        Some("attempted index: y of non-table: null java.lang.RuntimeException")
    );
    let results = run(
        &mut lua,
        "local _, x = pcall(table.remove, nil); local _, y = pcall(error, 17); return x, y",
        "f",
    )
    .unwrap();
    assert_eq!(
        string(&lua, results[0]),
        "java.lang.NullPointerException Cannot invoke \"se.krka.kahlua.vm.KahluaTable.len()\" because \"t\" is null in table.remove java.lang.RuntimeException"
    );
    assert_eq!(
        string(&lua, results[1]),
        "se.krka.kahlua.vm.KahluaException 17.0 in error java.lang.RuntimeException"
    );
}

#[cfg(all(target_arch = "x86_64", target_pointer_width = "64"))]
#[test]
fn prototype_names_do_not_change_the_preexisting_load_budget() {
    const SOURCE: &str = "return function() end";
    // c859bcf charges two 152-byte prototype slots. Debug generations
    // widen the root closure slot (40 to 48) and child reference (4 to 8).
    let (closure, child) = if cfg!(debug_assertions) { (48, 8) } else { (40, 4) };
    let budget = 2 * 152 + closure + child + 4 * (4 + 4) + 2 * "chunk.lua".len();
    for dialect in [Dialect::default(), dialect()] {
        for extra in [budget - 1, budget] {
            let mut lua = Lua::new_bare();
            lua.set_dialect(dialect);
            lua.set_memory_limit(lua.memory_used() + extra);
            let result = lua.load(SOURCE, "chunk.lua");
            if extra < budget {
                assert_eq!(result.unwrap_err().kind, ErrorKind::Memory);
            } else {
                assert!(result.is_ok(), "{result:?}");
            }
        }
    }
}

#[test]
fn a_dumped_prototype_keeps_a_named_child() {
    let source = "local function inner() local t; return t.x end; return inner";
    for dialect in [Dialect::default(), dialect()] {
        let units: Vec<_> = source.encode_utf16().collect();
        let proto = compile_units_with_names(&units, Some("outer.lua"), dialect.token_function_names).unwrap();
        let decoded = load_binary(&dump(&proto), "fallback.lua").unwrap();
        let mut lua = Lua::new_bare();
        lua.set_dialect(dialect);
        let root = lua.load_proto(decoded, "outer.lua").unwrap();
        let child = lua.call(root, &[]).unwrap()[0];
        let error = lua.call(child, &[]).unwrap_err();
        let trace = if dialect.token_function_names {
            "at inner:1\n"
        } else {
            "at outer.lua:1\n"
        };
        assert_eq!(error.chunk.as_deref(), Some("outer.lua"));
        assert_eq!(error.traceback, trace);
    }
}

#[test]
fn native_object_formatting_belongs_to_the_registered_builtin() {
    fn fail(_: &mut kahlua::Ctx<'_>) -> Result<Ret, Error> {
        Err(Error::runtime("host failure"))
    }

    let mut lua = Lua::new_bare();
    lua.set_dialect(dialect());
    let result = run(
        &mut lua,
        "local function show(f) return tostring(setmetatable({}, {__tostring=function() return f end})) end; return show(os.date), show(os.time), show(loadstring)",
        "natives.lua",
    )
    .unwrap();
    let date = string(&lua, result[0]);
    let time = string(&lua, result[1]);
    for name in [&date, &time] {
        let identity = name.strip_prefix("se.krka.kahlua.stdlib.OsLib@").unwrap();
        assert!(
            !identity.is_empty() && identity.bytes().all(|digit| digit.is_ascii_hexdigit()),
            "{name}"
        );
    }
    assert_ne!(date, time);
    let compiler = string(&lua, result[2]);
    let identity = compiler
        .strip_prefix("se.krka.kahlua.luaj.compiler.LuaCompiler@")
        .unwrap();
    assert!(
        !identity.is_empty() && identity.bytes().all(|digit| digit.is_ascii_hexdigit()),
        "{compiler}"
    );

    for name in ["random", "seed", "newrandom", "os.time", "loadstring"] {
        let native = lua.register(name, fail).unwrap();
        let error = lua.call(Value::Function(native), &[]).unwrap_err();
        assert_eq!(
            error.message.as_deref(),
            Some(format!("java.lang.RuntimeException host failure in {name} java.lang.RuntimeException").as_str())
        );
        assert_eq!(error.traceback, format!("at {name}\n"));
    }

    let mut lua = Lua::new_bare();
    let error = run(
        &mut lua,
        "return tostring(setmetatable({}, {__tostring=function() return os.date end}))",
        "natives.lua",
    )
    .unwrap_err();
    assert_eq!(
        error.message.as_deref(),
        Some(
            "class se.krka.kahlua.stdlib.OsLib cannot be cast to class java.lang.String (se.krka.kahlua.stdlib.OsLib is in unnamed module of loader 'app'; java.lang.String is in module java.base of loader 'bootstrap')"
        )
    );
}

#[test]
fn logger_failure_leaves_the_coroutine_switched() {
    let mut lua = Lua::new_bare();
    lua.set_dialect(dialect());
    let error = run(
        &mut lua,
        "local f = loadstring('return function() return {} + 1 end', 'child')(); coroutine.resume(coroutine.create(f))",
        "logger.lua",
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Halted);
    assert_eq!(
        error.message.as_deref(),
        Some("Internal Kahlua error - coroutine changed in pcall")
    );
}

#[test]
fn assignments_to_globals_update_error_names_without_changing_the_trace() {
    let mut lua = Lua::new_bare();
    lua.set_dialect(dialect());
    let error = run(
        &mut lua,
        "local function original() return {} + 1 end; first = original; last = original; last = nil; return first()",
        "alias.lua",
    )
    .unwrap_err();
    assert_eq!(
        error.message.as_deref(),
        Some("__add not defined for operands in last java.lang.RuntimeException")
    );
    assert_eq!(error.traceback, "at original:1\n");
}

#[test]
fn java_error_formatting_keeps_isolated_utf16_units() {
    let mut lua = Lua::new_bare();
    lua.set_dialect(dialect());
    let results = run(
        &mut lua,
        "local s = string.char(55296); local _, a = pcall(error, s); local function bad() local t; return t[s] end; local _, b = pcall(bad); return a, b",
        "units.lua",
    )
    .unwrap();
    assert_eq!(results.len(), 2);
    for (value, prefix) in results
        .into_iter()
        .zip(["se.krka.kahlua.vm.KahluaException ", "attempted index: "])
    {
        let Value::Str(text) = value else {
            panic!("expected an error string");
        };
        assert_eq!(lua.heap().string(text).units().nth(prefix.len()), Some(55296));
    }
}

#[test]
fn a_host_traceback_survives_unwinding() {
    fn hosted(_: &mut kahlua::Ctx<'_>) -> Result<Ret, Error> {
        let mut error = Error::runtime("host failure");
        error.traceback = "host frame\n".to_owned();
        Err(error)
    }

    for dialect in [Dialect::default(), dialect()] {
        let mut lua = Lua::new_bare();
        lua.set_dialect(dialect);
        let host = lua.register("hosted", hosted).unwrap();
        let error = lua.call(Value::Function(host), &[]).unwrap_err();
        assert_eq!(error.traceback, "host frame\nat hosted\n");
    }
}

#[test]
fn a_host_can_translate_a_rethrown_error() {
    fn translate(ctx: &mut kahlua::Ctx<'_>) -> Result<Ret, Error> {
        let mut error = ctx.call(ctx.arg(1), &[]).unwrap_err();
        error.message = Some("host replacement".to_owned());
        error.traceback = "translated trace\n".to_owned();
        Err(error)
    }

    for dialect in [Dialect::default(), dialect()] {
        let mut lua = Lua::new_bare();
        lua.set_dialect(dialect);
        let child = lua.load("local t; return t.x", "source.lua").unwrap();
        let native = lua.register("translate", translate).unwrap();
        let error = lua.call(Value::Function(native), &[child]).unwrap_err();
        let message = if dialect.java_error_messages {
            "java.lang.RuntimeException host replacement in translate java.lang.RuntimeException"
        } else {
            "host replacement"
        };
        assert_eq!(error.message.as_deref(), Some(message));
        assert_eq!(error.traceback, "translated trace\nat translate\n");
    }
}

#[test]
fn ctx_index_exposes_host_text() {
    fn index_nil(ctx: &mut kahlua::Ctx<'_>) -> Result<Ret, Error> {
        let key = Value::Str(ctx.heap().intern("x")?);
        let error = ctx.index(Value::Nil, key).unwrap_err();
        let message = if ctx.dialect().java_error_messages {
            "attempted index: x of non-table: null"
        } else {
            "attempted index of non-table: null"
        };
        assert_eq!(error.message.as_deref(), Some(message));
        Ok(Ret::Values(0))
    }

    for dialect in [Dialect::default(), dialect()] {
        let mut lua = Lua::new_bare();
        lua.set_dialect(dialect);
        let native = lua.register("index_nil", index_nil).unwrap();
        lua.call(Value::Function(native), &[]).unwrap();
    }
}

#[test]
fn binary_origin_and_explicit_equal_child_name_are_independent() {
    let source = "local function inner() local t; return t.x end; return inner";
    let units: Vec<_> = source.encode_utf16().collect();
    for (name, origin, expected_origin) in [("inner", "host.lua", "host.lua"), ("outer.lua", "", "outer.lua")] {
        let proto = compile_units_with_names(&units, Some(name), true).unwrap();
        let decoded = load_binary(&dump(&proto), "fallback.lua").unwrap();
        let mut lua = Lua::new_bare();
        lua.set_dialect(dialect());
        let root = lua.load_proto(decoded, origin).unwrap();
        let child = lua.call(root, &[]).unwrap()[0];
        let error = lua.call(child, &[]).unwrap_err();
        assert_eq!(error.chunk.as_deref(), Some(expected_origin));
        assert_eq!(error.traceback, "at inner:1\n");
    }
}

#[test]
fn binary_reload_charges_the_source_origin() {
    let source = "local function inner() end; return inner";
    let name = "outer.lua";
    let mut source_lua = Lua::new_bare();
    source_lua.set_dialect(dialect());
    source_lua.load(source, name).unwrap();

    let units: Vec<_> = source.encode_utf16().collect();
    let proto = compile_units_with_names(&units, Some(name), true).unwrap();
    let mut binary_lua = Lua::new_bare();
    binary_lua.set_dialect(dialect());
    let decoded = load_binary(&dump(&proto), "").unwrap();
    binary_lua.load_proto(decoded, "").unwrap();

    // This source does not need local-variable or upvalue-name records to load.
    assert_eq!(binary_lua.memory_used(), source_lua.memory_used());
}

#[test]
fn a_short_null_name_dump_runs_out_of_code_words() {
    let units: Vec<_> = "return function() end".encode_utf16().collect();
    let proto = compile_units_with_names(&units, Some("outer.lua"), true).unwrap();
    let error = load_binary(&dump(&proto), "").unwrap_err();
    assert_eq!(error.message(), "Could not load bytecode:unexpected end of stream");
}

#[test]
fn the_tail_resume_failure_preserves_the_exception_class() {
    for dialect in [Dialect::default(), dialect()] {
        let mut lua = Lua::new_bare();
        lua.set_dialect(dialect);
        let result = run(
            &mut lua,
            "local function body() local t; return t.x end; local function tail() return coroutine.resume(coroutine.create(body)) end; local ok, msg, trace, ex = pcall(tail); return ok, msg, trace, tostring(ex)",
            "tail.lua",
        )
        .unwrap();
        assert_eq!(result.len(), 4);
        assert_eq!(result[0], Value::Bool(false));
        let name = if dialect.java_error_messages {
            "closure"
        } else {
            "<local2>"
        };
        let message = format!("Cannot read field \"prototype\" because \"{name}\" is null");
        let caught = if dialect.java_error_messages {
            format!("{message} java.lang.NullPointerException")
        } else {
            message.clone()
        };
        assert_eq!(string(&lua, result[1]), caught);
        assert_eq!(string(&lua, result[2]), "");
        assert_eq!(
            string(&lua, result[3]),
            format!("java.lang.NullPointerException: {message}")
        );
    }
}

#[test]
fn a_protected_call_in_the_child_keeps_its_coroutine_current() {
    let mut lua = Lua::new_bare();
    lua.set_dialect(dialect());
    let result = run(
        &mut lua,
        "local body = loadstring('return function() local ok, msg = pcall(function() local t; return t.x end); return ok, msg end')(); return coroutine.resume(coroutine.create(body))",
        "child.lua",
    )
    .unwrap();
    assert_eq!(result.len(), 3);
    assert_eq!(&result[..2], &[Value::Bool(true), Value::Bool(false)]);
    assert_eq!(
        string(&lua, result[2]),
        "Method name is null java.lang.NullPointerException"
    );
}

#[test]
fn interrupted_resumes_report_the_exposed_parent_failure() {
    for (statement, message) in [
        (
            "return coroutine.resume(c)",
            "Cannot read field \"prototype\" because \"closure\" is null java.lang.NullPointerException",
        ),
        (
            "local ok, msg = coroutine.resume(c); return ok, msg",
            "error - call stack depth changed. java.lang.RuntimeException",
        ),
    ] {
        let mut lua = Lua::new_bare();
        lua.set_dialect(dialect());
        let source = format!(
            "local body = loadstring('return function() local t; return t.x end')(); local ok = pcall(function() local c = coroutine.create(body); {statement} end); return ok",
        );
        let error = run(&mut lua, &source, "parent.lua").unwrap_err();
        assert_eq!(error.message.as_deref(), Some(message));
        assert!(error.traceback.starts_with("at pcall\n"), "{error:?}");
    }
}

#[test]
fn long_names_share_one_key_under_both_review_budgets() {
    for (name_length, count, limit) in [(16_384, 64, 256 * 1024), (4_000, 100_000, 64 * 1024 * 1024)] {
        let mut lua = Lua::new_bare();
        lua.set_dialect(dialect());
        lua.set_memory_limit(limit);
        let name = "x".repeat(name_length);
        let source = format!(
            "local keep = {{}}; local function mk(i) local f = function() return i end; {name} = f; return f end; for i = 1, {count} do keep[i] = mk(i) end; {name} = nil; collectgarbage('collect'); return keep[1](), keep[{count}]()",
        );
        assert_eq!(
            run(&mut lua, &source, "shared.lua").unwrap(),
            [Value::Number(1.0), Value::Number(f64::from(count))]
        );
        assert!(lua.memory_used() <= limit);
    }
}

#[test]
fn exception_text_keeps_utf16_in_native_messages_and_upstream_children() {
    for dialect in [Dialect::default(), dialect()] {
        let mut lua = Lua::new_bare();
        lua.set_dialect(dialect);
        let result = run(
            &mut lua,
            r#"
local s = string.char(55296)
local _, gc = pcall(collectgarbage, s)
local f = loadstring("local function leaf() local t; return t.x end; return leaf", s)()
local _, _, trace = pcall(f)
local _, _, _, ex = pcall(function() error(s) end)
local _, replacement = pcall(string.gsub, "abc", "b", ex)
local _, concat = pcall(function() return {} .. s end)
return gc, trace, replacement, concat
"#,
            "utf16.lua",
        )
        .unwrap();
        assert_eq!(result.len(), 4);
        let units = |value| {
            let Value::Str(text) = value else {
                panic!("expected a string, got {value:?}");
            };
            lua.heap().string(text).units().collect::<Vec<_>>()
        };
        let gc_prefix = if dialect.java_error_messages {
            "java.lang.RuntimeException invalid option: "
        } else {
            "invalid option: "
        };
        assert_eq!(units(result[0]).get(gc_prefix.len()), Some(&55296));
        let trace = if dialect.token_function_names {
            "at leaf:1\n".encode_utf16().collect::<Vec<_>>()
        } else {
            vec![97, 116, 32, 55296, 58, 49, 10]
        };
        assert_eq!(units(result[1]), trace);
        let replacement = units(result[2]);
        let marker: Vec<_> = "se.krka.kahlua.vm.KahluaException: "
            .encode_utf16()
            .chain([55296])
            .collect();
        assert!(replacement.windows(marker.len()).any(|window| window == marker));
        assert!(units(result[3]).contains(&55296));
    }
}

#[test]
fn a_host_can_read_and_edit_the_caught_exception_message() {
    for dialect in [Dialect::default(), dialect()] {
        let mut lua = Lua::new_bare();
        lua.set_dialect(dialect);
        lua.gc_stress(true);
        let result = run(
            &mut lua,
            "local function fail(s) local t; return t .. s end; local _, _, _, caught = pcall(fail, string.char(55296)); return caught",
            "caught.lua",
        )
        .unwrap();
        let [Value::Userdata(caught)] = result.as_slice() else {
            panic!("expected one exception userdata, got {result:?}");
        };
        let error = lua.heap().userdata::<Error>(*caught).unwrap();
        assert_eq!(
            error.message.as_deref(),
            Some("__concat not defined for operands: null and \u{fffd}")
        );
        let trace = if dialect.token_function_names {
            "at fail:1\n"
        } else {
            "at caught.lua:1\n"
        };
        assert_eq!(error.traceback, trace);

        let tostring = lua.get_global("tostring");
        let before = lua.call(tostring, &result).unwrap();
        let [Value::Str(before)] = before.as_slice() else {
            panic!("expected one exception string, got {before:?}");
        };
        let original = "java.lang.RuntimeException: __concat not defined for operands: null and "
            .encode_utf16()
            .chain([55296]);
        assert!(lua.heap().string(*before).units().eq(original));

        lua.heap_mut().userdata_mut::<Error>(*caught).unwrap().message = Some("host edit".to_owned());
        let after = lua.call(tostring, &result).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(string(&lua, after[0]), "java.lang.RuntimeException: host edit");
    }
}

#[test]
fn upstream_reports_the_native_class_in_cast_errors() {
    let mut lua = Lua::new();
    for (function, class) in [
        ("print", "se.krka.kahlua.stdlib.BaseLib"),
        ("string.sub", "se.krka.kahlua.stdlib.StringLib"),
        ("table.insert", "se.krka.kahlua.stdlib.TableLib"),
        ("math.abs", "se.krka.kahlua.j2se.MathLib"),
        ("os.date", "se.krka.kahlua.stdlib.OsLib"),
        ("newrandom", "se.krka.kahlua.stdlib.RandomLib"),
        ("loadstring", "se.krka.kahlua.luaj.compiler.LuaCompiler"),
    ] {
        let source = format!("return tostring(setmetatable({{}}, {{__tostring=function() return {function} end}}))");
        let error = run(&mut lua, &source, "cast.lua").unwrap_err();
        let expected = format!(
            "class {class} cannot be cast to class java.lang.String ({class} is in unnamed module of loader 'app'; java.lang.String is in module java.base of loader 'bootstrap')"
        );
        assert_eq!(error.message.as_deref(), Some(expected.as_str()), "{function}");
    }
}

#[test]
fn a_failing_raw_ipairs_iterator_reports_its_java_object_in_both_positions() {
    let mut lua = Lua::new_bare();
    lua.set_dialect(dialect());
    let libraries = lua.globals();
    let name = Value::Str(lua.heap_mut().intern("table").unwrap());
    let Value::Table(table) = lua.heap().rawget(libraries, name) else {
        panic!("expected the table library");
    };
    kahlua::stdlib::table::register_raw_ipairs(&mut lua, table).unwrap();
    let result = run(
        &mut lua,
        "local it = table.ipairs({}); local ok, msg, trace = pcall(it, {}, 'x'); return ok, msg, trace",
        "iterator.lua",
    )
    .unwrap();
    assert_eq!(result.len(), 3);
    assert_eq!(result[0], Value::Bool(false));
    let message = string(&lua, result[1]);
    let identity = message
        .strip_prefix("java.lang.RuntimeException Expected a number in ")
        .and_then(|tail| tail.strip_suffix(" java.lang.RuntimeException"))
        .unwrap();
    let lambda = identity
        .strip_prefix("se.krka.kahlua.stdlib.TableLib$$Lambda/0x")
        .unwrap();
    let (address, hash) = lambda.split_once('@').unwrap();
    for part in [address, hash] {
        assert!(!part.is_empty() && part.bytes().all(|digit| digit.is_ascii_hexdigit()));
    }
    assert_eq!(string(&lua, result[2]), format!("at {identity}\n"));
}

#[test]
fn tail_resume_through_intermediate_callbacks_uses_the_surviving_frame() {
    for dialect in [Dialect::default(), dialect()] {
        let mut lua = Lua::new_bare();
        lua.set_dialect(dialect);
        let function = "local function body() local t; return t.x end; ";
        let null_thing = if dialect.java_error_messages {
            "closure"
        } else {
            "<local2>"
        };
        let null_closure = format!("Cannot read field \"prototype\" because \"{null_thing}\" is null");
        for expression in [
            "pcall(function() return pcall(coroutine.resume, coroutine.create(body)) end)",
            "pcall(function() return coroutine.resume(coroutine.create(function() return coroutine.resume(coroutine.create(body)) end)) end)",
            "pcall(string.gsub, 'abc', 'b', function() return coroutine.resume(coroutine.create(body)) end)",
        ] {
            let source = format!("{function} return {expression}");
            let result = run(&mut lua, &source, "tail.lua").unwrap();
            assert_eq!(result.len(), 4);
            assert_eq!(result[0], Value::Bool(false));
            let message = string(&lua, result[1]);
            if dialect.java_error_messages && expression.starts_with("pcall(string.gsub") {
                assert_eq!(
                    message,
                    format!(
                        "java.lang.RuntimeException java.lang.NullPointerException: {null_closure} in gsub java.lang.RuntimeException"
                    )
                );
            } else if dialect.java_error_messages {
                assert_eq!(message, format!("{null_closure} java.lang.NullPointerException"));
            } else {
                assert_eq!(message, null_closure);
            }
        }
        let source = format!(
            "{function} local mt = setmetatable({{}}, {{__index = function() return coroutine.resume(coroutine.create(body)) end}}); local ok = pcall(function() return mt.x end); return ok"
        );
        let error = run(&mut lua, &source, "tail-index.lua").unwrap_err();
        let expected = if dialect.java_error_messages {
            "Stack underflow java.lang.RuntimeException"
        } else {
            "Stack underflow"
        };
        assert_eq!(error.message.as_deref(), Some(expected));
    }
}

#[test]
fn an_unnamed_child_without_line_data_can_hand_back_an_error() {
    let units: Vec<_> = "return function() local t; return t.x end".encode_utf16().collect();
    let mut proto = compile_units_with_names(&units, Some("no-lines.lua"), true).unwrap();
    std::sync::Arc::make_mut(&mut proto.protos[0]).lines.clear();
    let mut lua = Lua::new_bare();
    lua.set_dialect(dialect());
    let root = lua.load_proto(proto, "").unwrap();
    let child = lua.call(root, &[]).unwrap()[0];
    let resume = lua
        .load("return coroutine.resume(coroutine.create(...))", "parent.lua")
        .unwrap();
    let result = lua.call(resume, &[child]).unwrap();
    assert_eq!(result.len(), 3);
    assert_eq!(result[0], Value::Bool(false));
    assert_eq!(string(&lua, result[1]), "attempted index: x of non-table: null");
}

#[test]
fn a_failed_child_can_reach_the_changed_depth_check_through_two_pcalls() {
    let mut lua = Lua::new_bare();
    lua.set_dialect(dialect());
    let error = run(
        &mut lua,
        "local f = loadstring('return function() local t; return t.x end')(); local c = coroutine.create(f); local ok = pcall(pcall, function() local a, b = coroutine.resume(c); return a, b end); return ok",
        "depth.lua",
    )
    .unwrap_err();
    assert_eq!(
        error.message.as_deref(),
        Some("error - call stack depth changed. java.lang.RuntimeException")
    );
    assert_eq!(error.traceback, "at pcall\nat pcall\nat depth.lua:1\n");
}

#[test]
fn a_resumer_can_rethrow_the_interrupted_pcall_with_the_child_trace() {
    let mut lua = Lua::new_bare();
    lua.set_dialect(dialect());
    let source = r#"local function body() error("boom") end
local function rethrow(ok, ...) if not ok then error(...) end end
local function resumer() return rethrow(coroutine.resume(coroutine.create(body))) end
local ok = pcall(resumer)
return ok
"#;
    let error = run(&mut lua, source, "rethrow.lua").unwrap_err();
    assert_eq!(
        error.message.as_deref(),
        Some("Internal Kahlua error - coroutine changed in pcall")
    );
    assert_eq!(
        error.traceback,
        "at error\nat body:1\nat error\nat rethrow:2\nat pcall\nat rethrow.lua:4\n"
    );
}

#[test]
fn an_environment_metamethod_sees_the_global_alias_before_the_write() {
    let mut lua = Lua::new_bare();
    lua.set_dialect(dialect());
    let source = r#"
local message
local function on_write(t, key, value)
    local ignored
    ignored, message = pcall(value)
    rawset(t, key, value)
end
local env = setmetatable({}, {__newindex = on_write})
local function setter(value) stored_alias = value end
local function original() return {} + 1 end
setfenv(setter, env)
setter(original)
return message, env.stored_alias == original
"#;
    let result = run(&mut lua, source, "metamethod.lua").unwrap();
    assert_eq!(result.len(), 2);
    assert_eq!(
        string(&lua, result[0]),
        "__add not defined for operands in stored_alias java.lang.RuntimeException"
    );
    assert_eq!(result[1], Value::Bool(true));
}

#[test]
fn global_alias_writes_validate_slot_hints_across_environments_and_deletion() {
    let mut lua = Lua::new_bare();
    lua.set_dialect(dialect());
    let source = r#"
local a, b = {}, { pad = 3 }
local function first() return 1 end
local function second() return 2 end
local function assign(f) alias = f end
setfenv(assign, a)
assign(first)
assign(second)
setfenv(assign, b)
assign(first)
assign(second)
setfenv(assign, a)
assign(first)
a.alias = nil
assign(second)
return a.alias(), b.alias(), b.pad
"#;
    assert_eq!(
        run(&mut lua, source, "environments.lua").unwrap(),
        [Value::Number(2.0), Value::Number(2.0), Value::Number(3.0)]
    );
}
