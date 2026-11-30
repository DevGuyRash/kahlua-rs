//! The two static checks a lab runs instead of `luac5.1 -p` and LuaJIT's `GGET` listing.
//!
//! Every expectation here is worked out by hand from the chunk: the position Kahlua's `LexState` reports, and
//! the `GETGLOBAL` and `SETGLOBAL` a Lua 5.1 compiler must emit for each name.

use kahlua_compiler::{Globals, check_syntax, compile, globals};

fn names(chunk: &str) -> (Vec<String>, Vec<String>) {
    let proto = compile(chunk, "@probe").unwrap_or_else(|error| panic!("{chunk}: {error}"));
    let Globals { reads, writes } = globals(&proto);
    (reads.into_iter().collect(), writes.into_iter().collect())
}

#[test]
fn a_chunk_that_compiles_passes_the_syntax_check() {
    for source in [
        "",
        "return 1",
        "local a = 1 return a",
        "for i = 1, 10 do print(i) end",
        "local function f(...) return select('#', ...) end return f(1, 2)",
    ] {
        assert_eq!(check_syntax(source, "@probe"), Ok(()), "{source}");
    }
}

#[test]
fn a_chunk_that_does_not_compile_carries_its_message_chunk_and_line() {
    let error = check_syntax("return +", "@probe").expect_err("`+` is not an expression");
    // LexState.lexerror: "<chunk>:<line>: <message> near `<token>`".
    assert_eq!(error.message(), "@probe:1: unexpected symbol near `+`");
    assert_eq!(error.chunk(), Some("@probe"));
    assert_eq!(error.line(), Some(1));

    // The line is the one the lexer was on, which is the third here.
    let error = check_syntax("local a = 1\nlocal b = 2\nreturn a +\n", "@probe").expect_err("the expression ends");
    assert_eq!(error.message(), "@probe:4: unexpected symbol near `<eof>`");
    assert_eq!(error.line(), Some(4));

    // An unclosed block names the line that opened it, and sits on the line the lexer reached.
    // The wording is Java's own, recorded in tests/oracle/bad-do_other_line.txt.
    let error = check_syntax("if true then\nreturn 1\n", "@probe").expect_err("the if is never closed");
    assert_eq!(
        error.message(),
        "@probe:3: 'end' expected (to close 'if' at line 1) near `<eof>`"
    );
    assert_eq!(error.chunk(), Some("@probe"));
    assert_eq!(error.line(), Some(3));
}

/// A malformed binary chunk has no line of source to be on.
#[test]
fn a_failure_with_no_place_in_a_source_has_no_position() {
    let error = kahlua_compiler::load_binary(b"not a chunk", "@probe").expect_err("not a binary chunk");
    assert!(error.message().starts_with("Could not load bytecode:"), "{error}");
    assert_eq!(error.chunk(), None);
    assert_eq!(error.line(), None);
}

#[test]
fn globals_are_the_names_getglobal_and_setglobal_carry() {
    // GETGLOBAL z; SETGLOBAL y; SETGLOBAL f; in f: GETGLOBAL q, SETGLOBAL w; GETGLOBAL print, GETGLOBAL y.
    let (reads, writes) = names(
        "local x = 1
         y = x + z
         function f() w = q end
         print(y)",
    );
    assert_eq!(reads, ["print", "q", "y", "z"]);
    assert_eq!(writes, ["f", "w", "y"]);
}

#[test]
fn locals_and_upvalues_are_not_globals() {
    let (reads, writes) = names(
        "local held = 1
         local function inner() held = held + 1 return held end
         local t = { 1, 2 }
         t[1] = t[2]
         return inner()",
    );
    assert!(reads.is_empty(), "{reads:?}");
    assert!(writes.is_empty(), "{writes:?}");
}

#[test]
fn a_method_call_reads_the_name_before_the_colon_only() {
    // GETGLOBAL string; SELF (the method name is a constant, not a global).
    let (reads, writes) = names("return string.format('%d', 1), ('x'):upper()");
    assert_eq!(reads, ["string"]);
    assert!(writes.is_empty(), "{writes:?}");
}

#[test]
fn every_nested_function_is_searched() {
    let (reads, writes) = names(
        "local function one()
             return function()
                 return function() deep = deepest end
             end
         end
         return one",
    );
    assert_eq!(reads, ["deepest"]);
    assert_eq!(writes, ["deep"]);
}
