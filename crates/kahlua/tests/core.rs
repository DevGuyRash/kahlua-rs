use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use kahlua::{Ctx, Error, ErrorKind, Lua, Proto, Ret, TableRef, Value, ValueType, run_on_large_stack};
use kahlua_compiler::{Constant, opcode::*};

fn new_lua() -> Lua {
    let mut lua = Lua::new_bare();
    lua.gc_stress(std::env::var_os("KAHLUA_GC_STRESS").is_some());
    lua
}

fn proto(code: Vec<u32>, constants: Vec<Constant>, registers: u8, params: u8) -> Proto {
    Proto {
        name: Default::default(),
        source: "fixture".into(),
        line_defined: 0,
        last_line_defined: 0,
        num_upvalues: 0,
        num_params: params,
        is_vararg: false,
        max_stack_size: registers,
        lines: (1..=code.len() as u32).collect(),
        code,
        constants,
        protos: Vec::new(),
        local_vars: Vec::new(),
        upvalue_names: Vec::new(),
    }
}

fn text(s: &str) -> Constant {
    Constant::String(s.encode_utf16().collect())
}

fn number(n: f64) -> Constant {
    Constant::Number(n)
}

fn returned(a: u32, n: u32) -> u32 {
    abc(OP_RETURN, a, n + 1, 0)
}

fn string(lua: &mut Lua, value: &str) -> Value {
    Value::Str(lua.heap_mut().intern(value).unwrap())
}

fn as_text(lua: &Lua, value: Value) -> String {
    let Value::Str(s) = value else {
        panic!("expected string, got {value:?}")
    };
    lua.heap().string(s).to_utf8_lossy()
}

fn field(lua: &mut Lua, table: Value, name: &str) -> Value {
    let Value::Table(table) = table else {
        panic!("expected table, got {table:?}")
    };
    let key = string(lua, name);
    lua.heap().rawget(table, key)
}

fn put(lua: &mut Lua, table: TableRef, key: &str, value: Value) {
    let key = string(lua, key);
    lua.heap_mut().rawset(table, key, value).unwrap();
}

fn load(lua: &mut Lua, proto: Proto) -> Value {
    lua.load_proto(proto, "fixture").unwrap()
}

fn eval(lua: &mut Lua, proto: Proto, args: &[Value]) -> Vec<Value> {
    let f = load(lua, proto);
    lua.call(f, args).unwrap()
}

fn native_first(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    ctx.push(ctx.arg(1))?;
    Ok(Ret::Values(1))
}

fn native_true(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    ctx.push(Value::Bool(true))?;
    Ok(Ret::Values(1))
}

#[test]
fn embedding_and_base_environment() {
    fn assert_send<T: Send>() {}
    assert_send::<Lua>();
    let mut lua = new_lua();
    assert_eq!(lua.get_global("_G"), Value::Table(lua.globals()));
    assert_eq!(
        as_text(&lua, lua.get_global("_VERSION")),
        "Kahlua 2.1.0 for Lua 5.1 (J2SE)"
    );
    // A bare state has the native libraries and nothing the Lua sources add, so math.pi is there while
    // math.max, assert and pairs, which stdlib.lua defines, are not.
    assert!(matches!(lua.get_global("math"), Value::Table(_)), "math");
    assert!(matches!(lua.get_global("newrandom"), Value::Function(_)), "newrandom");
    let chunk = lua
        .load("return math.pi, math.huge, math.max, assert, pairs", "fixture")
        .unwrap();
    assert_eq!(
        lua.call(chunk, &[]).unwrap(),
        [
            Value::Number(std::f64::consts::PI),
            Value::Number(f64::INFINITY),
            Value::Nil,
            Value::Nil,
            Value::Nil,
        ]
    );
    for name in [
        "pcall",
        "print",
        "select",
        "type",
        "tostring",
        "tonumber",
        "getmetatable",
        "setmetatable",
        "error",
        "unpack",
        "setfenv",
        "getfenv",
        "rawequal",
        "rawset",
        "rawget",
        "collectgarbage",
        "debugstacktrace",
        "bytecodeloader",
    ] {
        assert!(matches!(lua.get_global(name), Value::Function(_)), "{name}");
    }
    let five = lua.load("return 5", "fixture").unwrap();
    assert_eq!(lua.call(five, &[]).unwrap(), vec![Value::Number(5.0)]);
    let echo = Value::Function(lua.register("echo", native_first).unwrap());
    let getter = proto(
        vec![abx(OP_GETGLOBAL, 0, 0), abc(OP_MOVE, 1, 0, 0), returned(1, 1)],
        vec![text("echo")],
        2,
        0,
    );
    assert_eq!(eval(&mut lua, getter, &[]), [echo]);
    assert_eq!(lua.call(echo, &[Value::Bool(true)]).unwrap(), [Value::Bool(true)]);
}

#[test]
fn primitive_arithmetic_concat_comparisons_and_string_units() {
    let mut lua = new_lua();
    let p = proto(
        vec![
            abc(OP_ADD, 0, BITRK, BITRK + 1),
            abc(OP_SUB, 1, BITRK, BITRK + 1),
            abc(OP_MUL, 2, BITRK, BITRK + 1),
            abc(OP_DIV, 3, BITRK, BITRK + 1),
            abc(OP_MOD, 4, BITRK + 2, BITRK + 1),
            abc(OP_POW, 5, BITRK + 1, BITRK + 1),
            abc(OP_UNM, 6, 2, 0),
            abx(OP_LOADK, 7, 3),
            abc(OP_LEN, 8, 7, 0),
            abc(OP_CONCAT, 9, 6, 8),
            returned(0, 10),
        ],
        vec![text("7"), number(3.0), number(-7.0), text("🦆")],
        10,
        0,
    );
    let out = eval(&mut lua, p, &[]);
    assert_eq!(
        &out[..7],
        [
            Value::Number(10.0),
            Value::Number(4.0),
            Value::Number(21.0),
            Value::Number(7.0 / 3.0),
            Value::Number(-1.0),
            Value::Number(27.0),
            Value::Number(-21.0)
        ]
    );
    assert_eq!(out[8], Value::Number(2.0));
    assert_eq!(as_text(&lua, out[9]), "-21🦆2");

    let p = |opcode| {
        proto(
            vec![
                abc(opcode, 0, 0, 1),
                abc(OP_LOADBOOL, 2, 0, 1),
                abc(OP_LOADBOOL, 2, 1, 0),
                returned(2, 1),
            ],
            vec![],
            3,
            2,
        )
    };
    let left = string(&mut lua, "\u{10000}");
    let right = string(&mut lua, "\u{e000}");
    assert_eq!(eval(&mut lua, p(OP_LT), &[left, right]), [Value::Bool(true)]);
    assert_eq!(
        eval(&mut lua, p(OP_EQ), &[Value::Number(-0.0), Value::Number(0.0)]),
        [Value::Bool(true)]
    );
    assert_eq!(
        eval(&mut lua, p(OP_EQ), &[Value::Number(f64::NAN); 2]),
        [Value::Bool(false)]
    );
}

#[test]
fn arithmetic_length_concat_and_comparison_metamethods() {
    let mut lua = new_lua();
    let f = Value::Function(lua.register("first", native_first).unwrap());
    let yes = Value::Function(lua.register("yes", native_true).unwrap());
    let mt = lua.heap_mut().new_table().unwrap();
    let lhs = lua.heap_mut().new_table().unwrap();
    let rhs = lua.heap_mut().new_table().unwrap();
    for m in [
        "__add", "__sub", "__mul", "__div", "__mod", "__pow", "__unm", "__concat", "__len",
    ] {
        put(&mut lua, mt, m, f);
    }
    for m in ["__eq", "__lt", "__le"] {
        put(&mut lua, mt, m, yes);
    }
    lua.heap_mut().set_metatable(lhs, Some(mt));
    lua.heap_mut().set_metatable(rhs, Some(mt));
    lua.set_type_metatable(ValueType::Boolean, Some(mt));
    let pin_left = lua.pin(Value::Table(lhs));
    let pin_right = lua.pin(Value::Table(rhs));

    let mut code: Vec<_> = (OP_ADD..=OP_POW)
        .enumerate()
        .map(|(i, o)| abc(o, 2 + i as u32, 0, 1))
        .collect();
    code.extend([
        abc(OP_UNM, 8, 0, 0),
        abc(OP_CONCAT, 9, 0, 1),
        abc(OP_LEN, 10, 0, 0),
        returned(2, 9),
    ]);
    let args = [Value::Table(lhs), Value::Table(rhs)];
    let result = eval(&mut lua, proto(code, vec![], 11, 2), &args);
    assert_eq!(result[..8], [Value::Table(lhs); 8]);
    assert_eq!(result[8], Value::Number(0.0)); // KahluaThread.java:366–375 bypasses __len for tables.
    let len = proto(vec![abc(OP_LEN, 0, 0, 0), returned(0, 1)], vec![], 1, 1);
    assert_eq!(eval(&mut lua, len, &[Value::Bool(false)]), [Value::Bool(false)]);

    let compare = |opcode| {
        proto(
            vec![
                abc(opcode, 0, 0, 1),
                abc(OP_LOADBOOL, 2, 0, 1),
                abc(OP_LOADBOOL, 2, 1, 0),
                returned(2, 1),
            ],
            vec![],
            3,
            2,
        )
    };
    for opcode in [OP_EQ, OP_LT, OP_LE] {
        assert_eq!(eval(&mut lua, compare(opcode), &args), [Value::Bool(true)]);
    }
    put(&mut lua, mt, "__le", Value::Nil);
    assert_eq!(eval(&mut lua, compare(OP_LE), &args), [Value::Bool(false)]);
    lua.unpin(pin_left);
    lua.unpin(pin_right);
}

#[test]
fn index_newindex_call_self_and_protected_metatable() {
    fn index(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        assert!(matches!(ctx.arg(1), Value::Table(_)));
        assert_eq!(ctx.nargs(), 3);
        ctx.push(ctx.arg(2))?;
        Ok(Ret::Values(1))
    }
    let mut lua = new_lua();
    let object = lua.heap_mut().new_table().unwrap();
    let redirects = lua.heap_mut().new_table().unwrap();
    let meta = lua.heap_mut().new_table().unwrap();
    let redirect_meta = lua.heap_mut().new_table().unwrap();
    let index = Value::Function(lua.register("index", index).unwrap());
    let call = Value::Function(lua.register("echo", native_first).unwrap());
    let marker = string(&mut lua, "protected");
    for (key, value) in [
        ("__index", Value::Table(redirects)),
        ("__newindex", Value::Table(redirects)),
        ("__call", call),
        ("__tostring", call),
        ("__metatable", marker),
    ] {
        put(&mut lua, meta, key, value);
    }
    put(&mut lua, redirect_meta, "__index", index);
    put(&mut lua, redirects, "method", call);
    lua.heap_mut().set_metatable(object, Some(meta));
    lua.heap_mut().set_metatable(redirects, Some(redirect_meta));
    let object = Value::Table(object);
    lua.pin(object);
    let p = proto(
        vec![
            abc(OP_SETTABLE, 0, BITRK, BITRK + 1),
            abc(OP_GETTABLE, 1, 0, BITRK),
            abc(OP_GETTABLE, 2, 0, BITRK + 2),
            abc(OP_SELF, 3, 0, BITRK + 3),
            abc(OP_CALL, 3, 2, 2),
            abc(OP_MOVE, 4, 0, 0),
            abc(OP_CALL, 4, 1, 2),
            returned(1, 4),
        ],
        vec![text("x"), number(5.0), text("fallback"), text("method")],
        5,
        1,
    );
    let out = eval(&mut lua, p, &[object]);
    assert_eq!(out[0], Value::Number(5.0));
    assert_eq!(as_text(&lua, out[1]), "fallback");
    assert_eq!(out[2..], [object, object]);
    assert_eq!(lua.call(lua.get_global("getmetatable"), &[object]).unwrap(), [marker]);
    // BaseLib.java:360–361.
    let error = lua
        .call(lua.get_global("setmetatable"), &[object, Value::Nil])
        .unwrap_err();
    assert_eq!(error.message.as_deref(), Some("cannot change a protected metatable"));

    let get = lua.get_global("tostring");
    fn show(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        ctx.push_str("shown")?;
        Ok(Ret::Values(1))
    }
    let show = Value::Function(lua.register("show", show).unwrap());
    put(&mut lua, meta, "__tostring", show);
    let out = lua.call(get, &[object]).unwrap();
    assert_eq!(as_text(&lua, out[0]), "shown");
}

#[test]
fn index_errors_have_upstream_text() {
    let mut lua = new_lua();
    let p = proto(
        vec![abc(OP_GETTABLE, 0, 0, BITRK), returned(0, 1)],
        vec![text("x")],
        1,
        1,
    );
    let get = load(&mut lua, p);
    lua.pin(get);
    let p = proto(
        vec![abc(OP_SETTABLE, 0, BITRK, BITRK + 1), returned(0, 0)],
        vec![text("x"), number(1.0)],
        1,
        1,
    );
    let set = load(&mut lua, p);
    lua.pin(set);
    let object = lua.heap_mut().new_table().unwrap();
    let meta = lua.heap_mut().new_table().unwrap();
    put(&mut lua, meta, "__index", Value::Table(object));
    put(&mut lua, meta, "__newindex", Value::Table(object));
    lua.heap_mut().set_metatable(object, Some(meta));
    let object = Value::Table(object);
    lua.pin(object);
    for (fun, arg, expected) in [
        (get, Value::Bool(false), "attempted index of non-table: false"), // KahluaThread.java:1099–1100.
        (set, Value::Bool(false), "attempted index of non-table"),        // KahluaThread.java:1131.
        (get, object, "loop in gettable"),                                // KahluaThread.java:1109.
        (set, object, "loop in settable"),                                // KahluaThread.java:1140.
    ] {
        assert_eq!(lua.call(fun, &[arg]).unwrap_err().message.as_deref(), Some(expected));
    }
}

#[test]
fn open_closed_shared_and_inherited_upvalues() {
    let mut lua = new_lua();
    let mut read = proto(vec![abc(OP_GETUPVAL, 0, 0, 0), returned(0, 1)], vec![], 1, 0);
    read.num_upvalues = 1;
    let mut write = proto(vec![abc(OP_SETUPVAL, 0, 0, 0), returned(0, 0)], vec![], 1, 1);
    write.num_upvalues = 1;
    let mut forward = proto(
        vec![abx(OP_CLOSURE, 0, 0), abc(OP_GETUPVAL, 0, 0, 0), returned(0, 1)],
        vec![],
        1,
        0,
    );
    forward.num_upvalues = 1;
    forward.protos.push(Arc::new(read));
    let mut p = proto(
        vec![
            abx(OP_LOADK, 0, 0),
            abx(OP_CLOSURE, 1, 0),
            abc(OP_MOVE, 0, 0, 0),
            abx(OP_CLOSURE, 2, 1),
            abc(OP_MOVE, 0, 0, 0),
            abc(OP_MOVE, 3, 1, 0),
            abc(OP_CALL, 3, 1, 2), // Produce a third closure capturing the same open upvalue.
            abc(OP_MOVE, 4, 3, 0),
            abc(OP_CALL, 4, 1, 2), // Observe the open value.
            abc(OP_CLOSE, 0, 0, 0),
            abx(OP_LOADK, 0, 1), // Reuse the old register after closing.
            returned(2, 3),
        ],
        vec![number(11.0), number(99.0)],
        5,
        0,
    );
    p.protos = vec![Arc::new(forward), Arc::new(write)];
    let out = eval(&mut lua, p, &[]);
    lua.pin(out[1]);
    assert_eq!(out[2], Value::Number(11.0));
    lua.call(out[0], &[Value::Number(21.0)]).unwrap();
    lua.gc_collect();
    assert_eq!(lua.call(out[1], &[]).unwrap(), [Value::Number(21.0)]);
}

#[test]
fn varargs_and_setlist_multiple_blocks() {
    let mut lua = new_lua();
    let mut p = proto(
        vec![
            abc(OP_NEWTABLE, 1, 0, 0),
            abx(OP_LOADK, 2, 0),
            abc(OP_SETLIST, 1, 1, 1),
            abc(OP_VARARG, 2, 0, 0),
            abc(OP_SETLIST, 1, 0, 0),
            2,
            returned(0, 2),
        ],
        vec![number(1.0)],
        5,
        1,
    );
    p.is_vararg = true;
    let out = eval(
        &mut lua,
        p,
        &[Value::Number(20.0), Value::Number(51.0), Value::Number(52.0)],
    );
    assert_eq!(out[0], Value::Number(20.0));
    let Value::Table(table) = out[1] else {
        panic!("expected table")
    };
    for i in [1.0, 51.0, 52.0] {
        assert_eq!(lua.heap().rawget(table, Value::Number(i)), Value::Number(i));
    }
    assert_eq!(
        lua.heap().rawget(table, Value::Number(f64::from(FIELDS_PER_FLUSH))),
        Value::Nil
    );

    let mut p = proto(vec![abc(OP_VARARG, 1, 3, 0), returned(0, 3)], vec![], 3, 1);
    p.is_vararg = true;
    assert_eq!(
        eval(&mut lua, p, &[Value::Bool(true), Value::Bool(false)]),
        [Value::Bool(true), Value::Bool(false), Value::Nil]
    );
}

#[test]
fn a_literal_call_counts_the_executed_load_and_return() {
    let mut lua = new_lua();
    let caller = load(
        &mut lua,
        proto(vec![abc(OP_CALL, 0, 1, 2), returned(0, 1)], vec![], 1, 1),
    );
    lua.pin(caller);
    for (body, expected, steps) in [
        (vec![abc(OP_LOADBOOL, 0, 1, 0), returned(0, 1)], Value::Bool(true), 4),
        // LOADBOOL skips the first return. The next literal and its return both execute.
        (
            vec![
                abc(OP_LOADBOOL, 0, 1, 1),
                returned(0, 1),
                abx(OP_LOADK, 0, 0),
                returned(0, 1),
            ],
            Value::Number(17.0),
            5,
        ),
        // The loaded and returned registers differ.
        (vec![abc(OP_LOADBOOL, 0, 1, 0), returned(1, 1)], Value::Nil, 4),
    ] {
        let callee = load(&mut lua, proto(body, vec![number(17.0)], 2, 0));
        let before = lua.instructions();
        assert_eq!(lua.call(caller, &[callee]).unwrap(), [expected]);
        assert_eq!(lua.instructions() - before, steps);
    }
}

#[test]
fn numeric_loop_and_generic_iterator() {
    fn iterator(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        let Value::Number(previous) = ctx.arg(2) else {
            panic!("expected control")
        };
        if previous >= 3.0 {
            return Ok(Ret::Values(0));
        }
        ctx.push(Value::Number(previous + 1.0))?;
        Ok(Ret::Values(1))
    }
    let mut lua = new_lua();
    let iter = Value::Function(lua.register("iterator", iterator).unwrap());
    let p = proto(
        vec![
            abx(OP_LOADK, 1, 0),
            abx(OP_LOADK, 2, 1),
            abx(OP_LOADK, 3, 0),
            abx(OP_LOADK, 0, 2),
            asbx(OP_FORPREP, 1, 1),
            abc(OP_ADD, 0, 0, 4),
            asbx(OP_FORLOOP, 1, -2),
            returned(0, 1),
        ],
        vec![number(1.0), number(4.0), number(0.0)],
        5,
        0,
    );
    assert_eq!(eval(&mut lua, p, &[]), [Value::Number(10.0)]);
    // KahluaThread.java:809 and :798 clear registers above iterator results and numeric loop state.
    let p = proto(
        vec![
            abc(OP_MOVE, 1, 0, 0),
            abx(OP_LOADK, 0, 0),
            abc(OP_LOADNIL, 2, 2, 0),
            abx(OP_LOADK, 3, 0),
            asbx(OP_JMP, 0, 1),
            abc(OP_ADD, 0, 0, 4),
            abc(OP_TFORLOOP, 1, 0, 1),
            asbx(OP_JMP, 0, -3),
            returned(0, 1),
        ],
        vec![number(0.0)],
        5,
        1,
    );
    assert_eq!(eval(&mut lua, p, &[iter]), [Value::Number(6.0)]);
}

#[test]
fn tail_calls_reuse_frames_and_depth_overflow_is_catchable() {
    let mut lua = new_lua();
    let recursive = |tail| {
        proto(
            vec![
                abc(OP_EQ, 0, 0, BITRK),
                asbx(OP_JMP, 0, 1),
                returned(0, 1),
                abx(OP_GETGLOBAL, 1, 2),
                abc(OP_SUB, 2, 0, BITRK + 1),
                abc(if tail { OP_TAILCALL } else { OP_CALL }, 1, 2, if tail { 0 } else { 2 }),
                returned(1, 1),
            ],
            vec![number(0.0), number(1.0), text("recursive")],
            3,
            1,
        )
    };
    let tail = load(&mut lua, recursive(true));
    lua.set_global("recursive", tail).unwrap();
    assert_eq!(lua.call(tail, &[Value::Number(300.0)]).unwrap(), [Value::Number(0.0)]);

    let recursive = load(&mut lua, recursive(false));
    lua.set_global("recursive", recursive).unwrap();
    let out = lua
        .call(lua.get_global("pcall"), &[recursive, Value::Number(300.0)])
        .unwrap();
    assert_eq!(out[0], Value::Bool(false));
    // Coroutine.java:86–89, 121–124.
    assert_eq!(as_text(&lua, out[1]), "Stack overflow");
    assert_eq!(
        lua.call(recursive, &[Value::Number(0.0)]).unwrap(),
        [Value::Number(0.0)]
    );
}

#[test]
fn protected_call_preserves_error_value_trace_prefix_and_exception() {
    let mut lua = new_lua();
    let p = proto(
        vec![
            abc(OP_MOVE, 1, 0, 0),
            abx(OP_GETGLOBAL, 0, 0),
            abx(OP_LOADK, 2, 1),
            abc(OP_CALL, 0, 3, 1),
            returned(0, 0),
        ],
        vec![text("error"), number(2.0)],
        3,
        1,
    );
    let fun = load(&mut lua, p);
    let error = Value::Table(lua.heap_mut().new_table().unwrap());
    let results = lua.call(lua.get_global("pcall"), &[fun, error]).unwrap();
    assert_eq!(results[..2], [Value::Bool(false), error]);
    // BaseLib.java:282–289 and Coroutine.java:251–263. Prototype.java:145–147 returns the name.
    assert_eq!(as_text(&lua, results[2]), "2at error\nat fixture:4\n");
    let Value::Userdata(exception) = results[3] else {
        panic!("expected throwable userdata")
    };
    lua.pin(results[3]);
    lua.gc_collect();
    let saved = lua.heap().userdata::<Error>(exception).unwrap();
    assert_eq!(saved.value, error);

    // KahluaThread.java:119 and :1217–1240.
    let results = lua.call(lua.get_global("pcall"), &[Value::Nil]).unwrap();
    assert_eq!(results[0], Value::Bool(false));
    assert_eq!(as_text(&lua, results[1]), "tried to call nil");
    assert_eq!(as_text(&lua, results[2]), "");
}

#[test]
fn coroutine_yields_and_resumes_with_values() {
    let mut lua = new_lua();
    let co_lib = lua.get_global("coroutine");
    let create = field(&mut lua, co_lib, "create");
    let resume = field(&mut lua, co_lib, "resume");
    let status = field(&mut lua, co_lib, "status");
    let running = field(&mut lua, co_lib, "running");
    let yield_fn = field(&mut lua, co_lib, "yield");
    lua.set_global("yield_value", yield_fn).unwrap();
    assert_eq!(lua.call(running, &[]).unwrap(), [Value::Nil]);
    let body = proto(
        vec![
            abx(OP_GETGLOBAL, 0, 0),
            abx(OP_LOADK, 1, 1),
            abc(OP_CALL, 0, 2, 0),
            abc(OP_RETURN, 0, 0, 0),
        ],
        vec![text("yield_value"), number(8.0)],
        2,
        0,
    );
    let f = load(&mut lua, body);
    let co = lua.call(create, &[f]).unwrap()[0];
    lua.pin(co);
    let out = lua.call(status, &[co]).unwrap();
    assert_eq!(as_text(&lua, out[0]), "suspended");
    assert_eq!(
        lua.call(resume, &[co]).unwrap(),
        [Value::Bool(true), Value::Number(8.0)]
    );
    lua.gc_collect();
    assert_eq!(
        lua.call(resume, &[co, Value::Number(13.0), Value::Bool(false)])
            .unwrap(),
        [Value::Bool(true), Value::Number(13.0), Value::Bool(false)]
    );
    let out = lua.call(status, &[co]).unwrap();
    assert_eq!(as_text(&lua, out[0]), "dead");
    // CoroutineLib.java:122–124 and :156.
    assert_eq!(
        lua.call(resume, &[co]).unwrap_err().message.as_deref(),
        Some("Can not resume coroutine that is in status: dead")
    );
    assert_eq!(
        lua.call(yield_fn, &[]).unwrap_err().message.as_deref(),
        Some("Can not yield outside of a coroutine")
    );
}

#[test]
fn pcall_is_a_yield_barrier_as_upstream_coroutine_lua_asserts() {
    // testsuite/lua/coroutine.lua:36–46 ("illegal yield"): inside a coroutine,
    //   local status, errormessage = pcall(coroutine.yield)
    // must give false and a message holding "Can not yield", because KahluaThread.pcall runs its
    // callee through call(), which pushes the frame with canYield false (KahluaThread.java:130–131).
    let mut lua = new_lua();
    let co_lib = lua.get_global("coroutine");
    let create = field(&mut lua, co_lib, "create");
    let resume = field(&mut lua, co_lib, "resume");
    let yield_fn = field(&mut lua, co_lib, "yield");
    lua.set_global("yield_value", yield_fn).unwrap();

    // R0, R1 = pcall(yield_value); return R0, R1
    let direct = proto(
        vec![
            abx(OP_GETGLOBAL, 0, 0),
            abx(OP_GETGLOBAL, 1, 1),
            abc(OP_CALL, 0, 2, 3),
            abc(OP_RETURN, 0, 3, 0),
        ],
        vec![text("pcall"), text("yield_value")],
        2,
        0,
    );
    // The barrier is inherited, so a closure called under pcall cannot yield either.
    let inner = proto(
        vec![abx(OP_GETGLOBAL, 0, 0), abc(OP_CALL, 0, 1, 1), abc(OP_RETURN, 0, 1, 0)],
        vec![text("yield_value")],
        1,
        0,
    );
    let mut nested = proto(
        vec![
            abx(OP_GETGLOBAL, 0, 0),
            abx(OP_CLOSURE, 1, 0),
            abc(OP_CALL, 0, 2, 3),
            abc(OP_RETURN, 0, 3, 0),
        ],
        vec![text("pcall")],
        2,
        0,
    );
    nested.protos.push(Arc::new(inner));

    for body in [direct, nested] {
        let f = load(&mut lua, body);
        let co = lua.call(create, &[f]).unwrap()[0];
        lua.pin(co);
        let out = lua.call(resume, &[co]).unwrap();
        assert_eq!(out[..2], [Value::Bool(true), Value::Bool(false)]);
        assert_eq!(as_text(&lua, out[2]), "Can not yield outside of a coroutine");
    }
}

#[test]
fn coroutine_running_error_and_native_yield_boundary() {
    fn bridge(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        let results = ctx.call(ctx.arg(1), &[])?;
        for v in &results {
            ctx.push(*v)?;
        }
        Ok(Ret::Values(results.len()))
    }
    let mut lua = new_lua();
    lua.register("bridge", bridge).unwrap();
    let co_lib = lua.get_global("coroutine");
    let create = field(&mut lua, co_lib, "create");
    let resume = field(&mut lua, co_lib, "resume");
    let status = field(&mut lua, co_lib, "status");
    let running = field(&mut lua, co_lib, "running");
    let yield_fn = field(&mut lua, co_lib, "yield");
    lua.set_global("running", running).unwrap();
    lua.set_global("status", status).unwrap();
    lua.set_global("yield_value", yield_fn).unwrap();

    let body = proto(
        vec![
            abx(OP_GETGLOBAL, 0, 0),
            abc(OP_CALL, 0, 1, 2),
            abx(OP_GETGLOBAL, 1, 1),
            abc(OP_MOVE, 2, 0, 0),
            abc(OP_CALL, 1, 2, 2),
            returned(0, 2),
        ],
        vec![text("running"), text("status")],
        3,
        0,
    );
    let body = load(&mut lua, body);
    let co = lua.call(create, &[body]).unwrap()[0];
    let out = lua.call(resume, &[co]).unwrap();
    assert_eq!(out[..2], [Value::Bool(true), co]);
    assert_eq!(as_text(&lua, out[2]), "running");

    let nested = proto(
        vec![abx(OP_GETGLOBAL, 0, 0), abc(OP_CALL, 0, 1, 1), returned(0, 0)],
        vec![text("yield_value")],
        1,
        0,
    );
    let mut body = proto(
        vec![
            abx(OP_GETGLOBAL, 0, 0),
            abx(OP_CLOSURE, 1, 0),
            abc(OP_CALL, 0, 2, 1),
            returned(0, 0),
        ],
        vec![text("bridge")],
        2,
        0,
    );
    body.protos.push(Arc::new(nested));
    let body = load(&mut lua, body);
    let co = lua.call(create, &[body]).unwrap()[0];
    let out = lua.call(resume, &[co]).unwrap();
    assert_eq!(out[0], Value::Bool(false));
    // Coroutine.java:378 and :251–263, KahluaThread.java:911–913.
    assert_eq!(as_text(&lua, out[1]), "Can not yield outside of a coroutine");
    assert_eq!(
        as_text(&lua, out[2]),
        "at coroutine.yield\nat fixture:2\nat bridge\nat fixture:3\n"
    );
}

#[test]
fn function_environment_and_instruction_interrupt_limits() {
    let mut lua = new_lua();
    let global = proto(vec![abx(OP_GETGLOBAL, 0, 0), returned(0, 1)], vec![text("x")], 1, 0);
    let f = load(&mut lua, global);
    lua.pin(f);
    let env = lua.heap_mut().new_table().unwrap();
    put(&mut lua, env, "x", Value::Number(7.0));
    assert_eq!(
        lua.call(lua.get_global("setfenv"), &[f, Value::Table(env)]).unwrap(),
        [f]
    );
    assert_eq!(lua.call(lua.get_global("getfenv"), &[f]).unwrap(), [Value::Table(env)]);
    assert_eq!(lua.call(f, &[]).unwrap(), [Value::Number(7.0)]);

    let p = proto(vec![asbx(OP_JMP, 0, -1)], vec![], 1, 0);
    let loop_ = load(&mut lua, p);
    lua.pin(loop_);
    lua.set_instruction_limit(10);
    // These resource controls are kahlua-rs extensions from docs/architecture.md.
    assert_eq!(
        lua.call(loop_, &[]).unwrap_err().message.as_deref(),
        Some("instruction limit exceeded")
    );
    lua.set_instruction_limit(None);
    lua.interrupt_handle().store(true, Ordering::Relaxed);
    assert_eq!(
        lua.call(loop_, &[]).unwrap_err().message.as_deref(),
        Some("interrupted")
    );
    lua.interrupt_handle().store(false, Ordering::Relaxed);
    assert_eq!(lua.call(f, &[]).unwrap(), [Value::Number(7.0)]);
}

#[test]
fn memory_exhaustion_during_table_growth_is_catchable() {
    let mut lua = new_lua();
    let mut code = vec![abc(OP_NEWTABLE, 0, 0, 0)];
    code.extend((1..=128).map(|i| abc(OP_SETTABLE, 0, BITRK + i, BITRK)));
    code.push(returned(0, 1));
    let constants = std::iter::once(Constant::Bool(true))
        .chain((1..=128).map(|i| number(f64::from(i))))
        .collect();
    let body = load(&mut lua, proto(code, constants, 1, 0));
    lua.pin(body);
    lua.set_memory_limit(lua.heap().memory_used() + 512);
    let pcall = lua.get_global("pcall");
    let values = lua.call(pcall, &[body]).unwrap();
    assert_eq!(values[0], Value::Bool(false));
    // docs/architecture.md specifies this port-specific allocation error.
    assert_eq!(as_text(&lua, values[1]), "not enough memory");
    lua.set_memory_limit(None);
    let values = lua.call(body, &[]).unwrap();
    let Value::Table(table) = values[0] else {
        panic!("expected table")
    };
    assert_eq!(lua.heap().table(table).len(), 128);
}

#[test]
fn native_recursion_is_bounded_across_coroutine_stacks() {
    fn descend(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        let env = ctx.globals();
        let spawn_key = Value::Str(ctx.heap().intern("spawn")?);
        let wake_key = Value::Str(ctx.heap().intern("wake")?);
        let spawn = ctx.heap().rawget(env, spawn_key);
        let wake = ctx.heap().rawget(env, wake_key);
        let function = ctx.arg(1);
        let coroutine = ctx.call(spawn, &[function])?[0];
        let outcomes = ctx.call(wake, &[coroutine, function])?;
        if outcomes[0] == Value::Bool(false) {
            return Err(Error::raised(outcomes[1]));
        }
        Ok(Ret::Values(0))
    }

    let mut lua = new_lua();
    let co_lib = lua.get_global("coroutine");
    let spawn = field(&mut lua, co_lib, "create");
    let wake = field(&mut lua, co_lib, "resume");
    lua.set_global("spawn", spawn).unwrap();
    lua.set_global("wake", wake).unwrap();
    lua.register("descend", descend).unwrap();

    let f = load(
        &mut lua,
        proto(
            vec![
                abc(OP_MOVE, 1, 0, 0),
                abx(OP_GETGLOBAL, 0, 0),
                abc(OP_CALL, 0, 2, 1),
                returned(0, 0),
            ],
            vec![text("descend")],
            2,
            1,
        ),
    );
    lua.pin(f);
    let co = lua.call(spawn, &[f]).unwrap()[0];
    let out = lua.call(wake, &[co, f]).unwrap();
    assert_eq!(out[0], Value::Bool(false));
    // docs/architecture.md specifies the additional 200-call native recursion limit.
    assert_eq!(as_text(&lua, out[1]), "stack overflow");
}

#[test]
fn interruption_is_observed_at_a_backward_jump_inside_a_call() {
    fn interrupt(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        let Value::Userdata(flag) = ctx.arg(1) else {
            panic!("expected interrupt flag")
        };
        let flag = ctx.heap().userdata::<Arc<std::sync::atomic::AtomicBool>>(flag).unwrap();
        flag.store(true, Ordering::Relaxed);
        Ok(Ret::Values(0))
    }
    let mut lua = new_lua();
    let arm = Value::Function(lua.register("arm", interrupt).unwrap());
    let flag = lua.interrupt_handle();
    let userdata = Value::Userdata(lua.heap_mut().new_userdata(flag.clone()).unwrap());
    let f = load(
        &mut lua,
        proto(vec![abc(OP_CALL, 0, 2, 1), asbx(OP_JMP, 0, -1)], vec![], 2, 2),
    );
    // docs/architecture.md specifies the embedding interrupt control.
    let error = lua.call(f, &[arm, userdata]).unwrap_err();
    assert_eq!(error.message.as_deref(), Some("interrupted"));
    flag.store(false, Ordering::Relaxed);
}

#[test]
fn native_library_arguments_and_resource_loader() {
    fn loader(path: &str) -> Result<Option<Proto>, Error> {
        Ok((path == "fixtures/demo.lbc")
            .then(|| proto(vec![abx(OP_LOADK, 0, 0), returned(0, 1)], vec![number(29.0)], 1, 0)))
    }
    let mut lua = new_lua();
    let package = lua.heap_mut().new_table().unwrap();
    let path = string(&mut lua, "missing;fixtures/");
    put(&mut lua, package, "classpath", path);
    lua.set_global("package", Value::Table(package)).unwrap();
    lua.set_bytecode_loader(Some(loader));
    let load_bytecode = lua.get_global("bytecodeloader");
    let module = string(&mut lua, "demo");
    let loaded = lua.call(load_bytecode, &[module]).unwrap()[0];
    assert_eq!(lua.call(loaded, &[]).unwrap(), [Value::Number(29.0)]);
    let missing = string(&mut lua, "missing");
    let out = lua.call(load_bytecode, &[missing]).unwrap();
    // BaseLib.java:460 and KahluaUtil.java:295–298, 315–318.
    assert_eq!(
        as_text(&lua, out[0]),
        "Could not find the bytecode for 'missing' in classpath"
    );
    assert_eq!(
        lua.call(load_bytecode, &[]).unwrap_err().message.as_deref(),
        Some("missing argument #1to 'loader'")
    );
    assert_eq!(
        lua.call(load_bytecode, &[Value::Bool(false)])
            .unwrap_err()
            .message
            .as_deref(),
        Some("bad argument #1 to 'loader' (string expected, got nil)")
    );
    let tonumber = lua.get_global("tonumber");
    let hexadecimal = string(&mut lua, "ff");
    assert_eq!(
        lua.call(tonumber, &[hexadecimal, Value::Number(16.0)]).unwrap(),
        [Value::Number(255.0)]
    );
    let invalid_radix = string(&mut lua, "1");
    // KahluaUtil.java:222–223 and BaseLib.java:399–400.
    assert_eq!(
        lua.call(tonumber, &[invalid_radix, Value::Number(1.0)])
            .unwrap_err()
            .message
            .as_deref(),
        Some("base out of range")
    );
    let invalid_radix = string(&mut lua, "1");
    assert_eq!(
        lua.call(tonumber, &[invalid_radix, Value::Number(2.5)])
            .unwrap_err()
            .message
            .as_deref(),
        Some("base is not an integer")
    );
}

#[test]
fn native_upvalues_keep_values_alive_across_native_to_lua_calls() {
    fn read_upvalue(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        let old = ctx.upvalue(0);
        ctx.set_upvalue(0, ctx.arg(1))?;
        ctx.push(old)?;
        Ok(Ret::Values(1))
    }

    fn closure_factory(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        let table = Value::Table(ctx.heap().new_table()?);
        ctx.push(table)?;
        ctx.call(ctx.arg(1), &[])?;
        let closure = ctx.new_native("read_upvalue", read_upvalue, &[table])?;
        ctx.push(Value::Function(closure))?;
        Ok(Ret::Values(1))
    }

    let mut lua = new_lua();
    let factory = Value::Function(lua.register("factory", closure_factory).unwrap());
    let callback = load(&mut lua, proto(vec![returned(0, 0)], vec![], 1, 0));
    let closure = lua.call(factory, &[callback]).unwrap()[0];
    lua.pin(closure);
    lua.gc_collect();
    let output = lua.call(closure, &[Value::Bool(true)]).unwrap();
    let Value::Table(table) = output[0] else {
        panic!("expected table in upvalue")
    };
    assert!(lua.heap().table(table).is_empty());
    lua.gc_collect();
    assert_eq!(lua.call(closure, &[]).unwrap(), [Value::Bool(true)]);
}

#[test]
fn setfenv_and_getfenv_use_the_numeric_call_level() {
    let mut lua = new_lua();
    let new_env = lua.heap_mut().new_table().unwrap();
    put(&mut lua, new_env, "x", Value::Number(37.0));
    let getfenv = lua.get_global("getfenv");
    put(&mut lua, new_env, "getfenv", getfenv);
    let p = proto(
        vec![
            abx(OP_GETGLOBAL, 1, 0),
            abx(OP_LOADK, 2, 1),
            abc(OP_MOVE, 3, 0, 0),
            abc(OP_CALL, 1, 3, 2),
            abx(OP_GETGLOBAL, 1, 2),
            abc(OP_CALL, 1, 1, 2),
            abx(OP_GETGLOBAL, 2, 3),
            returned(1, 2),
        ],
        vec![text("setfenv"), number(1.0), text("getfenv"), text("x")],
        4,
        1,
    );
    assert_eq!(
        eval(&mut lua, p, &[Value::Table(new_env)]),
        [Value::Table(new_env), Value::Number(37.0)]
    );
    // BaseLib.java:234.
    let error = lua.call(getfenv, &[Value::Number(-1.0)]).unwrap_err();
    assert_eq!(error.message.as_deref(), Some("level must be non-negative"));
}

#[test]
fn coroutine_error_stringifies_the_original_value() {
    let mut lua = new_lua();
    let lib = lua.get_global("coroutine");
    let create = field(&mut lua, lib, "create");
    let resume = field(&mut lua, lib, "resume");
    let body = load(
        &mut lua,
        proto(
            vec![
                abc(OP_MOVE, 1, 0, 0),
                abx(OP_GETGLOBAL, 0, 0),
                abc(OP_CALL, 0, 2, 1),
                returned(0, 0),
            ],
            vec![text("error")],
            2,
            1,
        ),
    );
    let co = lua.call(create, &[body]).unwrap()[0];
    let values = lua.call(resume, &[co, Value::Bool(false)]).unwrap();
    assert_eq!(values[0], Value::Bool(false));
    // KahluaException.java:39–44 and KahluaThread.java:911–913.
    assert_eq!(as_text(&lua, values[1]), "false");
    // Coroutine.java:251–263 and Prototype.java:145–147.
    assert_eq!(as_text(&lua, values[2]), "at error\nat fixture:3\n");
}

#[test]
fn pcall_catches_the_error_whenever_it_got_as_far_as_calling() {
    // Sweep the headroom a memory limit leaves. The callee fills a table the globals hold, so the
    // bytes it charged are still charged when the error reaches pcall, and the headroom left at
    // that moment walks through the whole range as the limit moves. A limit tight enough to stop
    // pcall before the call is told apart from one that lets the error escape the pcall that should
    // have caught it by whether the callee ran at all.
    //
    // Catching needs room for pcall's four results, which is why this is not obvious: the property
    // holds because unwinding pops two call frames first, and a `Frame` is larger than the three
    // stack slots the results still need. This guards that, so a smaller frame cannot quietly make
    // an out-of-memory error escape the pcall that should have caught it.
    static RAN: AtomicUsize = AtomicUsize::new(0);

    fn grow(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        RAN.fetch_add(1, Ordering::Relaxed);
        let Value::Table(store) = ctx.arg(1) else {
            panic!("expected the store")
        };
        for index in 0.. {
            ctx.heap()
                .rawset(store, Value::Number(f64::from(index)), Value::Bool(true))?;
        }
        unreachable!("the table grows until the limit stops it")
    }

    let mut caught = 0;
    for extra in 0..600 {
        let mut lua = new_lua();
        let grow = Value::Function(lua.register("grow", grow).unwrap());
        let store = Value::Table(lua.heap_mut().new_table().unwrap());
        lua.set_global("store", store).unwrap();
        let pcall = lua.get_global("pcall");
        RAN.store(0, Ordering::Relaxed);
        lua.set_memory_limit(lua.heap().memory_used() + extra);
        let outcome = lua.call(pcall, &[grow, store]);
        lua.set_memory_limit(None);
        if RAN.load(Ordering::Relaxed) == 0 {
            continue;
        }
        let values = outcome.unwrap_or_else(|error| panic!("the error escaped pcall at +{extra}: {error}"));
        assert_eq!(values[0], Value::Bool(false));
        assert_eq!(as_text(&lua, values[1]), "not enough memory");
        caught += 1;
    }
    assert!(
        caught > 100,
        "only {caught} limits in the sweep let pcall reach the call"
    );
}

#[test]
fn a_coroutine_that_cannot_be_started_stays_suspended_and_raises_in_the_resumer() {
    let mut lua = new_lua();
    let lib = lua.get_global("coroutine");
    let create = field(&mut lua, lib, "create");
    let resume = field(&mut lua, lib, "resume");
    let status = field(&mut lua, lib, "status");
    // 200 registers: the entry frame needs over 3 KiB, far more than resume's own frame.
    let mut wide = proto(vec![returned(0, 0)], vec![], 200, 0);
    wide.max_stack_size = 200;
    let body = load(&mut lua, wide);
    lua.pin(body);
    let co = lua.call(create, &[body]).unwrap()[0];
    lua.pin(co);

    lua.set_memory_limit(lua.heap().memory_used() + 1024);
    // CoroutineLib.java:118–121 raises in the resumer, so this is an error and not `false, message`.
    let error = lua.call(resume, &[co]).unwrap_err();
    lua.set_memory_limit(None);
    assert_eq!(error.message.as_deref(), Some("not enough memory"));
    let out = lua.call(status, &[co]).unwrap();
    assert_eq!(as_text(&lua, out[0]), "suspended");
    assert_eq!(lua.call(resume, &[co]).unwrap(), [Value::Bool(true)]);
}

#[test]
fn every_prototype_of_a_chunk_carries_the_chunk_name() {
    let mut lua = new_lua();
    // The inner function indexes a nil global, so both frames reach the trace.
    let inner = proto(
        vec![
            abx(OP_GETGLOBAL, 0, 0),
            abc(OP_GETTABLE, 0, 0, BITRK + 1),
            returned(0, 1),
        ],
        vec![text("absent"), text("field")],
        1,
        0,
    );
    let mut outer = proto(
        vec![abx(OP_CLOSURE, 0, 0), abc(OP_CALL, 0, 1, 1), returned(0, 0)],
        vec![],
        1,
        0,
    );
    outer.protos.push(Arc::new(inner));
    let f = lua.load_proto(outer, "named").unwrap();
    let error = lua.call(f, &[]).unwrap_err();
    assert_eq!(error.message.as_deref(), Some("attempted index of non-table: null"));
    // Prototype.java:145–147 gives every prototype of the chunk the one name.
    assert_eq!(error.traceback, "at named:2\nat named:2\n");
}

#[test]
fn arguments_a_native_passes_outlive_a_callee_that_declares_fewer_parameters() {
    fn pass(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        let table = ctx.heap().new_table()?;
        // The callee declares no parameters, so push_call keeps none of these on the stack.
        ctx.call(ctx.arg(1), &[Value::Table(table), Value::Bool(true)])?;
        assert!(ctx.heap().table(table).is_empty(), "the argument was collected");
        ctx.push(Value::Table(table))?;
        Ok(Ret::Values(1))
    }

    let mut lua = Lua::new_bare();
    lua.gc_stress(true);
    let pass = Value::Function(lua.register("pass", pass).unwrap());
    let callee = load(&mut lua, proto(vec![returned(0, 0)], vec![], 1, 0));
    lua.pin(callee);
    assert!(matches!(lua.call(pass, &[callee]).unwrap()[0], Value::Table(_)));
}

#[test]
fn a_concat_charges_its_buffer_before_building_it() {
    let mut lua = new_lua();
    // Both halves and the whole result are interned and pinned up front, so interning the result
    // charges nothing: only the join buffer can meet the limit. Before the buffer was charged, this
    // concat succeeded under any limit at all.
    let half = "x".repeat(4096);
    let piece = string(&mut lua, &half);
    lua.pin(piece);
    let whole = string(&mut lua, &half.repeat(2));
    lua.pin(whole);
    let f = load(
        &mut lua,
        proto(vec![abc(OP_CONCAT, 0, 0, 1), returned(0, 1)], vec![], 2, 2),
    );
    lua.pin(f);
    assert_eq!(lua.call(f, &[piece, piece]).unwrap(), [whole]);

    // The buffer needs 8192 UTF-16 units, 16 KiB; the frame it runs in needs under a hundred bytes.
    // Room for the frame but not the buffer fails; room for both does not, so it is the buffer's
    // size that decides and not some other allocation.
    let used = lua.heap().memory_used();
    lua.set_memory_limit(used + 4096);
    let error = lua.call(f, &[piece, piece]).unwrap_err();
    assert_eq!(error.message.as_deref(), Some("not enough memory"));
    lua.set_memory_limit(used + 32768);
    assert_eq!(lua.call(f, &[piece, piece]).unwrap(), [whole]);
    lua.set_memory_limit(None);
}

#[test]
fn the_embedding_api_builds_values_classes_and_host_objects() {
    fn kept(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        // self is argument one; the counter lives in the host object, the table in its slot.
        let Value::Userdata(object) = ctx.arg(1) else {
            panic!("expected the host object")
        };
        let counter = *ctx.heap().userdata::<u32>(object).expect("a counted host object");
        *ctx.heap().userdata_mut::<u32>(object).unwrap() = counter + 1;
        let held = ctx.heap().userdata_slots(object)[0];
        ctx.push(Value::Number(f64::from(counter)))?;
        ctx.push(held)?;
        Ok(Ret::Values(2))
    }

    fn upvalue(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        ctx.push(ctx.upvalue(0))?;
        Ok(Ret::Values(1))
    }

    let mut lua = new_lua();
    assert_eq!(lua.memory_used(), lua.heap().memory_used());

    // set_global and remove_global
    lua.set_global("gone", Value::Bool(true)).unwrap();
    lua.remove_global("gone").unwrap();
    lua.remove_global("never interned").unwrap();
    assert_eq!(lua.get_global("gone"), Value::Nil);

    // create_table, create_function, create_closure. What the host keeps, the host pins.
    let table = lua.create_table().unwrap();
    lua.pin(Value::Table(table));
    let plain = Value::Function(lua.create_function("plain", upvalue).unwrap());
    lua.pin(plain);
    let closed = Value::Function(lua.create_closure("closed", upvalue, &[Value::Table(table)]).unwrap());
    lua.pin(closed);
    assert_eq!(lua.call(plain, &[]).unwrap(), [Value::Nil]);
    assert_eq!(lua.call(closed, &[]).unwrap(), [Value::Table(table)]);

    // register_class and create_userdata: the methods are reached through the class metatable.
    let class = lua.register_class("Counter", &[("kept", kept)]).unwrap();
    let object = lua.create_userdata("Counter", Box::new(7u32)).unwrap();
    lua.heap_mut()
        .set_userdata_slots(object, vec![Value::Table(table)])
        .unwrap();
    let object = Value::Userdata(object);
    lua.pin(object);
    lua.pin(Value::Table(class));
    // KahluaUtil.java:109–111 keys the metatable by class in the environment.
    let classes = lua.get_global("__classmetatables");
    assert_eq!(field(&mut lua, classes, "Counter"), Value::Table(class));

    // SELF then CALL: object:kept()
    let call = load(
        &mut lua,
        proto(
            vec![abc(OP_SELF, 1, 0, BITRK), abc(OP_CALL, 1, 2, 3), returned(1, 2)],
            vec![text("kept")],
            4,
            1,
        ),
    );
    lua.pin(call);
    lua.gc_collect();
    assert_eq!(
        lua.call(call, &[object]).unwrap(),
        [Value::Number(7.0), Value::Table(table)]
    );
    // The slot kept the table alive through the collection, with no pin of its own.
    assert_eq!(
        lua.call(call, &[object]).unwrap(),
        [Value::Number(8.0), Value::Table(table)]
    );
}

#[test]
fn a_native_anchors_a_value_in_its_result_area_across_calls() {
    fn anchored(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        ctx.push(Value::Nil)?;
        for round in 0..4 {
            let fresh = Value::Table(ctx.heap().new_table()?);
            ctx.replace_pushed(0, fresh)?;
            ctx.call(ctx.arg(1), &[])?;
            let Value::Table(kept) = ctx.pushed_at(0) else {
                panic!("round {round} lost the anchored table")
            };
            assert!(ctx.heap().table(kept).is_empty());
            assert_eq!(ctx.pushed(), 1, "the result area grew");
        }
        assert!(ctx.replace_pushed(1, Value::Nil).is_err());
        ctx.set_pushed(0)?;
        Ok(Ret::Values(0))
    }

    let mut lua = Lua::new_bare();
    lua.gc_stress(true);
    let anchored = Value::Function(lua.register("anchored", anchored).unwrap());
    let callee = load(&mut lua, proto(vec![returned(0, 0)], vec![], 1, 0));
    lua.pin(callee);
    assert_eq!(lua.call(anchored, &[callee]).unwrap(), []);
}

#[test]
fn an_error_that_leaves_the_vm_renders_its_value_as_kahlua_renders_it() {
    let mut lua = new_lua();
    let raise = lua.get_global("error");
    // KahluaException.getMessage() is `errorMessage.toString()` (KahluaException.java:35-40), and
    // Java's String.valueOf(Double) is Double.toString: 1.0E7, not Lua's 1e+07 or a long.
    for (value, shown) in [
        (Value::Number(1e7), "1.0E7"),
        (Value::Number(3.0), "3.0"),
        (Value::Number(f64::NAN), "NaN"),
        (Value::Bool(false), "false"),
        (Value::Nil, "nil"),
    ] {
        let error = lua.call(raise, &[value]).unwrap_err();
        assert_eq!(error.message.as_deref(), Some(shown), "{value:?}");
        // Display shows the message, never Rust's own debug text for the value.
        assert!(error.to_string().starts_with(shown), "{}", error);
        // The raised value comes through untouched. NaN is never equal to itself, as in Lua.
        match (error.value, value) {
            (Value::Number(raised), Value::Number(sent)) if sent.is_nan() => assert!(raised.is_nan()),
            (raised, sent) => assert_eq!(raised, sent),
        }
    }
    // A string value stays itself, down to its unpaired surrogates.
    let text = Value::Str(lua.heap_mut().intern("plain").unwrap());
    lua.pin(text);
    let error = lua.call(raise, &[text]).unwrap_err();
    assert_eq!(error.message.as_deref(), Some("plain"));

    // A table has no Java text of its own, so Kahlua shows what its toString gives; the port's
    // rendering is its own, but it must still be a message and not a debug dump.
    let table = Value::Table(lua.heap_mut().new_table().unwrap());
    lua.pin(table);
    let error = lua.call(raise, &[table]).unwrap_err();
    assert!(
        error
            .message
            .as_deref()
            .is_some_and(|message| message.starts_with("table 0x")),
        "{error}"
    );
    assert_eq!(error.value, table);
}

/// A pin belongs to the state that handed it out: a heap reference means nothing in another state,
/// so unpinning there must release nothing of its own.
#[test]
fn a_pin_is_only_good_in_the_state_that_made_it() {
    let mut one = new_lua();
    let mut two = new_lua();
    let kept = Value::Table(two.heap_mut().new_table().unwrap());
    let in_two = two.pin(kept);
    let own = Value::Table(one.heap_mut().new_table().unwrap());
    let in_one = one.pin(own);

    assert_eq!(one.unpin(in_two), None, "a foreign pin releases nothing");
    assert_eq!(two.unpin(in_one), None);
    // The foreign unpins left both states' own pins in place.
    assert_eq!(two.unpin(in_two), Some(kept));
    assert!(one.unpin(in_one).is_some());
    // A pin released twice is gone, not another state's slot.
    assert_eq!(two.unpin(in_two), None);
}

/// `KahluaThread.pcall` returns `{ false, errorMessage, stackTrace, exception }`, and the fourth is
/// the Java exception itself (KahluaThread.java:1218–1237). `Throwable.toString()` is
/// "<class name>: <getMessage()>"; `BaseLib.error` raises a `KahluaException`, whose `getMessage` is
/// the raised value's own `toString` (KahluaException.java:35–40), and everything the VM itself
/// refuses is a `RuntimeException` over the message (`KahluaUtil.fail`).
#[test]
fn the_fourth_pcall_result_reads_as_a_java_throwable() {
    let mut lua = Lua::new();
    let shown = |lua: &mut Lua, body: &str| {
        let source = format!(
            "local ok, message, trace, exception = pcall(function() {body} end)
             return tostring(ok) .. '|' .. tostring(message) .. '|' .. type(exception) .. '|' .. tostring(exception)"
        );
        let chunk = lua.load(&source, "fixture").expect("compiles");
        match lua.call(chunk, &[]).expect("pcall catches").first() {
            Some(&Value::Str(text)) => lua.heap().string(text).to_utf8_lossy(),
            other => panic!("{body} gave {other:?}"),
        }
    };
    assert_eq!(
        shown(&mut lua, "error('boom')"),
        "false|boom|userdata|se.krka.kahlua.vm.KahluaException: boom"
    );
    // The raised value reaches Lua untouched, so `tostring` gives Kahlua's own number text while the
    // exception gives Java's.
    assert_eq!(
        shown(&mut lua, "error(1e7)"),
        "false|10000000|userdata|se.krka.kahlua.vm.KahluaException: 1.0E7"
    );
    assert_eq!(
        shown(&mut lua, "error(nil)"),
        "false|nil|userdata|se.krka.kahlua.vm.KahluaException: nil"
    );
    assert_eq!(
        shown(&mut lua, "local t = nil return t.x"),
        "false|attempted index of non-table: null|userdata|java.lang.RuntimeException: attempted index of non-table: null"
    );
}

#[test]
fn errors_carry_their_kind_and_the_innermost_lua_position() {
    let mut lua = new_lua();
    let f = lua
        .load_proto(
            proto(
                vec![
                    abx(OP_GETGLOBAL, 0, 0),
                    abc(OP_GETTABLE, 0, 0, BITRK + 1),
                    returned(0, 1),
                ],
                vec![text("absent"), text("field")],
                1,
                0,
            ),
            "where.lua",
        )
        .unwrap();
    lua.pin(f);
    let error = lua.call(f, &[]).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Runtime);
    assert_eq!(error.chunk.as_deref(), Some("where.lua"));
    assert_eq!(error.line, Some(2));

    let spin = load(&mut lua, proto(vec![asbx(OP_JMP, 0, -1)], vec![], 1, 0));
    lua.pin(spin);
    lua.set_instruction_limit(10);
    assert_eq!(lua.call(spin, &[]).unwrap_err().kind, ErrorKind::InstructionLimit);
    lua.set_instruction_limit(None);
    lua.interrupt_handle().store(true, Ordering::Relaxed);
    assert_eq!(lua.call(spin, &[]).unwrap_err().kind, ErrorKind::Interrupt);
    lua.interrupt_handle().store(false, Ordering::Relaxed);

    lua.set_memory_limit(lua.memory_used());
    assert_eq!(lua.call(f, &[]).unwrap_err().kind, ErrorKind::Memory);
    lua.set_memory_limit(None);

    let deep = load(
        &mut lua,
        proto(
            vec![abx(OP_GETGLOBAL, 0, 0), abc(OP_CALL, 0, 1, 1), returned(0, 0)],
            vec![text("deep")],
            1,
            0,
        ),
    );
    lua.set_global("deep", deep).unwrap();
    assert_eq!(lua.call(deep, &[]).unwrap_err().kind, ErrorKind::StackOverflow);
}

#[test]
fn print_goes_to_the_output_sink_with_tabs_between_tostring_results() {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let mut lua = new_lua();
    let recorded = lines.clone();
    lua.set_output(Box::new(move |line| recorded.lock().unwrap().push(line.to_owned())));
    let print = lua.get_global("print");
    let shown = string(&mut lua, "shown");
    // BaseLib.java:298–312 joins the tostring results with tabs and prints one line.
    lua.call(print, &[shown, Value::Number(2.0), Value::Nil]).unwrap();
    lua.call(print, &[]).unwrap();
    lua.write_output("from the host");
    assert_eq!(*lines.lock().unwrap(), ["shown\t2\tnil", "", "from the host"]);
}

#[test]
fn a_native_can_rethrow_an_error_after_calling_back_into_lua() {
    // A host "try/finally": run the first argument, run the cleanup whatever happened, rethrow. The
    // cleanup's call may collect, so nothing the error carries may be a bare heap reference.
    fn try_finally(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        let error = ctx.call(ctx.arg(1), &[]).unwrap_err();
        ctx.call(ctx.arg(2), &[])?;
        Err(error)
    }
    let mut lua = Lua::new_bare();
    lua.gc_stress(true);
    let try_finally = Value::Function(lua.register("try_finally", try_finally).unwrap());
    // error("x", "a" .. 1): the prefix is a fresh string no root but the error itself holds.
    let raise = load(
        &mut lua,
        proto(
            vec![
                abx(OP_LOADK, 0, 0),
                abx(OP_LOADK, 1, 1),
                abc(OP_CONCAT, 0, 0, 1),
                abx(OP_GETGLOBAL, 1, 2),
                abx(OP_LOADK, 2, 3),
                abc(OP_MOVE, 3, 0, 0),
                abc(OP_CALL, 1, 3, 1),
                returned(0, 0),
            ],
            vec![text("a"), number(1.0), text("error"), text("x")],
            4,
            0,
        ),
    );
    lua.pin(raise);
    // The cleanup builds a fresh string, so a freed prefix slot would be reused before it is read.
    let cleanup = load(
        &mut lua,
        proto(
            vec![
                abx(OP_LOADK, 0, 0),
                abx(OP_LOADK, 1, 1),
                abc(OP_CONCAT, 0, 0, 1),
                returned(0, 1),
            ],
            vec![text("b"), number(2.0)],
            2,
            0,
        ),
    );
    lua.pin(cleanup);
    let error = lua.call(try_finally, &[raise, cleanup]).unwrap_err();
    assert_eq!(as_text(&lua, error.value), "x");
    // BaseLib.java:282–289 puts the prefix in front of the frames the error unwound through.
    assert!(
        error.traceback.starts_with("a1at error\n"),
        "unexpected trace: {:?}",
        error.traceback
    );
}

#[test]
fn protected_call_trace_prefix_preserves_unpaired_utf16_units() {
    let mut lua = new_lua();
    let prefix = Value::Str(lua.heap_mut().intern_units(&[0xd800]).unwrap());
    let raise = lua.get_global("error");
    let values = lua
        .call(lua.get_global("pcall"), &[raise, Value::Bool(false), prefix])
        .unwrap();
    let Value::Str(trace) = values[2] else {
        panic!("expected trace")
    };
    // BaseLib.java:282–289 and Coroutine.java:261 append the verbatim Java string before the native frame.
    let expected: Vec<_> = std::iter::once(0xd800).chain("at error\n".encode_utf16()).collect();
    assert_eq!(lua.heap().string(trace).units().collect::<Vec<_>>(), expected);
}

/// How many values `unpack` may spread: the stack limit as Kahlua counts it.
///
/// `tests/parity/limits.lua` searches for the largest `select("#", unpack(t))` that returns. The
/// recordings have upstream Kahlua2 reach 976 of its 1000 registers and the Kahlua Project Zomboid
/// ships reach 2976 of its 3000 (`tests/parity/expected/limits.kahlua2.txt`, `limits.pz.txt`), both
/// 24 short of the limit. Those 24 are the slots `Coroutine.objectStack` holds and this port's stack
/// does not: one per call frame, for the function value Kahlua keeps at `returnBase`.
#[test]
fn the_value_stack_limit_counts_the_slots_kahlua_counts() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/parity/limits.lua");
    let probe = std::fs::read_to_string(path).expect("the limits probe");
    for (frames, stack, reached) in [(100, 1000, "976"), (1000, 3000, "2976")] {
        // The deepest run goes 995 Lua frames down, which a debug build cannot do on a small stack.
        let line = run_on_large_stack(|| {
            // `limits.lua` wants the whole upstream environment: `ipairs` comes from stdlib.lua.
            let mut lua = Lua::new();
            lua.gc_stress(std::env::var_os("KAHLUA_GC_STRESS").is_some());
            lua.set_call_limits(frames, stack);
            let lines = Arc::new(Mutex::new(Vec::new()));
            let collected = lines.clone();
            lua.set_output(Box::new(move |line| {
                collected.lock().expect("a sink").push(line.to_owned());
            }));
            let chunk = lua.load(&probe, "limits.lua").expect("the probe compiles");
            lua.call(chunk, &[]).expect("the probe runs");
            drop(lua);
            let lines = Arc::try_unwrap(lines).expect("the only sink").into_inner().unwrap();
            lines
                .into_iter()
                .find(|line| line.starts_with("stack values\t"))
                .expect("the probe reports the stack values it reached")
        });
        assert_eq!(
            line,
            format!("stack values\t{reached}"),
            "with a {stack}-register stack"
        );
    }
}

#[test]
fn a_conditional_counts_a_forward_jump_only_on_the_path_that_takes_it() {
    let mut lua = new_lua();
    let function = load(
        &mut lua,
        proto(
            vec![
                abc(OP_TEST, 0, 0, 1),
                asbx(OP_JMP, 0, 3),
                abx(OP_LOADK, 1, 0),
                abc(OP_MOVE, 0, 1, 0),
                returned(0, 1),
                returned(0, 1),
            ],
            vec![number(7.0)],
            2,
            1,
        ),
    );
    lua.pin(function);
    for (input, result, count) in [(true, Value::Bool(true), 3), (false, Value::Number(7.0), 4)] {
        let before = lua.instructions();
        assert_eq!(lua.call(function, &[Value::Bool(input)]).unwrap(), [result]);
        assert_eq!(lua.instructions() - before, count);
    }
}

#[test]
fn a_jump_can_enter_the_middle_of_a_move_sequence_across_dispatch_blocks() {
    let mut code = vec![
        abx(OP_LOADK, 0, 0),
        abc(OP_LOADBOOL, 1, 0, 0),
        abc(OP_TEST, 1, 0, 1),
        abx(OP_LOADK, 0, 1),
        abc(OP_LOADBOOL, 1, 1, 0),
        abc(OP_TEST, 1, 0, 1),
        asbx(OP_JMP, 0, 66),
    ];
    code.resize(73, abc(OP_MOVE, 0, 1, 0));
    code.extend([abc(OP_MOVE, 2, 0, 0), abc(OP_MOVE, 3, 2, 0), returned(3, 1)]);
    for limit in [None, Some(usize::MAX)] {
        let mut lua = new_lua();
        lua.set_memory_limit(limit);
        let function = load(&mut lua, proto(code.clone(), vec![number(7.0), number(0.0)], 4, 0));
        let before = lua.instructions();
        assert_eq!(lua.call(function, &[]).unwrap(), [Value::Number(7.0)]);
        // The executed PCs are 0, 1, 2, 4, 5, 6, 73, 74 and 75.
        assert_eq!(lua.instructions() - before, 9);
    }
}

#[test]
fn a_fixed_result_call_clears_high_registers_written_on_a_different_path() {
    let mut lua = new_lua();
    let math = lua.get_global("math");
    let sqrt = field(&mut lua, math, "sqrt");
    let chunk = proto(
        vec![
            abx(OP_LOADK, 7, 0),
            abx(OP_LOADK, 1, 1),
            asbx(OP_JMP, 0, 1),
            abc(OP_CALL, 0, 2, 2),
            abc(OP_CALL, 0, 2, 2),
            returned(0, 8),
        ],
        vec![number(99.0), number(16.0)],
        8,
        1,
    );
    let mut expected = [Value::Nil; 8];
    expected[0] = Value::Number(4.0);
    assert_eq!(eval(&mut lua, chunk, &[sqrt]), expected);
}

#[test]
fn numeric_table_keys_that_share_a_position_hint_still_compare_exactly() {
    let mut lua = new_lua();
    let table = lua.create_table().unwrap();
    lua.pin(Value::Table(table));
    for (key, value) in [(1.0, 10.0), (1.25, 20.0), (4_294_967_297.0, 30.0)] {
        lua.heap_mut()
            .rawset(table, Value::Number(key), Value::Number(value))
            .unwrap();
    }
    let lookup = load(
        &mut lua,
        proto(
            vec![
                abc(OP_GETTABLE, 2, 0, 1),
                abc(OP_TEST, 2, 0, 256),
                asbx(OP_JMP, 0, 1),
                abx(OP_LOADK, 2, 0),
                returned(2, 1),
            ],
            vec![number(-1.0)],
            3,
            2,
        ),
    );
    lua.pin(lookup);
    for (key, expected) in [(1.0, 10.0), (1.25, 20.0), (4_294_967_297.0, 30.0), (1.125, -1.0)] {
        assert_eq!(
            lua.call(lookup, &[Value::Table(table), Value::Number(key)]).unwrap(),
            [Value::Number(expected)]
        );
    }
}

#[test]
fn literal_field_fallback_and_setlist_payload_retain_their_original_operands() {
    fn requested_key(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        ctx.push(ctx.arg(2))?;
        Ok(Ret::Values(1))
    }
    let mut lua = new_lua();
    let callback = Value::Function(lua.register("requested_key", requested_key).unwrap());
    let table = lua.create_table().unwrap();
    let mt = lua.create_table().unwrap();
    put(&mut lua, mt, "__index", callback);
    lua.heap_mut().set_metatable(table, Some(mt));
    let _pin = lua.pin(Value::Table(table));
    let code = vec![
        abx(OP_LOADK, 1, 1),
        abc(OP_SETLIST, 0, 1, 0),
        abc(OP_GETTABLE, 0, 0, BITRK),
        abc(OP_GETTABLE, 1, 0, BITRK | 2),
        returned(1, 1),
    ];
    let values = eval(
        &mut lua,
        proto(code, vec![text("payload"), number(91.0), text("missing")], 2, 1),
        &[Value::Table(table)],
    );
    assert_eq!(as_text(&lua, values[0]), "missing");
    // Block 4,194,310 starts at (block - 1) * 50 + 1.
    assert_eq!(
        lua.heap().rawget(table, Value::Number(209_715_451.0)),
        Value::Number(91.0)
    );
}
