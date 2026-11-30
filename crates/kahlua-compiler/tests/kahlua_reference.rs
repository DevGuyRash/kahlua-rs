//! The reference test: every chunk compiled by Kahlua2 itself, on the JVM, against this crate's output.
//!
//! `tests/oracle/CompilerOracle.java` runs Kahlua's own `LexState.compile` over each chunk and writes a listing
//! of the prototype tree (or the message of the exception it refused the chunk with) and Kahlua's own
//! `Prototype.dump` of it. Those files are checked in, so this test needs no JVM; `tests/oracle/generate.sh`
//! makes them again. Because the listing is Kahlua's, this covers what `tests/luac.rs` cannot: the vararg
//! functions whose registers `LUA_COMPAT_VARARG` shifts, and every place Kahlua's compiler departs from Lua's.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use kahlua_compiler::{Constant, Proto, compile, dump};

fn oracle_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/oracle")
}

/// `(label, source file)` for every chunk the oracle covers. The label is the chunk name, after an `@`, on both
/// sides, and names the listing file.
fn corpus() -> Vec<(String, PathBuf)> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest.ancestors().nth(2).expect("the workspace root");
    let mut out = Vec::new();
    let add = |prefix: &str, dir: PathBuf, into: &mut Vec<(String, PathBuf)>| {
        let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()))
            .map(|e| e.expect("a directory entry").path())
            .filter(|p| p.extension().is_some_and(|e| e == "lua"))
            .collect();
        files.sort();
        for path in files {
            let stem = path.file_stem().expect("a stem").to_string_lossy().into_owned();
            into.push((format!("{prefix}{stem}"), path));
        }
    };
    add("up-", root.join("tests/upstream"), &mut out);
    add("snip-", manifest.join("tests/snippets"), &mut out);
    add("bad-", manifest.join("tests/snippets/bad"), &mut out);
    out.push(("lib-stdlib".to_string(), root.join("crates/kahlua/src/stdlib.lua")));
    out.push((
        "lib-serialize".to_string(),
        root.join("crates/kahlua/src/serialize.lua"),
    ));
    out
}

/// The listing `CompilerOracle.listing` writes, built from this crate's prototype.
fn listing(out: &mut String, p: &Proto, path: &str) {
    let _ = writeln!(out, "F {path}");
    let _ = writeln!(out, "N {}", escape(&p.source));
    let _ = writeln!(
        out,
        "H params={} vararg={} upvals={} stack={} ncode={} nconst={} nproto={}",
        p.num_params,
        u8::from(p.is_vararg),
        p.num_upvalues,
        p.max_stack_size,
        p.code.len(),
        p.constants.len(),
        p.protos.len()
    );
    for (i, (&instruction, &line)) in p.code.iter().zip(&p.lines).enumerate() {
        let _ = writeln!(out, "I {i} {line} {instruction}");
    }
    for (i, k) in p.constants.iter().enumerate() {
        let _ = write!(out, "K {i} ");
        match k {
            Constant::Nil => {
                let _ = writeln!(out, "nil");
            }
            Constant::Bool(b) => {
                let _ = writeln!(out, "bool {}", u8::from(*b));
            }
            Constant::Number(n) => {
                let _ = writeln!(out, "num {:x}", n.to_bits());
            }
            Constant::String(s) => {
                let _ = write!(out, "str {}", s.len());
                for unit in s.iter() {
                    let _ = write!(out, " {unit:x}");
                }
                let _ = writeln!(out);
            }
        }
    }
    for (i, child) in p.protos.iter().enumerate() {
        listing(out, child, &format!("{path}.{i}"));
    }
}

/// `CompilerOracle.escape`: printable ASCII but for a backslash, everything else as `\uXXXX`.
fn escape(s: &str) -> String {
    let mut out = String::new();
    for unit in s.encode_utf16() {
        match char::from_u32(u32::from(unit)) {
            Some(c) if (' '..(127 as char)).contains(&c) && c != '\\' => out.push(c),
            _ => {
                let _ = write!(out, "\\u{unit:04x}");
            }
        }
    }
    out
}

#[test]
fn every_chunk_matches_the_listing_kahlua_itself_produces() {
    let dir = oracle_dir();
    assert!(dir.join("CompilerOracle.java").is_file(), "the oracle is there");
    assert!(dir.join("generate.sh").is_file(), "so is the script that runs it");
    let listings = std::fs::read_dir(&dir)
        .expect("the oracle directory is there")
        .filter(|e| {
            e.as_ref()
                .is_ok_and(|e| e.path().extension().is_some_and(|x| x == "txt"))
        })
        .count();
    if listings == 0 {
        // The listings come from a JVM run, which needs a free slot on this machine. Without them the rest of
        // the suite still judges the compiler: tests/luac.rs against luac5.1 and tests/listings.rs against
        // listings checked by hand.
        println!(
            "no reference listings in {}; run tests/oracle/generate.sh",
            dir.display()
        );
        return;
    }

    let mut checked = 0;
    for (label, path) in corpus() {
        let expected_path = dir.join(format!("{label}.txt"));
        let expected = std::fs::read_to_string(&expected_path).unwrap_or_else(|e| {
            panic!(
                "cannot read {}: {e}\nRun tests/oracle/generate.sh to make the reference listings again.",
                expected_path.display()
            )
        });
        let source = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
        let chunk_name = format!("@{label}");
        match compile(&source, &chunk_name) {
            Ok(p) => {
                let mut ours = String::new();
                listing(&mut ours, &p, "0");
                assert_eq!(ours, expected, "{label}");
                // Kahlua's own dump of the same prototype, byte for byte.
                let lbc = dir.join(format!("{label}.lbc"));
                let bytes = std::fs::read(&lbc).unwrap_or_else(|e| panic!("cannot read {}: {e}", lbc.display()));
                assert_eq!(dump(&p), bytes, "the dump of {label}");
            }
            Err(e) => assert_eq!(format!("E {}\n", e.message()), expected, "{label}"),
        }
        checked += 1;
    }
    assert!(checked > 70, "only {checked} chunks were checked");
    // A listing left behind by a chunk that is gone would otherwise sit here unread.
    assert_eq!(checked, listings, "there is a listing for every chunk and no more");
}
