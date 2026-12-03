//! Project Zomboid's Kahlua on kahlua-rs.
//!
//! [`profile`] builds the environment the game's own Kahlua has: the native libraries, the `stdlib.lua` the
//! install carries (read from the install at run time, never copied here), the natives the game adds, and the
//! call limits it raised. Every difference from upstream Kahlua2 is found by reading the game's own classes with
//! `javap` and pinned by behaviour recorded in the game's own Kahlua by the probes under `tests/parity`, through
//! `tools/reference/regenerate-parity-expected.sh`; none of the game's code is copied.
//!
//! Nested functions use the token text sampled by the game's `LexState.body` and
//! `FuncState`. The name appears in `Coroutine.getStackTrace`, Java conversion of a
//! closure, and arithmetic and nil-call diagnostics. `KahluaThread.call(int)` wraps
//! direct native errors and `pcall(int)` reports the escaping Java exception's class.
//! This includes `pcall(error, value)`, which returns a string for any raised value.
//! A bytecode call of `error` can still raise the original Lua value. The `decoration`,
//! `tostring` and `errors` probes record those rules against both runtimes.
//! A closure's latest `SETGLOBAL` key takes precedence in its arithmetic and nil-call
//! errors. The key is the existing interned string, while tracebacks use the
//! prototype name and host errors retain the load origin. Library registration
//! supplies the Java class for native object text and casts.
//!
//! Coroutine failures have separate logger, handback and protected-call boundaries.
//! `KahluaThread.luaMainloop` logs before popping a frame, and after a handback it
//! reads the closure of the resumer's surviving frame. `pcall(int)` checks frame
//! depth on return and coroutine identity on exception. The `coroutinelogger`
//! probes and the tail-resume record in `decoration` exercise these paths.
//!
//! What a host adds for itself is in [`host`]: a seeded `ZombRand` and `getTimestampMs`. They are not part of
//! the profile, because the game installs them from Java and so a Kahlua built from the install has neither.

#![forbid(unsafe_code)]

pub mod host;
mod natives;
pub mod reference;
mod require;

use std::path::Path;

use kahlua::{Dialect, Error, Lua, Value};

pub use require::{Require, game_roots};

/// The install the differences in this crate were reproduced from.
///
/// An install states no version in any file a program can read: the build number lives in the game's own
/// classes, which this crate never reads. So the install is named by the branch it came from and identified by
/// what it does carry openly — the `stdlib.lua` the profile loads, whose length and hash are below.
pub const CHECKED_BUILD: &str = "Project Zomboid Build 42, unstable branch";
/// `_VERSION` as that install's Kahlua reports it, from `tests/parity/expected/globals.pz.txt`.
///
/// `se.krka.kahlua.Version` holds `"kahlua.major"` and the rest as plain Java string literals, which a
/// release build is meant to replace; neither the install's jar nor a Kahlua2 compiled from its own sources
/// has them replaced, so this placeholder text is what both real Kahluas print.
pub const CHECKED_KAHLUA_VERSION: &str = "Kahlua kahlua.major.kahlua.minor.kahlua.fix for Lua lua.version (J2SE)";
/// The length and the FNV-1a hash of that install's `stdlib.lua`, so a host can tell whether it has the same one.
pub const CHECKED_STDLIB_BYTES: usize = 3183;
pub const CHECKED_STDLIB_HASH: u64 = 0xd30b_3af4_95f9_f685;

/// How deep the game's Kahlua lets a program go, as `tests/parity/limits.lua` measured it.
///
/// Upstream's `Coroutine` stops at 100 call frames (`MAX_CALL_FRAME_STACK_SIZE`) and 1000 stack values
/// (`MAX_STACK_SIZE`). The probe measures how deep a recursion goes and how many values an `unpack` pushes,
/// in the same shapes in each Kahlua, so the difference between the two recordings is the difference between
/// the two constants: `recursion depth` is 95 upstream and 995 in the game, and `stack values` 976 and 2976,
/// which puts the game's own constants at 1000 frames and 3000 values.
pub const MAX_FRAMES: usize = 1000;
pub const MAX_STACK: usize = 3000;

/// The behaviours the install's Kahlua answers with, where upstream answers otherwise.
///
/// Each one is what the probes recorded, `tests/parity/expected/*.pz.txt` beside the same probes'
/// `*.kahlua2.txt`:
///
/// - `numbers.pz.txt` has `minus zero divided` as `inf`, so negating zero answered positive zero; the same
///   collapse is why `tables.pz.txt` has one entry where upstream has two for 0.0 and -0.0, while a folded
///   `-0.0` constant stays its own key.
/// - `tables.pz.txt` has `rawset nil key` answering the table and `nil key write` succeeding.
/// - `os.pz.txt` has `date empty` as the empty string and `date trailing percent` as `%`.
/// - `coroutineerrors.pz.txt` is one line, `REFERENCE ERROR Internal Kahlua error - coroutine changed in
///   pcall`: the first error to leave a coroutine stopped the run, where the same probe's `*.kahlua2.txt`
///   records all nine of its cases.
pub const DIALECT: Dialect = Dialect {
    boxed_zero_is_positive: true,
    nil_key_ignored: true,
    tolerant_date_format: true,
    coroutine_error_halts: true,
    metatable_reads: true,
    pairs_snapshot: true,
    typed_table_names: true,
    tostring_writes_entries: true,
    token_function_names: true,
    java_error_messages: true,
};

/// What the install the profile was built from says about itself.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Build {
    /// The install this crate's differences were reproduced from: [`CHECKED_BUILD`].
    pub checked: &'static str,
    /// `_VERSION` as the profile's own environment reports it.
    pub kahlua_version: String,
    /// The `stdlib.lua` the profile loaded: its length in bytes and an FNV-1a hash of its bytes.
    pub stdlib_bytes: usize,
    pub stdlib_hash: u64,
    /// Whether that `stdlib.lua` is byte for byte the one the probes recorded.
    pub as_checked: bool,
}

/// An install a host can find without being told where it is.
///
/// `KAHLUA_PZ_GAME_DIR` first, then the folders Steam installs into on each platform. Only a folder holding
/// both `stdlib.lua` and `projectzomboid.jar` counts, so a leftover folder is not mistaken for an install.
pub fn find_game_dir() -> Option<std::path::PathBuf> {
    let mut candidates = Vec::new();
    if let Some(named) = std::env::var_os("KAHLUA_PZ_GAME_DIR") {
        candidates.push(std::path::PathBuf::from(named));
    }
    if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) {
        for steam in [
            home.join(".local/share/Steam"),
            home.join(".steam/steam"),
            home.join("Library/Application Support/Steam"),
        ] {
            candidates.push(steam.join("steamapps/common/ProjectZomboid/projectzomboid"));
            candidates.push(steam.join("steamapps/common/ProjectZomboid"));
        }
    }
    for drive in ["C:/Program Files (x86)/Steam", "C:/Program Files/Steam"] {
        candidates.push(std::path::PathBuf::from(drive).join("steamapps/common/ProjectZomboid"));
    }
    candidates
        .into_iter()
        .find(|dir| dir.join("stdlib.lua").is_file() && dir.join("projectzomboid.jar").is_file())
}

/// The game's Kahlua: a state whose environment is the one the install has.
///
/// `game_dir` is the folder that holds `projectzomboid.jar` and `stdlib.lua`.
pub fn profile(game_dir: &Path) -> Result<Lua, Error> {
    profile_build(game_dir).map(|(lua, _)| lua)
}

/// [`profile`], and what the install it was built from says about itself.
pub fn profile_build(game_dir: &Path) -> Result<(Lua, Build), Error> {
    let path = game_dir.join("stdlib.lua");
    let source =
        std::fs::read_to_string(&path).map_err(|error| Error::runtime(format!("{}: {error}", path.display())))?;

    let mut lua = Lua::new_bare();
    lua.set_call_limits(MAX_FRAMES, MAX_STACK);
    lua.set_dialect(DIALECT);
    natives::register(&mut lua)?;
    // The install's Kahlua reports the unreplaced placeholders of se.krka.kahlua.Version, which
    // `globals.pz.txt` records; the core carries the text a release build would have produced.
    let version = Value::Str(lua.heap_mut().intern(CHECKED_KAHLUA_VERSION)?);
    lua.set_global("_VERSION", version)?;
    // The install's own stdlib.lua, in place of the one upstream embeds.
    let chunk = lua.load(&source, "stdlib.lua")?;
    lua.call(chunk, &[])?;

    let version = match lua.get_global("_VERSION") {
        Value::Str(text) => lua.heap().string(text).to_utf8_lossy(),
        _ => String::new(),
    };
    let hash = fnv1a(source.as_bytes());
    let build = Build {
        checked: CHECKED_BUILD,
        kahlua_version: version,
        stdlib_bytes: source.len(),
        stdlib_hash: hash,
        as_checked: source.len() == CHECKED_STDLIB_BYTES && hash == CHECKED_STDLIB_HASH,
    };
    Ok((lua, build))
}

/// FNV-1a over the bytes, so an install's `stdlib.lua` has a name a host can compare without a hash crate.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hash_is_fnv_1a() {
        // The published FNV-1a 64 test vectors.
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn an_install_without_a_stdlib_is_an_error() {
        let Err(error) = profile(Path::new("/no/such/install")) else {
            panic!("there is no install at /no/such/install");
        };
        assert!(error.to_string().contains("stdlib.lua"), "{error}");
    }
}
