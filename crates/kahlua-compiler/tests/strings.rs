//! String literals, escapes, long strings and comments.
//!
//! Kahlua's lexer collects a token's text in a `byte[]`, truncating each character it reads to its low eight bits,
//! and decodes the buffer as UTF-8 at the end. This port collects UTF-16 code units and keeps them, which is the
//! one place the lexer deliberately departs from Kahlua; `docs/architecture.md` asks for it, and the crate's
//! report lists what it changes. The tests below pin both what is kept and what is now different.

use kahlua_compiler::{Constant, compile, compile_units};

/// The code units of the first string constant of `return <expr>`.
fn units(expr: &str) -> Vec<u16> {
    let p = compile(&format!("return {expr}"), "@t").unwrap_or_else(|e| panic!("{expr}: {e}"));
    match p.constants.first() {
        Some(Constant::String(s)) => s.to_vec(),
        other => panic!("{expr} gave {other:?}"),
    }
}

fn text(expr: &str) -> String {
    String::from_utf16(&units(expr)).expect("valid UTF-16")
}

#[test]
fn every_escape_sequence_has_the_value_lua_gives_it() {
    assert_eq!(units(r#""\a\b\f\n\r\t\v""#), vec![7, 8, 12, 10, 13, 9, 11]);
    assert_eq!(units(r#""\\\"\'""#), vec![92, 34, 39]);
    // An escape Lua does not name keeps the character itself, as `if (!isdigit(current)) save_and_next()` does.
    assert_eq!(units(r#""\?\e\z""#), vec![b'?' as u16, b'e' as u16, b'z' as u16]);
}

#[test]
fn a_numeric_escape_takes_at_most_three_digits() {
    assert_eq!(units(r#""\65""#), vec![65]);
    assert_eq!(units(r#""\065""#), vec![65]);
    assert_eq!(units(r#""\9""#), vec![9]);
    assert_eq!(units(r#""\99""#), vec![99]);
    // Three digits and then a fourth character, which is no longer part of the escape.
    assert_eq!(units(r#""\0650""#), vec![65, b'0' as u16]);
    assert_eq!(units(r#""\0""#), vec![0]);
    assert_eq!(units(r#""a\0b""#), vec![b'a' as u16, 0, b'b' as u16]);
    assert_eq!(units(r#""\255""#), vec![255]);
    // 255 is UCHAR_MAX, and one more is refused.
    assert_eq!(
        compile(r#"return "\256""#, "@t").map(|_| ()).unwrap_err().message(),
        "@t:1: escape sequence too large near `\"`"
    );
}

/// This is the deliberate difference. Kahlua writes the escape's value into a byte and decodes the buffer as
/// UTF-8, so `"\200"` is one malformed byte and comes out as U+FFFD; here it is the code unit 200, which is what
/// `string.char(200)` gives and what Lua 5.1's own byte string holds.
#[test]
fn an_escape_above_127_is_the_code_unit_and_not_a_replacement_character() {
    assert_eq!(units(r#""\200""#), vec![200]);
    assert_eq!(units(r#""\128\255""#), vec![128, 255]);
    assert_ne!(units(r#""\200""#), vec![0xfffd]);
}

/// The same difference the other way round: a non-ASCII character in a literal keeps its own code unit, where
/// Kahlua on a JVM whose default charset is UTF-8 truncates it to a byte and reads back U+FFFD.
#[test]
fn a_non_ascii_character_in_a_literal_keeps_its_code_unit() {
    assert_eq!(units("\"ö\""), vec![0x00f6]);
    assert_eq!(units("\"Hellö wörld\"").len(), 11);
    assert_eq!(text("\"Hellö wörld\""), "Hellö wörld");
    // A character outside the basic plane is the surrogate pair a Java String holds, so it counts as two.
    assert_eq!(units("\"\u{1f600}\""), vec![0xd83d, 0xde00]);
    assert_eq!(text("\"\u{1f600}\""), "\u{1f600}");
}

#[test]
fn a_source_held_as_code_units_compiles_the_same_way() {
    // compile_units is what loadstring needs: a Lua string is a sequence of code units and need not be text.
    let source: Vec<u16> = "return \"a\"".encode_utf16().collect();
    assert_eq!(
        compile_units(&source, "@t").expect("compiles"),
        compile("return \"a\"", "@t").expect("compiles")
    );
    // An unpaired surrogate in a literal survives as itself.
    let mut source: Vec<u16> = "return \"".encode_utf16().collect();
    source.push(0xd800);
    source.extend("\"".encode_utf16());
    let p = compile_units(&source, "@t").expect("compiles");
    assert_eq!(p.constants, vec![Constant::String(vec![0xd800].into())]);
}

#[test]
fn a_backslash_before_a_line_break_puts_a_newline_in_the_string() {
    let p = compile("local s = \"a\\\nb\"\nreturn 1", "@t").expect("compiles");
    assert_eq!(
        p.constants[0],
        Constant::String(vec![b'a' as u16, 10, b'b' as u16].into())
    );
    // The literal ends on line 2, so the statement after it is on line 3.
    assert_eq!(p.lines.last(), Some(&3));
    // A carriage return works the same way and counts as one line.
    let p = compile("return \"a\\\r\nb\"", "@t").expect("compiles");
    assert_eq!(
        p.constants[0],
        Constant::String(vec![b'a' as u16, 10, b'b' as u16].into())
    );
}

#[test]
fn a_long_string_keeps_everything_but_its_first_newline() {
    assert_eq!(text("[[abc]]"), "abc");
    assert_eq!(text("[[]]"), "");
    assert_eq!(text("[==[abc]==]"), "abc");
    assert_eq!(text("[==[]==]"), "");
    // A newline right after the opening bracket is skipped; later ones are kept, and \r\n becomes \n.
    assert_eq!(text("[[\nabc]]"), "abc");
    assert_eq!(text("[[\r\nabc]]"), "abc");
    assert_eq!(text("[[a\r\nb\rc\nd]]"), "a\nb\nc\nd");
    // A closing bracket of another level is just text.
    assert_eq!(text("[==[a]]b]==]"), "a]]b");
    assert_eq!(text("[[a]=]b]]"), "a]=]b");
    // Kahlua counts a nested opening bracket but never reads the count, so the first `]]` closes the string.
    // Lua 5.1 built with LUA_COMPAT_LSTR refuses the chunk instead.
    assert_eq!(text("[[a [[ b ]]"), "a [[ b ");
}

#[test]
fn a_comment_runs_to_the_end_of_its_line_or_its_bracket() {
    let compiles = |source: &str| compile(source, "@t").map(|p| p.lines.len());
    assert_eq!(compiles("-- a comment"), Ok(1));
    assert_eq!(compiles("-- a comment\nreturn 1"), Ok(3));
    assert_eq!(compiles("--[[ a long\ncomment ]] return 1"), Ok(3));
    assert_eq!(compiles("--[==[ a deeper ]==] return 1"), Ok(3));
    // `--[` that is not a long bracket is a short comment.
    assert_eq!(compiles("--[ not long\nreturn 1"), Ok(3));
    assert_eq!(compiles("--[=== not long\nreturn 1"), Ok(3));
    // A long comment counts the lines it covers.
    let p = compile("--[[\n\n\n]]\nreturn 1", "@t").expect("compiles");
    assert_eq!(p.lines, vec![5, 5, 5]);
}

#[test]
fn a_shebang_line_is_skipped() {
    let p = compile("#!/usr/bin/lua\nreturn 1", "@t").expect("compiles");
    assert_eq!(p.lines, vec![2, 2, 2]);
    // Only at the very start: a `#` anywhere else is the length operator.
    assert!(compile("return #\"abc\"", "@t").is_ok());
    assert!(compile("\n#!/usr/bin/lua", "@t").is_err());
}

#[test]
fn two_equal_literals_share_one_constant() {
    let p = compile("return \"a\", \"a\", \"b\"", "@t").expect("compiles");
    assert_eq!(p.constants.len(), 2);
    // A string and a number that print the same are different constants.
    let p = compile("return \"1\", 1", "@t").expect("compiles");
    assert_eq!(p.constants.len(), 2);
}
