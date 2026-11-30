//! The game's own Kahlua as a judge: the command that runs a script in it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The command that runs `script` in the game's Kahlua through `tools/reference/ReferenceRunner.java`.
///
/// It never spawns: the caller runs it under its own machine guard, which is the only thing that knows whether
/// a JVM may start now. The classpath entries come first, then the install's `projectzomboid.jar`, and the
/// working directory is the install, because the game's Kahlua reads its `stdlib.lua` from there. The runner's
/// own globals are `require` (resolved against `roots`, then the script's folder), `ARGS`, `clock` and `claim`.
///
/// `workers` threads each run the whole script with an environment and an interpreter of their own, sharing
/// only `claim(name)`, which answers true to the first worker that asks for a name. One worker (the usual case)
/// runs on the main thread and claims everything.
///
/// The time zone is fixed to UTC, so a script that formats a local time gets the same answer wherever it runs.
pub fn command(
    java: &Path,
    classpath: &[PathBuf],
    game_dir: &Path,
    roots: &[PathBuf],
    script: &Path,
    args: &[String],
    workers: usize,
) -> Command {
    let mut entries: Vec<PathBuf> = classpath.to_vec();
    entries.push(game_dir.join("projectzomboid.jar"));
    let mut command = Command::new(java);
    command
        .current_dir(game_dir)
        .arg("-Duser.timezone=UTC")
        .arg(format!("-Dkahlua.workers={}", workers.max(1)))
        .arg("-cp")
        .arg(join(&entries))
        .arg("ReferenceRunner")
        .arg(script);
    for root in roots {
        command.arg("--root").arg(root);
    }
    command.arg("--");
    for arg in args {
        command.arg(arg);
    }
    command.env("TZ", "UTC");
    command
}

/// The platform's classpath separator between the entries, without needing them to be valid UTF-8.
fn join(entries: &[PathBuf]) -> OsString {
    let separator = if cfg!(windows) { ";" } else { ":" };
    let mut joined = OsString::new();
    for (i, entry) in entries.iter().enumerate() {
        if i > 0 {
            joined.push(separator);
        }
        joined.push(entry);
    }
    joined
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_names_the_runner_the_classpath_and_the_roots() {
        let command = command(
            Path::new("/usr/bin/java"),
            &[PathBuf::from("/build/runner")],
            Path::new("/games/pz"),
            &[PathBuf::from("/mod/media/lua/shared")],
            Path::new("/probes/numbers.lua"),
            &["first".to_owned(), "second".to_owned()],
            3,
        );
        let arguments: Vec<_> = command.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(
            arguments,
            [
                "-Duser.timezone=UTC",
                "-Dkahlua.workers=3",
                "-cp",
                if cfg!(windows) {
                    "/build/runner;/games/pz/projectzomboid.jar"
                } else {
                    "/build/runner:/games/pz/projectzomboid.jar"
                },
                "ReferenceRunner",
                "/probes/numbers.lua",
                "--root",
                "/mod/media/lua/shared",
                "--",
                "first",
                "second",
            ]
        );
        assert_eq!(command.get_program(), "/usr/bin/java");
        assert_eq!(command.get_current_dir(), Some(Path::new("/games/pz")));
    }

    #[test]
    fn no_workers_still_means_one() {
        let command = command(
            Path::new("java"),
            &[],
            Path::new("/games/pz"),
            &[],
            Path::new("probe.lua"),
            &[],
            0,
        );
        let arguments: Vec<_> = command.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(arguments.contains(&"-Dkahlua.workers=1".to_owned()), "{arguments:?}");
    }
}
