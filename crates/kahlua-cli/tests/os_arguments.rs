//! Native filesystem paths need not be Unicode; Lua source and script arguments are text.

#![cfg(unix)]

use std::{
    ffi::OsStr,
    fs,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const KAHLUA: &str = env!("CARGO_BIN_EXE_kahlua");

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("os-args-{name}-{}", std::process::id()));
        fs::create_dir(&dir).expect("create this test's fixture");
        Self(dir)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn succeeds_with(output: &Output, stdout: &str) {
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, stdout.as_bytes());
}

#[test]
fn run_opens_the_native_script_filename() {
    let dir = Fixture::new("script");
    let script = dir.0.join(OsStr::from_bytes(b"example-\xff.lua"));
    fs::write(&script, "print(ARGS[1], ARGS[2], ARGS[3])").unwrap();
    let output = Command::new(KAHLUA)
        .arg("run")
        .arg(script)
        .args(["--", "--", "--profile", "café"])
        .output()
        .unwrap();
    succeeds_with(&output, "--\t--profile\tcafé\n");
}

#[test]
fn require_searches_the_native_module_root() {
    let dir = Fixture::new("modules");
    let root = dir.0.join(OsStr::from_bytes(b"modules-\xfe"));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("answer.lua"), "return 42").unwrap();
    let output = Command::new(KAHLUA)
        .args(["-e", "print(require('answer'))", "--root"])
        .arg(root)
        .output()
        .unwrap();
    succeeds_with(&output, "42\n");
}

#[test]
fn game_reads_the_native_directory_named_by_the_flag() {
    let dir = Fixture::new("game");
    let game = dir.0.join(OsStr::from_bytes(b"game-\xfd"));
    fs::create_dir(&game).unwrap();
    // A local sentinel stdlib, not assets from a game installation.
    fs::write(game.join("stdlib.lua"), "seen = 'fixture stdlib'").unwrap();
    let output = Command::new(KAHLUA)
        .args(["-e", "print(seen)", "--profile", "pz", "--game"])
        .arg(game)
        .output()
        .unwrap();
    succeeds_with(&output, "fixture stdlib\n");
}

#[test]
fn non_unicode_text_is_a_usage_error_before_the_script_runs() {
    let bad = OsStr::from_bytes(b"bad-\xff");
    for args in [
        vec![OsStr::new("-e"), bad],
        vec![OsStr::new("-e"), OsStr::new("print('ran')"), OsStr::new("--"), bad],
    ] {
        let output = Command::new(KAHLUA).args(args).output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(64), "{stderr}");
        let reason = stderr.lines().next().unwrap_or("").to_lowercase();
        assert!(reason.contains("utf-8") || reason.contains("unicode"), "{stderr}");
        assert!(stderr.contains("usage: kahlua"), "{stderr}");
        assert!(!stderr.contains("thread 'main' panicked"), "{stderr}");
        assert!(output.stdout.is_empty(), "the script should not run");
    }
}
