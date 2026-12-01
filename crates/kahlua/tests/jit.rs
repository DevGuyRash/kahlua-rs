//! The JIT tier against the interpreter: every program here runs with the tier off, hot and eager,
//! and must print the same lines, end with the same error, count the same instructions and leave the
//! same memory in use (`docs/jit.md`, "What stays exact"). A few results are also checked against
//! values worked out by hand.

use std::sync::{Arc, Mutex, atomic::Ordering};

use kahlua::{Jit, Lua};

#[derive(Debug, PartialEq)]
struct Run {
    output: Vec<String>,
    error: Option<String>,
    traceback: Option<String>,
    instructions: u64,
    memory: usize,
}

fn run_with(mode: Jit, source: &str, setup: impl FnOnce(&mut Lua)) -> Run {
    let mut lua = Lua::new();
    lua.set_jit(mode);
    lua.gc_stress(std::env::var_os("KAHLUA_GC_STRESS").is_some());
    let lines = Arc::new(Mutex::new(Vec::new()));
    let sink = lines.clone();
    lua.set_output(Box::new(move |line| sink.lock().unwrap().push(line.to_owned())));
    setup(&mut lua);
    let failure = lua.load(source, "jit").and_then(|chunk| lua.call(chunk, &[])).err();
    let output = lines.lock().unwrap().clone();
    Run {
        output,
        error: failure.as_ref().map(|error| format!("{:?}: {error}", error.kind)),
        traceback: failure.map(|error| error.traceback),
        instructions: lua.instructions(),
        memory: lua.memory_used(),
    }
}

/// Runs `source` in every mode, requires the runs to agree, and answers the interpreter's.
fn agree_with(source: &str, setup: impl Fn(&mut Lua)) -> Run {
    let reference = run_with(Jit::Off, source, &setup);
    for mode in [Jit::Hot, Jit::Eager] {
        let run = run_with(mode, source, &setup);
        assert_eq!(run, reference, "{mode:?} differs from the interpreter on:\n{source}");
    }
    reference
}

fn agree(source: &str) -> Run {
    agree_with(source, |_| {})
}

/// Long enough that the hot threshold is crossed inside the loop.
const ROUNDS: &str = "2000";

#[test]
fn arithmetic() {
    let run = agree(&format!(
        r#"
        local s, p, q = 0, 1, 0
        for i = 1, {ROUNDS} do
            s = s + i * 2 - i / 4
            p = (p * 1.0001) % 7
            q = q + (-i) % 3 + i ^ 0.5
        end
        print(s, p, q)
        print(5.5 % 2, -5 % 3, 5 % -3, 7 % 0, -7 % 0, 0 % 0)
        print(2 ^ 10, 1 ^ (1/0), (-8) ^ (1/3), 0 ^ 0)
        local z = 0
        print(-z, -(-z), -(1/0), -(0/0) ~= -(0/0))
        print(1e300 * 1e10 % 3, 2^31 % 3, 2^40 % 7)
        "#
    ));
    // By hand: Kahlua's `x - (int)(x / y) * y`, NaN for a zero divisor, `Math.pow`.
    assert_eq!(run.output[1], "1.5\t-2\t2\tnan\tnan\tnan");
    assert_eq!(run.output[2], "1024\tnan\tnan\t1");
}

#[test]
fn comparisons() {
    agree(&format!(
        r#"
        local n, s, t, nan = 0, "a", {{}}, 0/0
        local counts = {{0, 0, 0, 0, 0, 0, 0, 0}}
        for i = 1, {ROUNDS} do
            local x = i % 5
            if x < 2 then counts[1] = counts[1] + 1 end
            if x <= 2 then counts[2] = counts[2] + 1 end
            if x == 3 then counts[3] = counts[3] + 1 end
            if x ~= nil then counts[4] = counts[4] + 1 end
            if nil == nil then counts[5] = counts[5] + 1 end
            if s == "a" and s ~= "b" then counts[6] = counts[6] + 1 end
            if nan ~= nan and not (nan < nan) and not (nan <= nan) then counts[7] = counts[7] + 1 end
            if t == t and t ~= {{}} and "a" < "b" and true == true and false ~= true then counts[8] = counts[8] + 1 end
        end
        print(unpack(counts))
        print(1 == "1", "10" < "9", pcall(function() return 1 < "2" end))
        "#
    ));
}

#[test]
fn numeric_for() {
    agree(&format!(
        r#"
        local out = {{}}
        for i = 1, {ROUNDS} do out[#out + 1] = i end
        for i = 10, 1, -0.5 do out[#out + 1] = i end
        for i = 0, 1, 0.1 do out[#out + 1] = i end
        for i = 1, 0/0 do out[#out + 1] = i end
        for i = 1, 3, 0/0 do out[#out + 1] = i end
        for i = 1, 1/0 do if i > 5 then break end out[#out + 1] = i end
        local s = 0
        for i = 1, #out do s = s + out[i] end
        print(#out, s)
        local sum = 0
        for outer = 1, 50 do
            for inner = outer, 1, -1 do sum = sum + inner end
        end
        print(sum)
        "#
    ));
}

#[test]
fn for_errors() {
    for source in [
        "for i = 1, 3 do end for i = 'x', 2 do end",
        "for i = 1, 3 do end for i = 1, 'x' do end",
        "for i = 1, 3 do end for i = 1, 2, nil do end",
        "local t = {} for i = 1, 2000 do t[i] = i end for i = 1, t do end",
    ] {
        let run = agree(source);
        assert!(run.error.is_some(), "{source}");
    }
}

#[test]
fn tables_and_globals() {
    agree(&format!(
        r#"
        local t = {{x = 1, y = 2, [1] = 10, [2] = 20}}
        g = 0
        for i = 1, {ROUNDS} do
            t.x = t.x + t.y
            t[1] = t[1] + t[2]
            t[i] = t[i] or i
            g = g + 1
            local k = (i % 2 == 0) and "x" or "y"
            t[k] = t[k] + 1
        end
        print(t.x, t.y, t[1], t[2], #t, g)
        local proxy = setmetatable({{}}, {{__index = function(_, k) return k .. "!" end, __newindex = function(t, k, v) rawset(t, k, v * 2) end}})
        local seen = {{}}
        for i = 1, {ROUNDS} do
            seen[#seen + 1] = proxy.a
            proxy[i] = i
        end
        print(#seen, seen[1], proxy[10], rawget(proxy, 10))
        local object = {{n = 0}}
        function object:add(k) self.n = self.n + k return self end
        for i = 1, {ROUNDS} do object:add(i) end
        print(object.n, #"hello", #{{1, 2, 3}})
        print(pcall(function() return #5 end))
        print(pcall(function() local u = nil; return u.x end))
        "#
    ));
}

#[test]
fn upvalues_and_closures() {
    agree(&format!(
        r#"
        local function counter()
            local n = 0
            return function() n = n + 1 return n end
        end
        local c = counter()
        local fs = {{}}
        for i = 1, {ROUNDS} do
            c()
            local captured = i
            fs[i] = function() return captured + c() end
        end
        local s = 0
        for i = 1, {ROUNDS} do s = s + fs[i]() end
        print(c(), s)
        local a, b = 1, 2
        local function f() for i = 1, {ROUNDS} do a = a + b end return a end
        print(f(), a)
        "#
    ));
}

#[test]
fn logic() {
    agree(&format!(
        r#"
        local counts = {{0, 0, 0, 0}}
        for i = 1, {ROUNDS} do
            local x = (i % 3 == 0) and i or nil
            local y = x or false
            local z = not x
            local a, b, c
            local w = (i > 10)
            if x then counts[1] = counts[1] + 1 end
            if not y then counts[2] = counts[2] + 1 end
            if z and w then counts[3] = counts[3] + 1 end
            if a == nil and b == nil and c == nil then counts[4] = counts[4] + 1 end
        end
        print(unpack(counts))
        "#
    ));
}

#[test]
fn calls_strings_and_errors() {
    agree(&format!(
        r#"
        local function fib(n) if n < 2 then return n end return fib(n - 1) + fib(n - 2) end
        print(fib(20))
        local parts = {{}}
        for i = 1, {ROUNDS} do
            local ok, err = pcall(error, "e" .. i)
            if i % 500 == 0 then parts[#parts + 1] = tostring(ok) .. ":" .. err end
        end
        print(table.concat(parts, ","))
        local s = ""
        for i = 1, 300 do s = s .. string.char(65 + i % 26) end
        print(#s, s:sub(1, 30))
        local function boom(n) local x = n * 2 if n == 1500 then error({{code = x}}) end return x end
        local ok, e = pcall(function() local t = 0 for i = 1, {ROUNDS} do t = t + boom(i) end return t end)
        print(ok, type(e), e.code)
        for i = 1, {ROUNDS} do local x = i + 1 end
        error("done " .. 1 + 1)
        "#
    ));
}

#[test]
fn coroutines() {
    agree(&format!(
        r#"
        local co = coroutine.create(function(a)
            local s = a
            for i = 1, {ROUNDS} do
                s = s + i
                if i % 100 == 0 then s = s + coroutine.yield(s) end
            end
            return s
        end)
        local total, ok, v = 0, true, 1
        while coroutine.status(co) ~= "dead" do
            ok, v = coroutine.resume(co, v)
            total = total + v
        end
        print(ok, v, total)
        local gen = coroutine.wrap(function() for i = 1, {ROUNDS} do coroutine.yield(i) end end)
        local s = 0
        for i = 1, {ROUNDS} do s = s + gen() end
        print(s)
        "#
    ));
}

#[test]
fn garbage() {
    agree(&format!(
        r#"
        local keep = {{}}
        for i = 1, {ROUNDS} * 20 do
            local t = {{i, i + 1, name = "n" .. (i % 50)}}
            if i % 1000 == 0 then keep[#keep + 1] = t end
        end
        collectgarbage()
        print(#keep, keep[1][1], collectgarbage("count") > 0)
        "#
    ));
}

#[test]
fn interrupt() {
    let source = "local s = 0 for i = 1, 1e12 do s = s + i end print(s)";
    let run = agree_with(source, |lua| lua.interrupt_handle().store(true, Ordering::Relaxed));
    assert_eq!(run.error.as_deref(), Some("Interrupt: interrupted"));
    // Raised from inside a loop already running in compiled code.
    let mut lua = Lua::new();
    lua.set_jit(Jit::Eager);
    let handle = lua.interrupt_handle();
    let setter = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        handle.store(true, Ordering::Relaxed);
    });
    let error = lua
        .load("local s = 0 while true do s = s + 1 end", "spin")
        .and_then(|chunk| lua.call(chunk, &[]))
        .unwrap_err();
    setter.join().unwrap();
    assert_eq!(error.kind, kahlua::ErrorKind::Interrupt);
}

#[test]
fn instruction_limit() {
    for limit in [1, 50, 1000, 54_321] {
        let run = agree_with("local s = 0 for i = 1, 1e6 do s = s + i end", |lua| {
            lua.set_instruction_limit(limit)
        });
        let error = run.error.unwrap();
        assert!(
            error.starts_with("InstructionLimit: instruction limit exceeded"),
            "{error}"
        );
    }
}
