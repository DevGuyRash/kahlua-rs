//! Interpreter loop speed on two hand-assembled loops. Run with `cargo bench -p kahlua`.
//!
//! The instructions each iteration costs are not assumed: they are measured with the instruction
//! limit, which the interpreter decrements once per Lua instruction, and checked against a straight
//! line in the iteration count so a miscounted body cannot hide. The limit is only observed at
//! backward jumps and calls, so the fixed term of that line is approximate; the slope, which is all
//! that matters at a million iterations, is exact.
//!
//! The machine is shared and the build runs at the lowest priority, so each loop is timed several
//! times and the spread is printed next to the fastest run. Compare fastest with fastest.

use std::time::{Duration, Instant};

use kahlua::{Lua, Proto, Value};
use kahlua_compiler::{Constant, opcode::*};

fn proto(code: Vec<u32>, constants: Vec<Constant>, registers: u8) -> Proto {
    Proto {
        name: Default::default(),
        source: "bench".into(),
        line_defined: 0,
        last_line_defined: 0,
        num_upvalues: 0,
        num_params: 0,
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

/// `local s = 0; for i = 1, n do s = s + i end; return s`
///
/// Body per iteration: `OP_ADD`, `OP_FORLOOP`.
fn numeric(n: f64) -> Proto {
    proto(
        vec![
            abx(OP_LOADK, 0, 0), // s = 0
            abx(OP_LOADK, 1, 1), // loop index = 1
            abx(OP_LOADK, 2, 2), // limit = n
            abx(OP_LOADK, 3, 1), // step = 1
            asbx(OP_FORPREP, 1, 1),
            abc(OP_ADD, 0, 0, 4),
            asbx(OP_FORLOOP, 1, -2),
            abc(OP_RETURN, 0, 2, 0),
        ],
        vec![Constant::Number(0.0), Constant::Number(1.0), Constant::Number(n)],
        5,
    )
}

/// A table-heavy loop: a raw store, a raw hit, a miss resolved through an `__index` table, and a
/// global read, each iteration.
///
/// Body per iteration: `OP_SETTABLE`, `OP_GETTABLE`, `OP_GETGLOBAL`, `OP_GETTABLE`, `OP_ADD`,
/// `OP_FORLOOP`.
fn tables(n: f64) -> Proto {
    proto(
        vec![
            abx(OP_LOADK, 0, 0), // s = 0
            abc(OP_NEWTABLE, 5, 0, 0),
            abx(OP_LOADK, 1, 1), // loop index = 1
            abx(OP_LOADK, 2, 2), // limit = n
            abx(OP_LOADK, 3, 1), // step = 1
            asbx(OP_FORPREP, 1, 5),
            abc(OP_SETTABLE, 5, BITRK + 3, 4), // t.key = i
            abc(OP_GETTABLE, 6, 5, BITRK + 3), // raw hit
            abx(OP_GETGLOBAL, 7, 4),           // object with an __index metatable
            abc(OP_GETTABLE, 7, 7, BITRK + 5), // miss, resolved through __index
            abc(OP_ADD, 0, 0, 6),
            asbx(OP_FORLOOP, 1, -6),
            abc(OP_RETURN, 0, 2, 0),
        ],
        vec![
            Constant::Number(0.0),
            Constant::Number(1.0),
            Constant::Number(n),
            text("key"),
            text("object"),
            text("field"),
        ],
        8,
    )
}

fn set_up_tables(lua: &mut Lua) {
    let object = lua.heap_mut().new_table().unwrap();
    let base = lua.heap_mut().new_table().unwrap();
    let meta = lua.heap_mut().new_table().unwrap();
    let index = Value::Str(lua.heap_mut().intern("__index").unwrap());
    let field = Value::Str(lua.heap_mut().intern("field").unwrap());
    lua.heap_mut().rawset(meta, index, Value::Table(base)).unwrap();
    lua.heap_mut().rawset(base, field, Value::Number(1.0)).unwrap();
    lua.heap_mut().set_metatable(object, Some(meta));
    lua.set_global("object", Value::Table(object)).unwrap();
}

/// The smallest instruction limit the chunk completes under: its exact instruction count.
fn instruction_count(build: &dyn Fn(f64) -> Proto, iterations: u32) -> u64 {
    let mut low = 1;
    let mut high = 4096;
    while low < high {
        let middle = low + (high - low) / 2;
        let mut lua = Lua::new_bare();
        set_up_tables(&mut lua);
        let f = lua.load_proto(build(f64::from(iterations)), "bench").unwrap();
        lua.pin(f);
        lua.set_instruction_limit(middle);
        if lua.call(f, &[]).is_ok() {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

/// `count(iterations) = fixed + per_iteration * iterations`, solved from two runs and checked on a third.
fn instruction_formula(build: &dyn Fn(f64) -> Proto) -> (u64, u64) {
    let (at10, at20, at30) = (
        instruction_count(build, 10),
        instruction_count(build, 20),
        instruction_count(build, 30),
    );
    let per_iteration = (at20 - at10) / 10;
    let fixed = at10 - per_iteration * 10;
    assert_eq!(
        fixed + per_iteration * 30,
        at30,
        "instruction count is not linear in the iteration count"
    );
    (fixed, per_iteration)
}

fn time(build: &dyn Fn(f64) -> Proto, iterations: u32, expected: f64) -> Duration {
    let mut lua = Lua::new_bare();
    set_up_tables(&mut lua);
    let f = lua.load_proto(build(f64::from(iterations)), "bench").unwrap();
    lua.pin(f);
    let start = Instant::now();
    let out = lua.call(f, &[]).unwrap();
    let elapsed = start.elapsed();
    // Check the answer, so a loop that quietly stopped doing the work cannot look fast.
    assert_eq!(out[0], Value::Number(expected), "wrong sum");
    elapsed
}

const RUNS: usize = 7;

fn report(name: &str, build: &dyn Fn(f64) -> Proto, iterations: u32, expected: f64) {
    let (fixed, per_iteration) = instruction_formula(build);
    let instructions = fixed + per_iteration * u64::from(iterations);
    let mut times: Vec<Duration> = (0..RUNS).map(|_| time(build, iterations, expected)).collect();
    times.sort_unstable();
    let best = times[0].as_secs_f64();
    println!(
        "{name}: {iterations} iterations, {per_iteration} instructions each, {instructions} total\n  \
         fastest {:.1} ms = {:.2} ns/instruction = {:.1} M instructions/s \
         (median {:.1} ms, slowest {:.1} ms of {RUNS})",
        best * 1e3,
        best * 1e9 / instructions as f64,
        instructions as f64 / best / 1e6,
        times[RUNS / 2].as_secs_f64() * 1e3,
        times[RUNS - 1].as_secs_f64() * 1e3,
    );
}

fn main() {
    // Both loops sum 1..=n, so the answer is n(n+1)/2.
    let sum = |n: f64| n * (n + 1.0) / 2.0;
    report("numeric", &numeric, 2_000_000, sum(2e6));
    report("tables", &tables, 1_000_000, sum(1e6));
}
