//! Source text through the compiler and the interpreter together.

use kahlua::{Lua, Value};

fn source_lua() -> Lua {
    let mut lua = Lua::new_bare();
    lua.gc_stress(std::env::var_os("KAHLUA_GC_STRESS").is_some());
    lua
}

fn run(source: &str) -> Vec<Value> {
    let mut lua = source_lua();
    let chunk = lua.load(source, "test").expect("compiles");
    lua.call(chunk, &[]).expect("runs")
}

fn number(source: &str) -> f64 {
    match run(source).first() {
        Some(Value::Number(n)) => *n,
        other => panic!("expected a number, got {other:?}"),
    }
}

#[test]
fn arithmetic_closures_and_loops_run_from_source() {
    assert_eq!(number("return 1 + 2 * 3"), 7.0);
    assert_eq!(number("local s = 0 for i = 1, 100 do s = s + i end return s"), 5050.0);
    assert_eq!(
        number("local function f(n) if n < 2 then return n end return f(n - 1) + f(n - 2) end return f(20)"),
        6765.0
    );
    assert_eq!(number("local t = {} for i = 1, 60 do t[i] = i end return #t"), 60.0);
    assert_eq!(
        number("local n = 0 for k, v in table.pairs({a = 1, b = 2, 3}) do n = n + v end return n"),
        6.0
    );
    assert_eq!(number("return select('#', string.find('hello world', 'o w'))"), 2.0);
}

#[test]
fn loadstring_compiles_in_the_callers_environment() {
    assert_eq!(number("x = 41 local f = loadstring('return x + 1') return f()"), 42.0);
    let results = run("return loadstring('return +')");
    assert_eq!(results[0], Value::Nil);
    assert!(matches!(results[1], Value::Str(_)));
}

#[test]
fn a_syntax_error_is_reported_by_load() {
    let mut lua = source_lua();
    let error = lua.load("x = = 1", "bad").unwrap_err();
    assert!(error.to_string().contains("bad"), "{error}");
    // The compiler already found the position, so the error carries it rather than only naming it in
    // the message.
    assert_eq!(error.kind, kahlua::ErrorKind::Syntax);
    assert_eq!(error.chunk.as_deref(), Some("bad"));
    assert_eq!(error.line, Some(1));

    // `return` ends a block, so the second one is already too much on line two.
    let error = lua.load("return 1\nreturn 2\n", "bad").unwrap_err();
    assert_eq!(error.message.as_deref(), Some("bad:2: '<eof>' expected near `return`"));
    assert_eq!(error.line, Some(2), "{error}");

    // A chunk with no name of its own is positioned by its own text, as `loadstring(source)` is.
    let error = lua.load_anonymous("x = = 1").unwrap_err();
    assert_eq!(error.chunk.as_deref(), Some("[string \"x = = 1\"]"));
    assert_eq!(error.line, Some(1));
}

/// The chunk's instructions, as the compiler really emits them.
fn listing(source: &str) -> Vec<(u32, u32, u32, u32)> {
    use kahlua_compiler::opcode::{a, b, c, op};
    kahlua_compiler::compile(source, "test")
        .expect("compiles")
        .code
        .iter()
        .map(|&i| (op(i), a(i), b(i), c(i)))
        .collect()
}

#[test]
fn negating_nil_or_a_boolean_reads_a_register_the_frame_does_not_have() {
    use kahlua_compiler::opcode::{BITRK, OP_UNM};

    // The compiler forces a register only for a VK operand (parse.rs, `prefix`), as Kahlua's fork
    // does, so these three reach OP_UNM with a constant-addressed B.
    for source in ["return -nil", "return -true", "return -false"] {
        let unm = listing(source)
            .into_iter()
            .find(|&(opcode, ..)| opcode == OP_UNM)
            .unwrap_or_else(|| panic!("{source} has no OP_UNM"));
        assert!(unm.2 >= BITRK, "{source} addressed B as a register: {unm:?}");
    }

    // KahluaThread.java:339 reads that B as a plain register, which lands past the frame in Java's
    // object stack and reads as null, so rawTonumber gives null, there is no __unm, and the call of
    // a null metamethod raises. KahluaThread.java:123 is the wording.
    let mut lua = source_lua();
    for source in ["return -nil", "return -true", "return -false"] {
        let chunk = lua.load(source, "test").expect("compiles and loads");
        lua.pin(chunk);
        let error = lua.call(chunk, &[]).unwrap_err();
        assert_eq!(error.message.as_deref(), Some("tried to call nil"), "{source}");
    }
    // pcall catches it like any other Lua error, and nothing about it is a panic.
    assert_eq!(
        number("local ok = pcall(function() return -nil end) return ok and 1 or 0"),
        0.0
    );
}

#[test]
fn the_modulo_operator_truncates_the_quotient_with_javas_saturating_cast() {
    // KahluaThread.java:1027–1032 computes `v1 - (int)(v1 / v2) * v2`, so the runtime `%` truncates
    // the quotient where Lua 5.1 floors it, and the cast saturates at the limits of a Java int.
    // Every value below is worked out by hand from that formula. The operands are locals, so these
    // really run OP_MOD: the compiler folds `%` between two literals with Java's own `%` instead
    // (FuncState.java:863–865), which is a divergence Kahlua has as well, checked at the end.
    for (source, expected) in [
        // 5 - (int)(1.666) * 3 = 5 - 3
        ("return 5 % 3", 2.0),
        // -5 - (int)(-1.666) * 3 = -5 - (-1 * 3); Lua 5.1 gives 1.
        ("return -5 % 3", -2.0),
        // 5 - (int)(-1.666) * -3 = 5 - 3; Lua 5.1 gives -1.
        ("return 5 % -3", 2.0),
        // -5 - (int)(1.666) * -3 = -5 + 3
        ("return -5 % -3", -2.0),
        // The quotient is exactly Integer.MAX_VALUE, so the cast keeps it: 2147483647 - 2147483647.
        ("return 2147483647 % 1", 0.0),
        // One more, and the cast saturates: 2147483648 - 2147483647 * 1. Lua 5.1 gives 0.
        ("return 2147483648 % 1", 1.0),
        // Saturating the other way: -2147483649 - (-2147483648 * 1). Lua 5.1 gives 0.
        ("return -2147483649 % 1", -1.0),
        // A quotient far past the cast's range: 1e30 - 2147483647 * 3 is still 1e30 in a double,
        // because 6442450941 is under half an ulp of 1e30 (which is 2^47).
        ("return 1e30 % 3", 1e30),
        // 5.5 - (int)(2.75) * 2 = 5.5 - 4
        ("return 5.5 % 2", 1.5),
    ] {
        // The operands go through locals, so the compiler cannot fold them away.
        let through_registers = source.replace("return ", "local a, b = ").replacen(" % ", ", ", 1) + " return a % b";
        assert_eq!(number(&through_registers), expected, "{through_registers}");
    }
    // A zero divisor short-circuits to NaN before any cast, and -0 is zero too.
    assert_eq!(
        number("local a, b = 7, 0 local m = a % b return m ~= m and 1 or 0"),
        1.0
    );
    assert_eq!(
        number("local a, b = 7, -0 local m = a % b return m ~= m and 1 or 0"),
        1.0
    );
    // (int)(3/inf) is 0, and `ipart * v2` is then 0 * inf, which is NaN: `3 % inf` is not 3.
    assert_eq!(
        number("local a, b = 3, 1/0 local m = a % b return m ~= m and 1 or 0"),
        1.0
    );
    // (int)(inf/3) saturates, and infinity less a finite product is still infinity.
    assert!(number("local a, b = 1/0, 3 return a % b").is_infinite());

    // Kahlua's compiler folds `%` with Java's own remainder, so a literal `%` and a register `%`
    // disagree past 2^31 in Kahlua too. The port reproduces both sides.
    assert_eq!(number("return 2147483648 % 1"), 0.0);
}

#[test]
fn an_array_and_a_table_print_as_their_java_classes_do() {
    // KahluaTableImpl.toString is "table 0x" and a decimal identity hash; KahluaArray inherits Object.toString,
    // "se.krka.kahlua.vm.KahluaArray@" and a hexadecimal one.
    let results = run("return tostring({}):match('^table 0x%d+$') ~= nil, \
         tostring(table.newarray()):match('^se%.krka%.kahlua%.vm%.KahluaArray@%x+$') ~= nil");
    assert_eq!(results, vec![Value::Bool(true), Value::Bool(true)]);
}

#[test]
fn the_interrupt_stops_a_native_loop_over_a_huge_range() {
    // table.insert at a position far below the border shifts about 2^31 entries in Kahlua, with no Lua
    // instruction in between; the host's interrupt must still stop it.
    let mut lua = source_lua();
    let flag = lua.interrupt_handle();
    let raiser = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let chunk = lua
        .load("local t = {1} table.insert(t, -2147483648, 2)", "huge")
        .expect("compiles");
    let error = lua.call(chunk, &[]).expect_err("interrupted");
    raiser.join().unwrap();
    assert_eq!(error.kind, kahlua::ErrorKind::Interrupt, "{error}");
}

#[test]
fn field_reads_and_writes_follow_the_key_across_layouts_and_compaction() {
    let values = run(r#"
        local a = { x = 1, y = 2 }
        local b = { y = 3, x = 4 }
        local function bump(t) t.x = t.x + 10 end
        bump(a)
        bump(b)
        a.x, a.y = nil, nil
        setmetatable(a, { __index = b, __newindex = function(t, k, v) rawset(t, k, v + 1) end })
        bump(a)
        return a.x, b.x, b.y
    "#);
    assert_eq!(values, [Value::Number(25.0), Value::Number(14.0), Value::Number(3.0)]);
}

#[test]
fn selected_results_follow_the_callable_and_the_requested_result_count() {
    let values = run(r##"
        local pick, root = select, math.sqrt
        select = function() return 22 end
        local function f(...)
            local x = pick(2, ...)
            local a, b = pick(2, ...)
            local n = pick("#suffix", ...)
            local missing = pick(99, ...)
            local y = root("81")
            return x, a, b, n, missing, y, select(2, ...)
        end
        return f(4, 9, 16)
    "##);
    assert_eq!(
        values,
        [
            Value::Number(9.0),
            Value::Number(9.0),
            Value::Number(16.0),
            Value::Number(3.0),
            Value::Nil,
            Value::Number(9.0),
            Value::Number(22.0)
        ]
    );
}

#[test]
fn numeric_calls_preserve_results_and_bytecode_counts_across_binding_changes() {
    let script = r##"
        local pick = select
        local root = math.sqrt
        local function greatest(best, ...)
            for i = 1, pick("#", ...) do
                local v = pick(i, ...)
                if best < v then best = v end
            end
            return best
        end
        local function distance(x, y) return root(x*x + y*y) end
        local function arithmetic(x, y)
            if x <= y then return -x else return (x-y)^2 end
        end
        local x, y = ...
        local a = greatest(x, y, 6)
        local b = distance(3, 4)
        local c = arithmetic(x, y)
        pick = function() return 0 end
        root = function(v) return v + 1 end
        local d = greatest(2, 9, 12)
        local e = distance(3, 4)
        return a, b, c, d, e
    "##;
    for (x, y, greatest, arithmetic) in [
        (8.0, -3.0, 8.0, 121.0),
        (-0.0, 0.0, 6.0, 0.0),
        (0.0, -0.0, 6.0, -0.0),
        (f64::NEG_INFINITY, 1.0, 6.0, f64::INFINITY),
    ] {
        let run = |limited| {
            let mut lua = source_lua();
            let chunk = lua.load(script, "numeric calls").unwrap();
            if limited {
                lua.set_instruction_limit(u64::MAX);
            }
            let start = lua.instructions();
            let values = lua.call(chunk, &[Value::Number(x), Value::Number(y)]).unwrap();
            let bits: Vec<_> = values
                .iter()
                .map(|value| match value {
                    Value::Number(n) => n.to_bits(),
                    other => panic!("expected a number, got {other:?}"),
                })
                .collect();
            (bits, lua.instructions() - start)
        };
        let direct = run(false);
        // A finite instruction budget runs the original bytecode, including both select calls.
        assert_eq!(direct, run(true));
        assert_eq!(direct.0, [greatest, 5.0, arithmetic, 2.0, 26.0].map(f64::to_bits));
    }
}

#[test]
fn numeric_calls_observe_environment_lookups_and_replacements() {
    let values = run(r#"
        local lookups = 0
        local function magnitude(x) return root(x*x) end
        local env = setmetatable({}, { __index = function(_, key)
            if key == "root" then
                lookups = lookups + 1
                return math.sqrt
            end
        end })
        setfenv(magnitude, env)
        local first = magnitude(-4)
        env.root = math.abs
        local second = magnitude(-3)
        env.root = nil
        local third = magnitude(-5)
        return first, second, third, lookups
    "#);
    assert_eq!(values, [4.0, 9.0, 5.0, 2.0].map(Value::Number));
}

#[test]
fn a_numeric_call_respects_the_frame_needed_by_its_native_callee() {
    let mut lua = source_lua();
    let script = lua
        .load(
            r#"
        local root = math.sqrt
        local function magnitude(x) return root(x*x) end
        local result = magnitude(-4)
        return result
    "#,
            "frame limit",
        )
        .unwrap();
    lua.pin(script);
    lua.set_call_limits(2, 1000);
    assert_eq!(
        lua.call(script, &[]).unwrap_err().kind,
        kahlua::ErrorKind::StackOverflow
    );
    lua.set_call_limits(3, 1000);
    assert_eq!(lua.call(script, &[]).unwrap(), [Value::Number(4.0)]);
}

#[test]
fn a_deep_coroutine_preserves_live_tables_across_yields_and_collections() {
    let values = run(r#"
        local function descend(n)
            local record = { n }
            local a, b, c, d, e, f, g = n, n, n, n, n, n, n
            if n == 0 then
                local captured = 40
                local first = coroutine.yield(function() captured = captured + 1; return captured end)
                local second = coroutine.yield(first + 1)
                return first + second + captured
            end
            local total = descend(n - 1)
            return total + a + b + c + d + e + f + g + record[1]
        end
        local co = coroutine.create(function() return descend(36) end)
        local ok1, update = coroutine.resume(co)
        collectgarbage()
        local ready = update()
        local ok2, echoed = coroutine.resume(co, 5)
        collectgarbage()
        local ok3, sum = coroutine.resume(co, 7)
        return ok1, ready, ok2, echoed, ok3, sum
    "#);
    // The frames contribute 8*(1+...+36), the replies 5+7 and the updated upvalue 41.
    assert_eq!(
        values,
        [
            Value::Bool(true),
            Value::Number(41.0),
            Value::Bool(true),
            Value::Number(6.0),
            Value::Bool(true),
            Value::Number(5381.0),
        ]
    );
}

#[test]
fn a_frame_limit_rejects_pairs_before_consuming_its_next_entry() {
    let mut lua = source_lua();
    let take = lua
        .load("local it = ...; for k, v in it do return k, v end", "take one pair")
        .unwrap();
    lua.pin(take);
    let setup = lua.load("return table.pairs({11, 22})", "ordered pairs").unwrap();
    let iterator = lua.call(setup, &[]).unwrap()[0];
    lua.pin(iterator);

    let limits = lua.call_limits();
    lua.set_call_limits(1, limits.1);
    assert_eq!(
        lua.call(take, &[iterator]).unwrap_err().kind,
        kahlua::ErrorKind::StackOverflow
    );
    lua.set_call_limits(limits.0, limits.1);
    assert_eq!(lua.call(take, &[iterator]).unwrap(), [1.0, 11.0].map(Value::Number));
    assert_eq!(lua.call(iterator, &[]).unwrap(), [2.0, 22.0].map(Value::Number));
}

#[test]
fn numeric_temporaries_survive_reuse_across_a_counted_loop() {
    let mut lua = source_lua();
    let chunk = lua
        .load(
            r#"
        local function accumulate(x)
            local saved, total = x + 1, x + 2
            for i = 1, 16 do total = total + i end
            return saved * total
        end
        local x = ...
        local result = accumulate(x)
        return result
    "#,
            "live numeric temporary",
        )
        .unwrap();
    lua.pin(chunk);
    for x in [3.0, -3.0] {
        let mut counts = Vec::new();
        for limit in [None, Some(u64::MAX)] {
            lua.set_instruction_limit(limit);
            let before = lua.instructions();
            let result = lua.call(chunk, &[Value::Number(x)]).unwrap();
            // The loop adds 1 through 16, whose sum is 136.
            assert_eq!(result, [Value::Number((x + 1.0) * (x + 2.0 + 136.0))]);
            counts.push(lua.instructions() - before);
        }
        assert_eq!(counts[0], counts[1]);
    }
}

#[test]
fn field_reads_observe_raw_writes_metatables_and_collection() {
    let values = run(r#"
        local function read(t) return t.flag end
        local t = {flag = 7}
        local first = read(t)
        rawset(t, "flag", false)
        local second = read(t)
        t.flag = nil
        local third = read(t)
        setmetatable(t, {__index = function() return 11 end})
        local fourth = read(t)
        local sum = 0
        for i = 1, 10 do
            t = {flag = i}
            sum = sum + read(t)
            collectgarbage("collect")
        end
        return first, second, third, fourth, sum
    "#);
    assert_eq!(
        values,
        [
            Value::Number(7.0),
            Value::Bool(false),
            Value::Nil,
            Value::Number(11.0),
            Value::Number(55.0)
        ]
    );
}

#[test]
fn a_sequence_iterator_keeps_its_place_when_keys_change() {
    let values = run(r#"
        local t = {10, 20, 30}
        local iter = table.pairs(t)
        local a = iter()
        t[2] = nil
        t[4294967297] = 40
        t[1.25] = 50
        t[2] = 60
        local b = iter()
        local c = iter()
        local d = iter()
        local e = iter()
        return a,b,c,d,e,t[1],t[4294967297],t[1.25]
    "#);
    assert_eq!(
        values,
        [1.0, 3.0, 4294967297.0, 1.25, 2.0, 10.0, 40.0, 50.0].map(Value::Number)
    );
}

#[test]
fn ordinary_tables_and_kahlua_arrays_keep_their_fractional_key_semantics() {
    let values = run(r#"
        local t, a = {7}, table.newarray()
        local function set(table, key, value) table[key] = value end
        set(a, 1.75, 42)
        set(t, 1.75, 42)
        local first, fraction, missing = a[1], a[1.25], t[1.25]
        set(a, 1.25, nil)
        return first, fraction, missing, a[1], #a, t[1], t[1.75]
    "#);
    use Value::{Nil, Number as N};
    assert_eq!(values, [N(42.0), N(42.0), Nil, Nil, N(0.0), N(7.0), N(42.0)]);
}

#[test]
fn deleting_from_a_sequence_at_the_memory_limit_preserves_live_entries() {
    let mut lua = source_lua();
    lua.gc_collect();
    let initial = lua.memory_used();
    let table = lua.create_table().unwrap();
    let pin = lua.pin(Value::Table(table));
    for i in 1..=3 {
        lua.heap_mut()
            .rawset(table, Value::Number(f64::from(i)), Value::Bool(true))
            .unwrap();
    }
    let limit = lua.memory_used();
    lua.set_memory_limit(limit);
    let error = lua
        .heap_mut()
        .rawset(table, Value::Number(1.5), Value::Bool(true))
        .unwrap_err();
    assert_eq!(error.kind, kahlua::ErrorKind::Memory);
    assert_eq!(lua.memory_used(), limit);
    lua.heap_mut().rawset(table, Value::Number(2.0), Value::Nil).unwrap();
    assert!(lua.memory_used() < limit);
    assert_eq!(
        lua.heap().table(table).entries().collect::<Vec<_>>(),
        [
            (Value::Number(1.0), Value::Bool(true)),
            (Value::Number(3.0), Value::Bool(true)),
        ]
    );
    lua.unpin(pin);
    lua.gc_collect();
    assert_eq!(lua.memory_used(), initial);
}

#[test]
fn numeric_tail_and_open_calls_preserve_results_and_instruction_counts() {
    let program = r##"
        local function plus(x) return x + 1 end
        local function through(f,x) return f(x) end
        local function count(f,x) return select("#", f(x)) end
        local function pair(x) return x,x end
        local function suffix(...) return select(2, ...) end
        local a,b = through(plus,7)
        local c,d = through(math.sqrt,25)
        local function fixed(f)
            local v,w = f(2)
            f(9)
            return v,w
        end
        local e,f = fixed(plus)
        local g,h = fixed(pair)
        return a,b,c,d,count(plus,7),count(pair,3),select("#",suffix(1,2,3)),e,f,g,h
    "##;
    let execute = |limited| {
        let mut lua = source_lua();
        let chunk = lua.load(program, "call results").unwrap();
        if limited {
            lua.set_instruction_limit(u64::MAX);
        }
        let start = lua.instructions();
        let values = lua.call(chunk, &[]).unwrap();
        (values, lua.instructions() - start)
    };
    let actual = execute(false);
    assert_eq!(actual, execute(true));
    use Value::{Nil, Number as N};
    assert_eq!(
        actual.0,
        [
            N(8.0),
            Nil,
            N(5.0),
            Nil,
            N(1.0),
            N(2.0),
            N(2.0),
            N(3.0),
            Nil,
            N(2.0),
            N(2.0)
        ]
    );
}

#[test]
fn string_order_uses_java_code_units_in_each_storage_representation() {
    let mut lua = source_lua();
    let compare = lua
        .load("local x,y=...; return tostring(x)==x, x<y, y<=x", "string order")
        .unwrap();
    let pin = lua.pin(compare);
    for (x, y) in [
        (&[0x80][..], &[0xff][..]),
        (&[0xff], &[0x100]),
        (&[0xd800, 0xdc00], &[0xe000]),
        (&[0x100], &[0xff]),
    ] {
        let left = Value::Str(lua.heap_mut().intern_units(x).unwrap());
        let right = Value::Str(lua.heap_mut().intern_units(y).unwrap());
        assert_eq!(
            lua.call(compare, &[left, right]).unwrap(),
            [Value::Bool(true), Value::Bool(x < y), Value::Bool(y <= x)],
        );
    }
    lua.unpin(pin);
}

#[test]
fn collection_traces_the_running_environment_across_nested_resumes() {
    let result = run(r#"
        local function install(n)
            setfenv(0, {token = {n}})
        end
        local function child()
            install(29)
            collectgarbage("collect")
            coroutine.yield(getfenv(0).token[1])
            collectgarbage("collect")
            return getfenv(0).token[1]
        end
        local function parent()
            install(13)
            local co = coroutine.create(child)
            local ok, first = coroutine.resume(co)
            collectgarbage("collect")
            local again, last = coroutine.resume(co)
            return ok, first, getfenv(0).token[1], again, last
        end
        return coroutine.resume(coroutine.create(parent))
    "#);
    use Value::{Bool, Number};
    assert_eq!(
        result,
        [
            Bool(true),
            Bool(true),
            Number(29.0),
            Number(13.0),
            Bool(true),
            Number(29.0)
        ]
    );
}

#[test]
fn fixed_native_results_match_the_interpreter_at_stack_limits() {
    const SCRIPT: &str = r#"
        local function leaf(t)
            local f, state, start = table.ipairs(t, {}, {}, {})
            collectgarbage("collect")
            local live = collectgarbage("count")
            local label = tostring("tag")
            local total = 0
            for i, v in table.ipairs(state) do total = total + i * v end
            local key, first = f(state, start)
            return total, key, first, label == "tag", live
        end
        local function dive(n, t)
            if n == 0 then return leaf(t) end
            local total, key, first, tag, live = dive(n-1, t)
            return total+1, key, first, tag, live
        end
        return dive(3, {2,3})
    "#;
    let execute = |stack, force_interpreter| {
        let mut lua = source_lua();
        let Value::Table(table) = lua.get_global("table") else {
            unreachable!()
        };
        kahlua::stdlib::table::register_raw_ipairs(&mut lua, table).unwrap();
        let chunk = lua.load(SCRIPT, "stack results").unwrap();
        let _pin = lua.pin(chunk);
        lua.gc_collect();
        lua.set_call_limits(100, stack);
        if force_interpreter {
            lua.set_instruction_limit(u64::MAX);
        }
        let start = lua.instructions();
        let result = lua.call(chunk, &[]).map_err(|e| (e.kind, e.message));
        lua.gc_collect();
        (result, lua.instructions() - start, lua.memory_used())
    };
    let mut passed = 0;
    let mut overflowed = 0;
    for stack in 12..=44 {
        let actual = execute(stack, false);
        assert_eq!(actual, execute(stack, true), "stack limit {stack}");
        match actual.0 {
            Ok(values) => {
                assert_eq!(
                    values[..4],
                    [
                        Value::Number(11.0),
                        Value::Number(1.0),
                        Value::Number(2.0),
                        Value::Bool(true)
                    ]
                );
                passed += 1;
            }
            Err((kind, _)) => {
                assert_eq!(kind, kahlua::ErrorKind::StackOverflow);
                overflowed += 1;
            }
        }
    }
    assert!(passed > 0 && overflowed > 0);
}

#[test]
fn fixed_lua_returns_match_general_delivery_and_release_the_same_storage() {
    let exercise = |force_general| {
        let mut lua = source_lua();
        let chunk = lua
            .load(
                r#"
            local function three(x) return x, x+1, x+2 end
            local function zero() end
            local function hold(x) return function() return x end, x end
            local a,b,c,d = three(10)
            local first = three(90)
            local y,z = zero()
            three(100)
            local f, saved = hold(32)
            collectgarbage("collect")
            return a,b,c,d,first,y,z,saved,f()
        "#,
                "fixed returns",
            )
            .unwrap();
        let _pin = lua.pin(chunk);
        if force_general {
            lua.set_memory_limit(usize::MAX);
        }
        let start = lua.instructions();
        let result = lua.call(chunk, &[]).unwrap();
        lua.gc_collect();
        (result, lua.instructions() - start, lua.memory_used())
    };
    let actual = exercise(false);
    assert_eq!(actual, exercise(true));
    use Value::{Nil, Number as N};
    assert_eq!(
        actual.0,
        [N(10.0), N(11.0), N(12.0), Nil, N(90.0), Nil, Nil, N(32.0), N(32.0)]
    );
}

#[test]
fn dispatch_guard_exits_preserve_varargs_results_and_the_original_instruction_count() {
    let source = r#"
        local function apply(t, k, add, ...)
            local x = t[k] + 1
            local y = x * 2
            return y + add, x, ...
        end
        local function relay(depth, ...)
            if depth == 0 then return apply(...) end
            return relay(depth - 1, ...)
        end
        local a, t = {2, 5}, {v = 4}
        local a1, a2, a3 = relay(3, t, "v", 1, 9)
        local b1, b2 = relay(1, a, 2, 3)
        a[1] = nil
        a[1] = 7
        local c1 = relay(2, a, 1, setmetatable({}, {__add = function(x) return x - 1 end}))
        t.v = nil
        setmetatable(t, {__index = function() return 12 end})
        local d1, d2, d3 = relay(0, t, "v", -1, 42)
        return a1, a2, a3, b1, b2, c1, d1, d2, d3
    "#;
    for packed in [false, true] {
        let mut lua = source_lua();
        if packed {
            lua.set_memory_limit(usize::MAX);
        }
        let chunk = lua.load(source, "frame guards").unwrap();
        let start = lua.instructions();
        let values = lua.call(chunk, &[]).unwrap();
        assert_eq!(values, [11., 5., 9., 15., 6., 15., 25., 13., 42.].map(Value::Number));
        // The d99ee9f interpreter fetches 142 words on this path.
        assert_eq!(lua.instructions() - start, 142);
    }
}

#[test]
fn dispatch_reads_a_growing_sequence_and_its_promoted_table() {
    let values = run(r#"
        local function grow(a, k)
            local first = a[k]
            for n = 2, 130 do a[n] = n end
            local again = a[k]
            a[k] = 7
            local changed = a[k]
            a.label = "promoted"
            return first, again, changed, a[k+1], a.label == "promoted"
        end
        return grow({19}, 1)
    "#);
    use Value::{Bool, Number as N};
    assert_eq!(values, [N(19.), N(19.), N(7.), N(2.), Bool(true)]);
}

#[test]
fn threaded_reads_observe_own_writes_and_metatable_changes() {
    let mut lua = source_lua();
    lua.set_dialect(kahlua::Dialect {
        metatable_reads: true,
        ..lua.dialect()
    });
    let source = r#"
        local function read(t) return t.x end
        local t = {}
        local missing = read(t)
        local index = {x = 2}
        local sink = {}
        setmetatable(t, {x = 3, __index = index})
        local inherited = read(t)
        t.x = 4
        local assigned = read(t)
        rawset(t, "x", 5)
        local raw = read(t)
        t.x = nil
        local removed = read(t)
        setmetatable(t, {__index = index, __newindex = sink})
        local indexed = read(t)
        local sink_missing = read(sink)
        t.x = 6
        local redirected = read(sink)
        collectgarbage("collect")
        local collected = read(t)
        return missing, inherited, assigned, raw, removed, indexed,
            sink_missing, redirected, collected
    "#;
    let chunk = lua.load(source, "field writes").unwrap();
    let values = lua.call(chunk, &[]).unwrap();
    use Value::{Nil, Number as N};
    assert_eq!(values, [Nil, N(3.), N(4.), N(5.), N(3.), N(2.), Nil, N(6.), N(2.)]);
}
