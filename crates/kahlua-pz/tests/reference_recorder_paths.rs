//! Exercises the reference recorder's path handling, not Java or game parity.
#![cfg(unix)]

use std::fs::{self, DirBuilder};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

const PREVIOUS: &str = "previous recording\n";
const GAME: &str = "game files";
const DEFAULT_JAVA: &str = "game files/jre64/bin/java";
const OVERRIDE_JAVA: &str = "other runtime/java";
const JAVAC_SPY: &str = r#"#!/bin/sh
set -eu
while [ "$1" != -cp ]; do shift; done
[ -f "$2" ]
"#;
const JAVA_SPY: &str = r#"set -eu
[ -f stdlib.lua ]
[ "$1" = -Duser.timezone=UTC ]
[ "$2" = -cp ]
[ -f "${3##*:}" ] || { printf "unresolved fixture JAR: %s\n" "${3##*:}" >&2; exit 78; }
[ "$4" = ReferenceRunner ]
[ -f "$5" ]
"#;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "kahlua-reference-recorder-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Self(path),
                Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("could not create reference fixture: {err}"),
            }
        }
    }

    fn write(&self, path: &str, data: &[u8]) -> PathBuf {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
        path
    }

    fn executable(&self, path: &str, program: &str) {
        let path = self.write(path, program.as_bytes());
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Copy)]
enum Runtime {
    Default,
    AbsoluteOverride,
    RelativeOverride,
}

fn record(relative_game: bool, runtime: Runtime, guarded: bool) {
    let fixture = Fixture::new();
    let root = fs::canonicalize(&fixture.0).unwrap();
    let recorder = fixture.write(
        "recorder/tools/reference/regenerate-parity-expected.sh",
        include_bytes!("../../../tools/reference/regenerate-parity-expected.sh"),
    );
    let expected = fixture.write("recorder/tests/parity/expected/probe.pz.txt", PREVIOUS.as_bytes());
    fixture.write("recorder/tests/parity/probe.lua", b"-- synthetic recorder probe\n");
    fixture.write("game files/stdlib.lua", b"-- marker for game working directory\n");
    fixture.write("game files/projectzomboid.jar", b"synthetic classpath marker\n");
    fixture.executable("javac", JAVAC_SPY);
    let default_output = "default runtime fixture";
    let override_output = "override runtime fixture";
    let code = if guarded { 75 } else { 0 };
    fixture.executable(
        DEFAULT_JAVA,
        &format!("#!/bin/sh\n{JAVA_SPY}printf '%s\\n' '{default_output}'\nexit {code}\n"),
    );
    fixture.executable(
        OVERRIDE_JAVA,
        &format!("#!/bin/sh\n{JAVA_SPY}printf '%s\\n' '{override_output}'\nexit {code}\n"),
    );
    fs::create_dir(root.join("tmp")).unwrap();
    let mut cmd = Command::new("bash");
    cmd.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("TMPDIR", root.join("tmp"))
        .env("JAVAC", root.join("javac"))
        .env(
            "GAME_DIR",
            if relative_game {
                PathBuf::from(GAME)
            } else {
                root.join(GAME)
            },
        )
        .current_dir(&root)
        .arg(recorder)
        .arg("probe");
    match runtime {
        Runtime::Default => (),
        Runtime::AbsoluteOverride => {
            cmd.env("GAME_JAVA", root.join(OVERRIDE_JAVA));
        }
        Runtime::RelativeOverride => {
            cmd.env("GAME_JAVA", OVERRIDE_JAVA);
        }
    }
    let result = match cmd.output() {
        Ok(result) => result,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            println!("NOT RUN (Bash is unavailable for the reference recorder fixture)");
            return;
        }
        Err(err) => panic!("could not invoke the reference recorder: {err}"),
    };
    assert_eq!(fs::read_dir(expected.parent().unwrap()).unwrap().count(), 1);
    assert_eq!(fs::read_dir(root.join("tmp")).unwrap().count(), 0);

    let actual = fs::read_to_string(expected).unwrap();
    if !result.status.success() {
        assert_eq!(actual, PREVIOUS, "a rejected run changed the recording");
    }
    assert_eq!(
        result.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    if !guarded {
        let wanted = match runtime {
            Runtime::Default => default_output,
            _ => override_output,
        };
        assert_eq!(actual, format!("{wanted}\n"));
    }
}

#[test]
fn relative_game_directory_uses_its_default_java() {
    record(true, Runtime::Default, false);
}

#[test]
fn relative_game_directory_resolves_jar_for_absolute_java() {
    record(true, Runtime::AbsoluteOverride, false);
}

#[test]
fn relative_override_is_resolved_before_entering_the_game_directory() {
    record(false, Runtime::RelativeOverride, false);
}

#[test]
fn absolute_game_and_java_paths_still_run() {
    record(false, Runtime::AbsoluteOverride, false);
}

#[test]
fn guard_exit_keeps_the_existing_recording() {
    record(false, Runtime::Default, true);
}
