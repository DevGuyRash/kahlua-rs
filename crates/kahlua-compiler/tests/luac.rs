//! Differential test against `luac5.1`, the independent oracle: Kahlua2's compiler is a port of Lua 5.1's
//! `lparser.c` and `lcode.c`, so for every construct where the port did not deliberately change something, this
//! crate must emit the bytecode `luac5.1` emits, down to every register and every line number.
//!
//! Two differences are systematic and are handled here rather than papered over:
//!
//! - `luac5.1` is built with `LUA_COMPAT_VARARG`, so `function f(...)` declares a local named `arg` in register 0
//!   and shifts every register in that function by one. Kahlua's fork dropped that compatibility. In such a
//!   function this test therefore compares the sequence of opcodes, the line of each, the constants and the child
//!   prototypes, and checks that the stack size differs by at most the one extra register, but it does not compare
//!   register operands or local variable names. `tests/kahlua_reference.rs` compares those against Kahlua itself.
//!   The main chunk is vararg in both and has no `arg`, so it is compared in full.
//! - `snippets/divergent.lua` collects the places where Kahlua's own arithmetic and constant handling part from
//!   Lua's. It is excluded here and pinned against Kahlua in `tests/kahlua_reference.rs` instead.
//! - a literal holding anything but ASCII reaches Kahlua as bytes cut from its UTF-16 units and decoded as
//!   UTF-8, where Lua keeps the source's own bytes, so luac's string constants are compared after that same
//!   reading (`as_kahlua_reads_it`).

use std::path::{Path, PathBuf};
use std::process::Command;

use kahlua_compiler::{Constant, Proto, compile, load_binary};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the crate sits two directories below the workspace root")
        .to_path_buf()
}

fn lua_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()))
        .map(|entry| entry.expect("a directory entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "lua"))
        .collect();
    files.sort();
    files
}

/// Every chunk compared here: the upstream test suite, the two libraries the virtual machine loads, and the
/// focused snippets in this directory.
fn corpus() -> Vec<PathBuf> {
    let root = workspace_root();
    let mut files = lua_files(&root.join("tests/upstream"));
    files.push(root.join("crates/kahlua/src/stdlib.lua"));
    files.push(root.join("crates/kahlua/src/serialize.lua"));
    files.extend(lua_files(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snippets")));
    files.retain(|p| {
        !p.file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("divergent"))
    });
    files
}

fn luac() -> String {
    std::env::var("LUAC").unwrap_or_else(|_| "luac5.1".to_string())
}

/// Compile `path` with `luac5.1` and read the chunk back with this crate's `load_binary`.
fn luac_proto(path: &Path) -> Proto {
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "{}.luac",
        path.file_name().expect("a file name").to_string_lossy()
    ));
    let status = Command::new(luac())
        .arg("-o")
        .arg(&out)
        .arg(path)
        .status()
        .unwrap_or_else(|e| panic!("cannot run {}: {e}; set LUAC to its path", luac()));
    assert!(status.success(), "{} refused {}", luac(), path.display());
    let bytes = std::fs::read(&out).expect("luac wrote a chunk");
    load_binary(&bytes, "?").unwrap_or_else(|e| panic!("cannot read the chunk of {}: {e}", path.display()))
}

/// A string constant as Kahlua's lexer reads the same literal: it cuts every unit the literal holds to a byte
/// and builds the string from those bytes as UTF-8 (`LexState.save`, `LexState.newstring`), where Lua's lexer
/// keeps the source's bytes as they are. The two agree for an ASCII literal and part for any other, so what
/// this crate must produce is luac's own constant put through that reading.
fn as_kahlua_reads_it(constant: &Constant) -> Constant {
    match constant {
        Constant::String(units) if units.iter().any(|&unit| unit > 0x7f) => {
            let bytes: Vec<u8> = units.iter().map(|&unit| unit as u8).collect();
            Constant::String(kahlua_java::decode_utf8(&bytes).into())
        }
        other => other.clone(),
    }
}

fn constants_match(expected: &[Constant], actual: &[Constant]) -> bool {
    expected.len() == actual.len()
        && expected.iter().zip(actual).all(|(e, a)| match (e, a) {
            // luac's chunk holds a number's bits, so compare bits and not values: that catches -0.0 and NaN.
            (Constant::Number(e), Constant::Number(a)) => e.to_bits() == a.to_bits(),
            _ => &as_kahlua_reads_it(e) == a,
        })
}

fn opcodes(code: &[u32]) -> Vec<u32> {
    code.iter().map(|&i| kahlua_compiler::opcode::op(i)).collect()
}

fn compare(expected: &Proto, actual: &Proto, at: &str, root: bool) {
    let where_ = |what: &str| format!("{at}: {what}");
    assert_eq!(expected.source, actual.source, "{}", where_("source"));
    assert_eq!(expected.line_defined, actual.line_defined, "{}", where_("line defined"));
    assert_eq!(
        expected.last_line_defined,
        actual.last_line_defined,
        "{}",
        where_("last line defined")
    );
    assert_eq!(expected.num_params, actual.num_params, "{}", where_("params"));
    assert_eq!(expected.num_upvalues, actual.num_upvalues, "{}", where_("upvalues"));
    assert_eq!(expected.is_vararg, actual.is_vararg, "{}", where_("vararg"));
    assert_eq!(
        expected.upvalue_names,
        actual.upvalue_names,
        "{}",
        where_("upvalue names")
    );
    assert_eq!(expected.lines, actual.lines, "{}", where_("lines"));
    assert!(
        constants_match(&expected.constants, &actual.constants),
        "{}\n  luac5.1: {:?}\n  ours:    {:?}",
        where_("constants"),
        expected.constants,
        actual.constants
    );

    if actual.is_vararg && !root {
        // LUA_COMPAT_VARARG: luac has one more local, so registers shift. Compare what the shift cannot move.
        assert_eq!(
            opcodes(&expected.code),
            opcodes(&actual.code),
            "{}",
            where_("opcode sequence")
        );
        assert!(
            (actual.max_stack_size..=actual.max_stack_size + 1).contains(&expected.max_stack_size),
            "{}: luac5.1 {} ours {}",
            where_("stack size"),
            expected.max_stack_size,
            actual.max_stack_size
        );
    } else {
        assert_eq!(
            expected.max_stack_size,
            actual.max_stack_size,
            "{}",
            where_("stack size")
        );
        assert_eq!(expected.code, actual.code, "{}", where_("code"));
        assert_eq!(expected.local_vars, actual.local_vars, "{}", where_("local variables"));
    }

    assert_eq!(
        expected.protos.len(),
        actual.protos.len(),
        "{}",
        where_("number of child prototypes")
    );
    for (i, (e, a)) in expected.protos.iter().zip(&actual.protos).enumerate() {
        compare(e, a, &format!("{at}.{i}"), false);
    }
}

#[test]
fn every_corpus_chunk_compiles_to_the_bytecode_luac_emits() {
    let corpus = corpus();
    assert!(corpus.len() > 50, "the corpus is {} files", corpus.len());
    for path in &corpus {
        let source = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
        let chunk_name = format!("@{}", path.display());
        let ours = compile(&source, &chunk_name).unwrap_or_else(|e| panic!("cannot compile {}: {e}", path.display()));
        compare(&luac_proto(path), &ours, &chunk_name, true);
    }
}

/// Chunks that reach the limits of the instruction encoding, generated rather than kept as files because of
/// their size.
#[test]
fn generated_chunks_that_reach_the_encoding_limits() {
    let mut cases: Vec<(&str, String)> = Vec::new();

    // SETLIST holds the number of the block of fifty in C, and more than MAXARG_C of them means C is zero and
    // the real count follows as the next word. 511 * 50 fields still fit; 25600 do not.
    cases.push((
        "setlist_extended",
        format!("local t = {{{}}} return t", "1,".repeat(25_600)),
    ));

    // More than MAXINDEXRK constants: exp2RK can no longer address them, so they go through a register.
    let fields: String = (1..=200).map(|i| format!("k{i} = {i},")).collect();
    cases.push(("many_constants", format!("local t = {{{fields}}} return t")));

    // A break out of a block that something closes over emits an OP_CLOSE before the jump.
    cases.push((
        "break_upvalue",
        "local fns = {}\n\
         for i = 1, 10 do\n\
           local x = i\n\
           fns[i] = function() return x end\n\
           if i == 5 then break end\n\
         end\n\
         local n = 0\n\
         while n < 10 do\n\
           local y = n\n\
           fns[n] = function() y = y + 1 return y end\n\
           n = n + 1\n\
           if n == 5 then break end\n\
         end\n\
         return fns\n"
            .to_string(),
    ));

    // A long chain of jump lists, and a long chain of upvalues through nested functions.
    let chain: String = (1..=200).map(|i| format!("elseif x == {i} then y = {i}\n")).collect();
    cases.push((
        "long_chain",
        format!("local x, y = 1, 0\nif x == 0 then y = 0\n{chain}end\nreturn y"),
    ));
    let mut deep = String::from("local a = 1\n");
    for i in 0..60 {
        deep.push_str(&format!("local function f{i}()\n"));
    }
    deep.push_str("return a\n");
    for i in (0..60).rev() {
        deep.push_str("end\n");
        if i > 0 {
            deep.push_str(&format!("return f{i}\n"));
        }
    }
    deep.push_str("return f0\n");
    cases.push(("deep_upvalues", deep));

    for (name, source) in cases {
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.lua"));
        std::fs::write(&path, &source).expect("write the chunk");
        let chunk_name = format!("@{}", path.display());
        let ours = compile(&source, &chunk_name).unwrap_or_else(|e| panic!("{name}: {e}"));
        compare(&luac_proto(&path), &ours, name, true);
    }
}

/// The main chunk of a file whose first line is a shebang still starts at line one, as Lua's own loader arranges.
#[test]
fn a_shebang_line_is_skipped_and_still_counted() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let path = dir.join("shebang.lua");
    std::fs::write(&path, "#!/usr/bin/lua\nreturn 1\n").expect("write the chunk");
    let source = std::fs::read_to_string(&path).expect("read it back");
    let chunk_name = format!("@{}", path.display());
    let ours = compile(&source, &chunk_name).expect("compiles");
    compare(&luac_proto(&path), &ours, &chunk_name, true);
    assert_eq!(ours.lines, vec![2, 2, 2]);
}
