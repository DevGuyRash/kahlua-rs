//! Source text through the compiler and the interpreter together.

use kahlua::{Lua, Value};

fn run(source: &str) -> Vec<Value> {
    let mut lua = Lua::new_bare();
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
    let mut lua = Lua::new_bare();
    let error = lua.load("x = = 1", "bad").unwrap_err();
    assert!(error.to_string().contains("bad"), "{error}");
}
