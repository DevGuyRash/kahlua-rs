//! Exercises the reference recorder's path handling, not Java or game parity.
#![cfg(unix)]

use std::fs::{self, DirBuilder};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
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

    fn recorder(&self, suffix: &str) -> (Command, PathBuf) {
        let root = fs::canonicalize(&self.0).unwrap();
        let script = self.write(
            "recorder/tools/reference/regenerate-parity-expected.sh",
            include_bytes!("../../../tools/reference/regenerate-parity-expected.sh"),
        );
        let output = self.write(
            &format!("recorder/tests/parity/expected/probe.{suffix}.txt"),
            PREVIOUS.as_bytes(),
        );
        self.write("recorder/tests/parity/probe.lua", b"-- synthetic recorder probe\n");
        fs::create_dir(root.join("tmp")).unwrap();
        let mut cmd = Command::new("bash");
        cmd.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("TMPDIR", root.join("tmp"))
            .env("JAVAC", root.join("javac"))
            .current_dir(&root)
            .arg(script)
            .arg("probe");
        (cmd, output)
    }

    fn run_recorder(&self, mut cmd: Command, expected: &Path, code: i32) -> Option<String> {
        let result = match cmd.output() {
            Ok(result) => result,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                println!("NOT RUN (Bash is unavailable for the reference recorder fixture)");
                return None;
            }
            Err(err) => panic!("could not invoke the reference recorder: {err}"),
        };
        assert_eq!(fs::read_dir(expected.parent().unwrap()).unwrap().count(), 1);
        assert_eq!(fs::read_dir(self.0.join("tmp")).unwrap().count(), 0);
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
        Some(actual)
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
    let (mut cmd, expected) = fixture.recorder("pz");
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
    cmd.env(
        "GAME_DIR",
        if relative_game {
            PathBuf::from(GAME)
        } else {
            root.join(GAME)
        },
    );
    match runtime {
        Runtime::Default => (),
        Runtime::AbsoluteOverride => {
            cmd.env("GAME_JAVA", root.join(OVERRIDE_JAVA));
        }
        Runtime::RelativeOverride => {
            cmd.env("GAME_JAVA", OVERRIDE_JAVA);
        }
    }
    let Some(actual) = fixture.run_recorder(cmd, &expected, code) else {
        return;
    };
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

const UPSTREAM_JAVAC_SPY: &str = r#"#!/bin/sh
set -eu
while [ "$1" != -cp ]; do shift; done
cp=$2
while :; do
    entry=${cp%%:*}
    [ -d "${entry:-.}" ]
    case $cp in *:*) cp=${cp#*:} ;; *) break ;; esac
done
"#;
const UPSTREAM_JAVA_SPY: &str = r#"#!/bin/sh
set -eu
[ -f tools/reference/regenerate-parity-expected.sh ]
[ "$1" = -Duser.timezone=UTC ]
[ "$2" = -cp ]
[ -d "${3%%:*}" ]
[ "$4" = ReferenceRunner ]
[ -f "$5" ]
cp=${3#*:}
printf '%s\n' "$cp" > "$FIXTURE_OBSERVED_CP"
while :; do
    entry=${cp%%:*}
    if [ -f "${entry:-.}/probe-resource" ]; then
        cat "${entry:-.}/probe-resource"
        exit 0
    fi
    case $cp in *:*) cp=${cp#*:} ;; *) exit 1 ;; esac
done
"#;

enum Upstream {
    Mixed,
    EmptyEntries,
    Absolute,
}

fn record_upstream(kind: Upstream) {
    let fixture = Fixture::new();
    let root = fs::canonicalize(&fixture.0).unwrap();
    let caller = root.join("caller");
    let classes = caller.join("compiled classes");
    let resources = caller.join("lua resources");
    let absolute = root.join("absolute path");
    let (mut cmd, output) = fixture.recorder("kahlua2");
    fixture.write("caller/probe-resource", b"caller\n");
    fixture.write("caller/compiled classes/probe-resource", b"caller classes\n");
    fixture.write("caller/lua resources/probe-resource", b"caller resources\n");
    fixture.write("absolute path/probe-resource", b"absolute entry\n");
    fixture.write("recorder/probe-resource", b"wrong source-root cwd\n");
    fixture.write(
        "recorder/compiled classes/probe-resource",
        b"wrong source-root classes\n",
    );
    fixture.executable("javac", UPSTREAM_JAVAC_SPY);
    fixture.executable("java", UPSTREAM_JAVA_SPY);

    let relative_classes = Path::new("compiled classes");
    let relative_resources = Path::new("lua resources");
    let empty = Path::new("");
    let (input_cp, wanted_cp, wanted_output): (&[&Path], &[&Path], &str) = match kind {
        Upstream::Mixed => (
            &[relative_classes, &absolute, relative_resources],
            &[&classes, &absolute, &resources],
            "caller classes\n",
        ),
        Upstream::EmptyEntries => (
            &[empty, relative_classes, empty, &absolute, relative_resources, empty],
            &[&caller, &classes, &caller, &absolute, &resources, &caller],
            "caller\n",
        ),
        Upstream::Absolute => (
            &[&absolute, &classes, &resources],
            &[&absolute, &classes, &resources],
            "absolute entry\n",
        ),
    };
    let observed = root.join("observed-classpath");
    cmd.current_dir(&caller)
        .env("JAVA", root.join("java"))
        .env("UPSTREAM_CP", std::env::join_paths(input_cp).unwrap())
        .env("FIXTURE_OBSERVED_CP", &observed);
    let Some(actual) = fixture.run_recorder(cmd, &output, 0) else {
        return;
    };
    assert_eq!(actual, wanted_output, "selected the wrong classpath resource");
    let expected = std::env::join_paths(wanted_cp).unwrap();
    let mut expected_bytes = std::os::unix::ffi::OsStrExt::as_bytes(expected.as_os_str()).to_vec();
    expected_bytes.push(b'\n');
    assert_eq!(fs::read(observed).unwrap(), expected_bytes);
}

#[test]
fn upstream_mixed_classpath_uses_the_callers_resources_in_order() {
    record_upstream(Upstream::Mixed);
}

#[test]
fn upstream_empty_classpath_entries_preserve_the_callers_directory() {
    record_upstream(Upstream::EmptyEntries);
}

#[test]
fn upstream_absolute_classpath_keeps_its_entry_order() {
    record_upstream(Upstream::Absolute);
}
