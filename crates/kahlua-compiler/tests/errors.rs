//! Syntax error messages. Every expected message below is written out from Kahlua's `LexState`:
//!
//! ```java
//! errorMessage = cid+":"+linenumber+": "+msg+" near `"+txtToken(token) + "`";   // token != 0
//! errorMessage = cid+":"+linenumber+": "+msg;                                   // token == 0
//! ```
//!
//! where `cid` is the chunk name, `txtToken` is the token's own text for a name, a string or a number and the
//! token's spelling otherwise, and `msg` comes from `error_expected` (`'<what>' expected`), `check_match`
//! (`'<what>' expected (to close '<who>' at line <n>)`), `errorlimit` or a literal `syntaxerror` call.
//!
//! The chunks live in `snippets/bad/`, so `tests/kahlua_reference.rs` checks the same messages against the ones
//! Kahlua itself produces for the same files.

use std::path::{Path, PathBuf};

use kahlua_compiler::compile;

fn bad_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snippets/bad")
}

/// `(file stem, the whole message)`. The chunk name is `@bad-<stem>`, as the reference listings use.
const EXPECTED: &[(&str, &str)] = &[
    ("plus", "@bad-plus:1: unexpected symbol near `+`"),
    ("local_eof", "@bad-local_eof:2: '<name>' expected near `<eof>`"),
    ("local_number", "@bad-local_number:1: '<name>' expected near `1`"),
    (
        "if_same_line",
        "@bad-if_same_line:2: 'end' expected (to close 'if' at line 1) near `<eof>`",
    ),
    ("if_no_newline", "@bad-if_no_newline:1: 'end' expected near `<eof>`"),
    (
        "do_other_line",
        "@bad-do_other_line:3: 'end' expected (to close 'do' at line 1) near `<eof>`",
    ),
    (
        "string_eof",
        "@bad-string_eof:1: unfinished string near `'unterminated`",
    ),
    ("string_eoz", "@bad-string_eoz:1: unfinished string near `<eof>`"),
    (
        "string_newline",
        "@bad-string_newline:1: unfinished string near `'oops`",
    ),
    (
        "longstring_eof",
        "@bad-longstring_eof:2: unfinished long string near `<eof>`",
    ),
    (
        "longcomment_eof",
        "@bad-longcomment_eof:2: unfinished long comment near `<eof>`",
    ),
    (
        "longstring_delim",
        "@bad-longstring_delim:1: invalid long string delimiter near `[==`",
    ),
    ("number_exponent", "@bad-number_exponent:1: malformed number near `1e`"),
    ("number_hex", "@bad-number_hex:1: malformed number near `0x`"),
    ("hex_float", "@bad-hex_float:1: malformed number near `0x1p4`"),
    (
        "hex_overflow",
        "@bad-hex_overflow:1: malformed number near `0xffffffffffffffff`",
    ),
    (
        "escape_large",
        "@bad-escape_large:1: escape sequence too large near `'`",
    ),
    ("break_outside", "@bad-break_outside:2: no loop to break near `<eof>`"),
    (
        "dots_outside",
        "@bad-dots_outside:1: cannot use '...' outside a vararg function near `...`",
    ),
    ("for_missing", "@bad-for_missing:1: '=' or 'in' expected near `do`"),
    (
        "call_unclosed",
        "@bad-call_unclosed:2: ')' expected (to close '(' at line 1) near `<eof>`",
    ),
    (
        "table_unclosed",
        "@bad-table_unclosed:2: '}' expected (to close '{' at line 1) near `<eof>`",
    ),
    ("assign_number", "@bad-assign_number:1: unexpected symbol near `1`"),
    ("missing_equals", "@bad-missing_equals:2: '=' expected near `<eof>`"),
    (
        "ambiguous",
        "@bad-ambiguous:3: ambiguous syntax (function call x new statement) near `(`",
    ),
    ("trailing_end", "@bad-trailing_end:1: '<eof>' expected near `end`"),
    ("trailing_number", "@bad-trailing_number:1: unexpected symbol near `2`"),
    ("extra_end", "@bad-extra_end:1: '<eof>' expected near `end`"),
];

#[test]
fn every_malformed_chunk_is_refused_with_kahluas_own_message() {
    let dir = bad_dir();
    for (stem, expected) in EXPECTED {
        let path = dir.join(format!("{stem}.lua"));
        let source = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
        let error = compile(&source, &format!("@bad-{stem}"))
            .map(|_| ())
            .expect_err(&format!("{stem}.lua must not compile"));
        assert_eq!(error.message(), *expected, "{stem}.lua");
    }
}

/// Every chunk in `snippets/bad/` is covered by the table above, so a new one cannot be added and forgotten.
#[test]
fn the_table_covers_every_malformed_chunk() {
    let mut stems: Vec<String> = std::fs::read_dir(bad_dir())
        .expect("the directory exists")
        .map(|e| e.expect("a directory entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "lua"))
        .map(|p| p.file_stem().expect("a stem").to_string_lossy().into_owned())
        .collect();
    stems.sort();
    let mut covered: Vec<String> = EXPECTED.iter().map(|(s, _)| (*s).to_string()).collect();
    covered.sort();
    assert_eq!(stems, covered);
}

#[test]
fn too_many_local_variables_in_the_main_function() {
    // checklimit(nactvar + n + 1, LUAI_MAXVARS, "local variables") refuses the 201st local. localstat reads the
    // name with str_checkname, which has already moved on to the next token, so the line reported is the line of
    // that token; with no newline after the last local it is still line 201.
    let source: String = (1..=201).map(|i| format!("local a{i}")).collect::<Vec<_>>().join("\n");
    let error = compile(&source, "@limits").map(|_| ()).expect_err("201 locals");
    assert_eq!(
        error.message(),
        "@limits:201: main function has more than 200 local variables"
    );
}

#[test]
fn too_many_upvalues_in_one_function() {
    // checklimit(numUpvalues + 1, LUAI_MAXUPVALUES, "upvalues") refuses the 61st upvalue, and errorlimit names
    // the line the function was defined on.
    let mut source: String = (1..=61).map(|i| format!("local a{i}\n")).collect();
    let sum = (1..=61).map(|i| format!("a{i}")).collect::<Vec<_>>().join(" + ");
    source.push_str(&format!("local function f() return {sum} end\n"));
    let error = compile(&source, "@limits").map(|_| ()).expect_err("61 upvalues");
    assert_eq!(
        error.message(),
        "@limits:62: function at line 62 has more than 60 upvalues"
    );
}

#[test]
fn too_many_syntax_levels() {
    // enterlevel refuses the 201st level, and lexerror with token 0 leaves off the "near" part. chunk() takes the
    // first level, the returned expression's subexpr the second, and each nested parenthesis one more, so 199 of
    // them reach 201 and 198 do not.
    let source = format!("return {}1{}", "(".repeat(199), ")".repeat(199));
    let error = compile(&source, "@limits")
        .map(|_| ())
        .expect_err("199 nested parentheses");
    assert_eq!(error.message(), "@limits:1: chunk has too many syntax levels");

    let fine = format!("return {}1{}", "(".repeat(198), ")".repeat(198));
    assert!(compile(&fine, "@limits").is_ok(), "198 nested parentheses are allowed");
}

#[test]
fn an_expression_that_needs_more_than_the_stack_holds() {
    // 200 locals fill the stack to 200. The call puts `print` in register 200 and each argument it closes takes
    // the next, so checkstack refuses at 250: freereg is 201 + k after the kth argument is closed, which reaches
    // 250 at k = 49, while the 50th argument is the token being read.
    let mut source: String = (1..=200).map(|i| format!("local a{i}\n")).collect();
    source.push_str(&format!("print({})\n", vec!["a1"; 60].join(", ")));
    let error = compile(&source, "@limits").map(|_| ()).expect_err("too many registers");
    assert_eq!(
        error.message(),
        "@limits:201: function or expression too complex near `a1`"
    );
}
