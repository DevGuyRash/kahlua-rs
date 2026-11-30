//! String literals, escapes, long strings and comments.
//!
//! Kahlua's lexer collects a token's text in a `byte[]`, cutting each character it reads to its low eight bits,
//! and builds the string from those bytes as UTF-8 at the end (`LexState.save`, `LexState.newstring`). So an
//! escape is a byte and not a code unit: `"\195\169"` is the one character U+00E9, `"\255"` is the replacement
//! character, and a literal's own non-ASCII characters do not survive. This port does the same, and the tests
//! below pin it against what a real Kahlua produces (`tests/oracle`, `tests/parity/expected`).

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
    // The buffer holds the byte 255, which is not UTF-8, so the string holds the replacement character.
    assert_eq!(units(r#""\255""#), vec![0xfffd]);
    // 255 is UCHAR_MAX, and one more is refused.
    assert_eq!(
        compile(r#"return "\256""#, "@t").map(|_| ()).unwrap_err().message(),
        "@t:1: escape sequence too large near `\"`"
    );
}

/// An escape above 127 is a byte of the literal's UTF-8, not a code unit: alone it is malformed and becomes
/// U+FFFD, and in a well-formed sequence the escapes together are one character. `tests/parity/expected` has
/// upstream Kahlua2's own `#"\195\169"` of 1 and `string.byte` of 233.
#[test]
fn an_escape_above_127_is_a_byte_of_the_literals_utf8() {
    assert_eq!(units(r#""\200""#), vec![0xfffd]);
    assert_eq!(units(r#""\128\255""#), vec![0xfffd, 0xfffd]);
    // Two bytes that spell U+00E9, three that spell U+20AC, four that spell U+1F986.
    assert_eq!(units(r#""\195\169""#), vec![0x00e9]);
    assert_eq!(units(r#""\226\130\172""#), vec![0x20ac]);
    assert_eq!(units(r#""\240\159\166\134""#), vec![0xd83e, 0xdd86]);
    // A well-formed sequence standing for a surrogate is one replacement character, as Java's decoder has it.
    assert_eq!(units(r#""\237\160\128""#), vec![0xfffd]);
}

/// A non-ASCII character written into a literal is cut to its low byte before the buffer is decoded, so it does
/// not survive. Kahlua's own test suite is written that way round too: `tests/upstream/utf8.lua` compares such a
/// literal with itself, and `tests/oracle/up-utf8.txt` is Kahlua's own prototype for it.
#[test]
fn a_non_ascii_character_in_a_literal_does_not_survive() {
    // U+00F6 leaves the byte 0xf6 in the buffer, which is not UTF-8 on its own.
    assert_eq!(units("\"ö\""), vec![0xfffd]);
    assert_eq!(units("\"Hellö wörld\""), {
        let mut want: Vec<u16> = "Hell".encode_utf16().collect();
        want.push(0xfffd);
        want.extend(" w".encode_utf16());
        want.push(0xfffd);
        want.extend("rld".encode_utf16());
        want
    });
    // A character outside the basic plane is a surrogate pair in the source, and the low byte of each is kept:
    // U+1F600 is D83D DE00, so the literal holds 0x3d and 0x00.
    assert_eq!(units("\"\u{1f600}\""), vec![0x3d, 0x00]);
}

#[test]
fn a_source_held_as_code_units_compiles_the_same_way() {
    // compile_units is what loadstring needs: a Lua string is a sequence of code units and need not be text.
    let source: Vec<u16> = "return \"a\"".encode_utf16().collect();
    assert_eq!(
        compile_units(&source, "@t").expect("compiles"),
        compile("return \"a\"", "@t").expect("compiles")
    );
    // An unpaired surrogate is cut to its low byte like any other unit: 0xd800 leaves a zero byte.
    let mut source: Vec<u16> = "return \"".encode_utf16().collect();
    source.push(0xd800);
    source.extend("\"".encode_utf16());
    let p = compile_units(&source, "@t").expect("compiles");
    assert_eq!(p.constants, vec![Constant::String(vec![0].into())]);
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

/// A long string is gathered into the same byte buffer and decoded the same way, and it has no escapes, so
/// what it holds is whatever its own characters leave in that buffer.
#[test]
fn a_long_string_is_decoded_like_a_short_one() {
    assert_eq!(units("[[ö]]"), vec![0xfffd]);
    // The two characters whose low bytes are the UTF-8 of U+00E9 spell U+00E9 in the string.
    assert_eq!(units("[[\u{c3}\u{a9}]]"), vec![0x00e9]);
    // A backslash is a backslash in a long string, so these are eight characters and not two bytes.
    assert_eq!(text(r"[[\195\169]]"), r"\195\169");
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
