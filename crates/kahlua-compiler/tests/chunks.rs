//! Lua 5.1 binary chunks: that `dump` writes what Kahlua's `Prototype.dump` writes, that `load_binary` reads it
//! and reads what `luac5.1` writes, and that the header checks refuse everything else with Kahlua's own wording.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use kahlua_compiler::{Constant, Proto, compile, dump, load_binary};

/// What Kahlua's `dump` keeps of a prototype: it writes zero for the line range and nothing for the local
/// variables and upvalue names, so a chunk can only ever give those back empty.
fn as_dumped(p: &Proto) -> Proto {
    Proto {
        name: p
            .name
            .clone()
            .or_else(|| Some(Some(p.source.encode_utf16().collect::<Vec<_>>().into()))),
        line_defined: 0,
        last_line_defined: 0,
        local_vars: Vec::new(),
        upvalue_names: Vec::new(),
        protos: p.protos.iter().map(|c| Arc::new(as_dumped(c))).collect(),
        ..p.clone()
    }
}

fn corpus() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the workspace root")
        .to_path_buf();
    let mut files: Vec<PathBuf> = std::fs::read_dir(root.join("tests/upstream"))
        .expect("the upstream suite is there")
        .map(|e| e.expect("a directory entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "lua"))
        .collect();
    files.push(root.join("crates/kahlua/src/stdlib.lua"));
    files.push(root.join("crates/kahlua/src/serialize.lua"));
    let snippets = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snippets");
    files.extend(
        std::fs::read_dir(snippets)
            .expect("the snippets are there")
            .map(|e| e.expect("a directory entry").path())
            .filter(|p| p.extension().is_some_and(|e| e == "lua")),
    );
    files.sort();
    files
}

#[test]
fn every_chunk_survives_a_dump_and_a_load() {
    for path in corpus() {
        let source = std::fs::read_to_string(&path).expect("read the chunk");
        let ours = compile(&source, &format!("@{}", path.display())).expect("it compiles");
        let bytes = dump(&ours);
        let back = load_binary(&bytes, "?").unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(back, as_dumped(&ours), "{}", path.display());
        // And dumping what was loaded gives the very same bytes.
        assert_eq!(dump(&back), bytes, "{}", path.display());
    }
}

#[test]
fn a_chunk_luac_wrote_loads_and_dumps_to_a_chunk_that_loads_the_same() {
    let luac = std::env::var("LUAC").unwrap_or_else(|_| "luac5.1".to_string());
    // The divergent snippets hold literals Lua 5.1 does not accept, such as Java's `1d`, so luac has no chunk of
    // them to compare; `tests/luac.rs` says what else is in them.
    let corpus = corpus()
        .into_iter()
        .filter(|p| {
            !p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("divergent"))
        })
        .collect::<Vec<_>>();
    for path in corpus {
        let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("chunks.luac");
        let status = Command::new(&luac)
            .arg("-o")
            .arg(&out)
            .arg(&path)
            .status()
            .unwrap_or_else(|e| panic!("cannot run {luac}: {e}; set LUAC to its path"));
        assert!(status.success(), "{luac} refused {}", path.display());
        // luac5.1 on this machine writes little endian with an eight byte size_t, the opposite of what Kahlua's
        // own dump writes, so the bytes cannot match; what must match is the prototype on the way back.
        let theirs = load_binary(&std::fs::read(&out).expect("luac wrote a chunk"), "?")
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let again = load_binary(&dump(&theirs), "?").expect("our own chunk loads");
        assert_eq!(again, as_dumped(&theirs), "{}", path.display());
    }
}

/// The bytes of a dump, written out by hand from `Prototype.dump` for the empty chunk.
#[test]
fn the_dump_of_an_empty_chunk_is_byte_for_byte_what_kahlua_writes() {
    let p = compile("", "@t").expect("the empty chunk compiles");
    assert_eq!(p.code.len(), 1, "only the final return");
    assert_eq!(p.code[0], 30 | (1 << 23), "RETURN A=0 B=1 C=0");
    assert_eq!(p.lines, vec![1]);
    assert!(p.is_vararg && p.max_stack_size == 2 && p.num_params == 0 && p.num_upvalues == 0);

    #[rustfmt::skip]
    let expected: Vec<u8> = vec![
        27, b'L', b'u', b'a',   // signature
        0x51,                   // version
        0,                      // format
        0,                      // big endian
        4, 4, 4, 8,             // sizes of int, size_t, instruction and number
        0,                      // not integral
        // the main prototype
        0, 0, 0, 3, b'@', b't', 0, // the name, its length counting the trailing zero
        0, 0, 0, 0,             // line defined
        0, 0, 0, 0,             // last line defined
        0,                      // upvalues
        0,                      // parameters
        2,                      // vararg
        2,                      // stack size
        0, 0, 0, 1,             // one instruction
        0x00, 0x80, 0x00, 0x1e, // RETURN 0 1
        0, 0, 0, 0,             // no constants
        0, 0, 0, 0,             // no child prototypes
        0, 0, 0, 1,             // one line
        0, 0, 0, 1,             // line 1
        0, 0, 0, 0,             // no local variables
        0, 0, 0, 0,             // no upvalue names
    ];
    assert_eq!(dump(&p), expected);
    assert_eq!(load_binary(&expected, "?").expect("it loads"), as_dumped(&p));

    // Both Prototype.dumpString implementations write a short zero for Java null.
    let mut unnamed = p;
    unnamed.name = Some(None);
    let mut expected_null = expected;
    expected_null.splice(12..19, [0, 0]);
    assert_eq!(dump(&unnamed), expected_null);
}

#[test]
fn a_header_that_is_not_lua_5_1_is_refused_as_kahlua_refuses_it() {
    let good = dump(&compile("return 1", "@t").expect("compiles"));
    let message = |bytes: &[u8]| {
        load_binary(bytes, "?")
            .map(|_| ())
            .expect_err("the header is wrong")
            .into_message()
    };
    assert_eq!(message(&[]), "Could not load bytecode:Signature 1");
    assert_eq!(message(b"\x1b"), "Could not load bytecode:Signature 2");
    assert_eq!(message(b"\x1bL"), "Could not load bytecode:Signature 3");
    assert_eq!(message(b"\x1bLu"), "Could not load bytecode:Signature 4");
    assert_eq!(message(b"\x1bLua"), "Could not load bytecode:Version");
    assert_eq!(message(b"\x1bLua\x52"), "Could not load bytecode:Version");
    assert_eq!(message(b"\x1bLua\x51\x01"), "Could not load bytecode:Format");
    for (index, check) in [
        (7, "Size int"),
        (8, "Size t"),
        (9, "Size instr"),
        (10, "Size number"),
        (11, "Integral"),
    ] {
        let mut bytes = good.clone();
        bytes[index] = 99;
        assert_eq!(message(&bytes), format!("Could not load bytecode:{check}"));
    }
    // A truncated body is refused rather than read past the end.
    assert!(load_binary(&good[..good.len() - 1], "?").is_err());
    assert!(load_binary(&good[..20], "?").is_err());
}

#[test]
fn a_chunk_names_its_prototypes_the_way_kahlua_does() {
    let p = compile(
        "local function f() local function g() end return g end return f",
        "@outer",
    )
    .expect("compiles");
    // Every prototype shares the chunk's name, so the whole tree keeps it over a dump and a load.
    let back = load_binary(&dump(&p), "?").expect("it loads");
    assert_eq!(&*back.source, "@outer");
    assert_eq!(&*back.protos[0].source, "@outer");
    assert_eq!(&*back.protos[0].protos[0].source, "@outer");
    // A chunk whose main prototype carries no name takes the one the caller gives, as Kahlua's parentName does.
    let bytes = dump(&p);
    let name_field = 4 + "@outer".len() + 1; // the length, the modified UTF-8 bytes and the trailing zero
    let mut nameless = bytes[..12].to_vec();
    nameless.extend([0, 0, 0, 0]); // a zero length name, which Kahlua reads as none at all
    nameless.extend(&bytes[12 + name_field..]);
    let back = load_binary(&nameless, "?").expect("it loads");
    assert_eq!(&*back.source, "?");
    // Kahlua's dump writes every prototype's name, so the children still carry the chunk's.
    assert_eq!(&*back.protos[0].source, "?");
    assert_eq!(
        back.protos[0].name.as_ref().unwrap().as_deref().unwrap(),
        &[
            u16::from(b'@'),
            u16::from(b'o'),
            u16::from(b'u'),
            u16::from(b't'),
            u16::from(b'e'),
            u16::from(b'r'),
        ]
    );
}

#[test]
fn a_number_constant_keeps_its_bits_through_a_chunk() {
    let p = compile("return -0.0, 0.0, 1/0, 1e308*10, 0.1", "@t").expect("compiles");
    let back = load_binary(&dump(&p), "?").expect("it loads");
    let bits: Vec<u64> = back
        .constants
        .iter()
        .map(|k| match k {
            Constant::Number(n) => n.to_bits(),
            other => panic!("{other:?} is not a number"),
        })
        .collect();
    // Kahlua's compiler keeps 0.0 and -0.0 apart, because its constant table is a Java Hashtable of Doubles.
    assert!(bits.contains(&(-0.0f64).to_bits()));
    assert!(bits.contains(&0.0f64.to_bits()));
    assert!(bits.contains(&0.1f64.to_bits()));
}

/// A chunk cannot carry a string of 65536 bytes or more, so `dump` writes a length the reader refuses. Kahlua's
/// own `dump` refuses it instead, through `writeUTF`; either way no such chunk can be read back.
#[test]
fn a_string_too_long_for_a_chunk_is_refused_when_the_chunk_is_read() {
    let source = format!("return \"{}\"", "x".repeat(70_000));
    let p = compile(&source, "@t").expect("it compiles");
    let error = load_binary(&dump(&p), "?").map(|_| ()).expect_err("it cannot be read");
    assert_eq!(error.message(), "Could not load bytecode:Too long string:70000");
    // One byte under the limit is fine.
    let source = format!("return \"{}\"", "x".repeat(65_535));
    let p = compile(&source, "@t").expect("it compiles");
    assert_eq!(load_binary(&dump(&p), "?").expect("it loads"), as_dumped(&p));
}

/// `setlist` writes the count of a constructor longer than `MAXARG_C` blocks as a bare word in the code. When a
/// jump follows it, the compiler looks at that word to see whether a test controls the jump, and its low six bits
/// need not name an opcode. Kahlua throws an ArrayIndexOutOfBoundsException out of the compiler here, and Lua 5.1
/// reads past the end of its own table; this port treats a word that is not an instruction as not a test.
#[test]
fn a_constructor_whose_count_word_is_no_opcode_still_compiles() {
    // 27451 fields make the count 550, whose low six bits are 38: one past the last opcode.
    let fields = "1,".repeat(27_451);
    let source = format!("if x then local t = {{{fields}}} else end return 1");
    let p = compile(&source, "@t").expect("it compiles");
    use kahlua_compiler::opcode::{OP_JMP, OP_SETLIST, c, op};
    let words = &p.code;
    // closelistfield flushes every fifty fields, so the last SETLIST is the one lastlistfield wrote.
    let setlist = words.iter().rposition(|&i| op(i) == OP_SETLIST).expect("a SETLIST");
    assert_eq!(c(words[setlist]), 0, "the count did not fit in C");
    assert_eq!(words[setlist + 1], 550, "so it follows as a bare word");
    assert_eq!(words[setlist + 1] & 0x3f, 38, "whose low six bits name no opcode");
    // And the jump the else arm needs is the instruction right after that word, which is what makes the
    // compiler look at it.
    assert_eq!(
        op(words[setlist + 2]),
        OP_JMP,
        "the else arm jumps from just after the word"
    );
}
