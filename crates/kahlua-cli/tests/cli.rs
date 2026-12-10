//! The built `kahlua` binary, run the way a lab runs it.
//!
//! Every exit code the embedding API promises is checked here against a real process: 0 a script
//! that returned, 1 one that raised, 2 each limit, 3 a worker that panicked, and 64 arguments the
//! binary refuses.

use std::{
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

const KAHLUA: &str = env!("CARGO_BIN_EXE_kahlua");

/// A folder of this test's own, under the target directory so nothing outside it is written.
fn workspace(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a folder for the test");
    dir
}

fn write(dir: &Path, name: &str, source: &str) -> PathBuf {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("a folder for the script");
    }
    std::fs::write(&path, source).expect("write the script");
    path
}

fn kahlua(args: &[&str]) -> Output {
    Command::new(KAHLUA).args(args).output().expect("run the kahlua binary")
}

// These watchdog tests can leave the process waiting forever if workers miss an interrupt or
// the watchdog misses completion. This generous guard is for liveness, not a timing benchmark;
// output from their tiny scripts fits in both pipes until the process exits.
fn bounded_kahlua(args: &[&str]) -> Output {
    let mut child = Command::new(KAHLUA)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run the kahlua binary");
    let started = Instant::now();
    while child.try_wait().expect("poll the kahlua binary").is_none() {
        if started.elapsed() >= Duration::from_secs(15) {
            let _ = child.kill();
            let output = child.wait_with_output().expect("reap the stalled kahlua binary");
            panic!("deadline run did not exit: {args:?}; stderr: {}", stderr(&output));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().expect("collect the kahlua output")
}

fn code(output: &Output) -> i32 {
    output
        .status
        .code()
        .expect("the binary exited rather than being killed")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_script_that_returns_prints_its_lines_and_exits_zero() {
    let dir = workspace("returns");
    let script = write(
        &dir,
        "hello.lua",
        "print('one') print('two', 3) print(#ARGS, ARGS[1], ARGS[2])",
    );
    let output = kahlua(&["run", script.to_str().unwrap(), "--", "a", "b"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(stdout(&output), "one\ntwo\t3\n2\ta\tb\n");
}

#[test]
fn a_chunk_on_the_command_line_runs_and_is_positioned_by_its_own_text() {
    let output = kahlua(&["-e", "print(clock() >= 0) print(claim('mine'))"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(stdout(&output), "true\ntrue\n");

    // No name means Kahlua's own `loadstring(source)` naming for the compile error's position.
    let output = kahlua(&["-e", "print("]);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).starts_with("[string \"print(\"]:1:"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_raised_error_exits_one_and_reports_the_message() {
    let dir = workspace("raises");
    let script = write(&dir, "bad.lua", "print('before')\nerror('the script said no')\n");
    let output = kahlua(&["run", script.to_str().unwrap()]);
    assert_eq!(code(&output), 1);
    assert_eq!(stdout(&output), "before\n", "what it printed first still comes out");
    assert!(stderr(&output).contains("the script said no"), "{}", stderr(&output));
    assert!(stderr(&output).contains("at bad.lua:2"), "{}", stderr(&output));
}

#[test]
fn a_script_that_is_not_there_exits_one() {
    let output = kahlua(&["run", "no-such-script.lua"]);
    assert_eq!(code(&output), 1);
    assert!(stderr(&output).contains("no-such-script.lua"), "{}", stderr(&output));
}

#[test]
fn the_instruction_limit_exits_two() {
    let dir = workspace("instructions");
    let script = write(
        &dir,
        "spin.lua",
        "print('spinning') local n = 0 while true do n = n + 1 end",
    );
    let output = kahlua(&["run", script.to_str().unwrap(), "--instructions", "50000"]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    assert_eq!(stdout(&output), "spinning\n");
    assert!(
        stderr(&output).contains("instruction limit exceeded"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn the_memory_limit_exits_two() {
    let dir = workspace("memory");
    let script = write(
        &dir,
        "greedy.lua",
        "print('growing') local t = {} local i = 1 while true do t[i] = i i = i + 1 end",
    );
    // Enough for the environment, not enough for a table without end.
    let output = kahlua(&["run", script.to_str().unwrap(), "--memory", "2000000"]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    assert_eq!(stdout(&output), "growing\n");
    assert!(stderr(&output).contains("not enough memory"), "{}", stderr(&output));
}

#[test]
fn the_deadline_interrupts_and_exits_two() {
    let dir = workspace("deadline");
    let script = write(&dir, "forever.lua", "print('waiting') while true do end");
    let output = bounded_kahlua(&["run", script.to_str().unwrap(), "--deadline", "0.2"]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    assert_eq!(stdout(&output), "waiting\n");
    assert!(stderr(&output).contains("interrupted"), "{}", stderr(&output));
}

#[test]
fn completed_workers_do_not_wait_for_a_distant_deadline() {
    let output = bounded_kahlua(&["-e", "print('done')", "--workers", "3", "--deadline", "3600"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(stdout(&output), "done\ndone\ndone\n");
}

#[test]
fn an_expired_deadline_interrupts_every_worker() {
    let output = bounded_kahlua(&["-e", "while true do end", "--workers", "4", "--deadline", "0"]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    assert!(output.stdout.is_empty());
    let errors = stderr(&output);
    for worker in 0..4 {
        assert!(errors.contains(&format!("worker {worker}: interrupted")), "{errors}");
    }
}

#[test]
fn require_searches_the_roots_in_order_and_then_the_scripts_own_folder() {
    let dir = workspace("require");
    write(&dir, "first/shared.lua", "return 'from first'");
    write(&dir, "second/shared.lua", "return 'from second'");
    write(&dir, "second/only.lua", "return 'from second'");
    write(&dir, "beside.lua", "return 'from beside the script'");
    write(&dir, "counted.lua", "runs = (runs or 0) + 1");
    let script = write(
        &dir,
        "main.lua",
        "print(require('shared')) print(require('only')) print(require('beside'))
         require('counted') require('counted') print(runs)",
    );
    let output = kahlua(&[
        "run",
        script.to_str().unwrap(),
        "--root",
        dir.join("first").to_str().unwrap(),
        "--root",
        dir.join("second").to_str().unwrap(),
    ]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(stdout(&output), "from first\nfrom second\nfrom beside the script\n1\n");

    let missing = write(&dir, "missing.lua", "require('nowhere')");
    let output = kahlua(&["run", missing.to_str().unwrap()]);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("module not found: nowhere"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn workers_share_only_claim_and_their_output_is_printed_in_worker_order() {
    let dir = workspace("workers");
    let script = write(
        &dir,
        "claimer.lua",
        "if claim('once') then print('claimed') else print('taken') end",
    );
    let output = kahlua(&["run", script.to_str().unwrap(), "--workers", "4"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let printed = stdout(&output);
    let lines: Vec<&str> = printed.lines().collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines.iter().filter(|line| **line == "claimed").count(), 1);
    assert!(
        stderr(&output).contains("4 workers"),
        "the buffering is said out loud: {}",
        stderr(&output)
    );
}

#[test]
fn arguments_the_binary_refuses_exit_sixty_four() {
    for args in [
        vec![],
        vec!["walk"],
        vec!["run"],
        vec!["-e"],
        vec!["-e", "print(1)", "--workers"],
        vec!["-e", "print(1)", "--workers", "none"],
        vec!["-e", "print(1)", "--workers", "0"],
        vec!["-e", "print(1)", "--deadline", "soon"],
        vec!["-e", "print(1)", "--profile", "lua51"],
        vec!["-e", "print(1)", "--game", "/games/pz"],
        vec!["-e", "print(1)", "--profile", "pz", "--game", "/games/pz", "--root"],
        vec!["-e", "print(1)", "--jit"],
    ] {
        let output = kahlua(&args);
        assert_eq!(code(&output), 64, "{args:?} should be refused: {}", stderr(&output));
        assert!(stderr(&output).contains("usage: kahlua"), "{args:?}");
    }
}

#[test]
fn asking_for_help_prints_the_usage_and_exits_zero() {
    for flag in ["--help", "-h"] {
        let output = kahlua(&[flag]);
        assert_eq!(code(&output), 0);
        assert!(stdout(&output).starts_with("usage: kahlua run"), "{flag}");
        assert_eq!(stderr(&output), "");
    }
}

/// `--profile pz` reads the install itself, so an install that is not there is the worker's error
/// rather than the upstream environment under another name.
#[test]
fn the_zomboid_profile_reads_the_install_it_is_given() {
    let dir = workspace("pz");
    let output = kahlua(&["-e", "print(1)", "--profile", "pz", "--game", dir.to_str().unwrap()]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    assert!(stderr(&output).contains("stdlib.lua"), "{}", stderr(&output));
    assert_eq!(stdout(&output), "", "nothing of the script ran");

    // An install the profile accepts is one holding its stdlib.lua; the state is then that one's,
    // not the embedded one's.
    write(&dir, "stdlib.lua", "function fromtheinstall() return 'yes' end");
    let output = kahlua(&[
        "-e",
        "print(fromtheinstall()) print(type(serialize))",
        "--profile",
        "pz",
        "--game",
        dir.to_str().unwrap(),
    ]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "yes\nnil\n",
        "the install's stdlib, not the embedded one"
    );
}

/// With no `--game`, kahlua-pz looks for an install itself, and says what to do when it finds none.
#[test]
fn the_zomboid_profile_finds_the_install_or_says_how_to_name_it() {
    let dir = workspace("pz-found");
    write(&dir, "stdlib.lua", "found = 'the named install'");
    std::fs::write(dir.join("projectzomboid.jar"), b"not really a jar").expect("write the jar");
    let output = Command::new(KAHLUA)
        .args(["-e", "print(found)", "--profile", "pz"])
        .env("KAHLUA_PZ_GAME_DIR", &dir)
        .output()
        .expect("run the kahlua binary");
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(stdout(&output), "the named install\n");

    let output = Command::new(KAHLUA)
        .args(["-e", "print(1)", "--profile", "pz"])
        .env("KAHLUA_PZ_GAME_DIR", dir.join("nowhere"))
        .env("HOME", dir.join("nowhere"))
        .output()
        .expect("run the kahlua binary");
    assert_eq!(code(&output), 64, "{}", stderr(&output));
    assert!(stderr(&output).contains("KAHLUA_PZ_GAME_DIR"), "{}", stderr(&output));
}

/// The game's own media/lua folders are roots too, after the ones given.
#[test]
fn the_zomboid_profile_adds_the_installs_media_lua_folders() {
    let dir = workspace("pz-roots");
    write(&dir, "stdlib.lua", "");
    write(&dir, "media/lua/shared/Mod/Thing.lua", "return 'from the install'");
    write(&dir, "mine/Mod/Thing.lua", "return 'from my root'");
    let script = write(&dir, "main.lua", "print(require('Mod/Thing'))");
    let output = kahlua(&[
        "run",
        script.to_str().unwrap(),
        "--profile",
        "pz",
        "--game",
        dir.to_str().unwrap(),
    ]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(stdout(&output), "from the install\n");

    let output = kahlua(&[
        "run",
        script.to_str().unwrap(),
        "--root",
        dir.join("mine").to_str().unwrap(),
        "--profile",
        "pz",
        "--game",
        dir.to_str().unwrap(),
    ]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(stdout(&output), "from my root\n", "a --root shadows the install");
}

#[test]
fn stats_report_the_instructions_a_worker_ran() {
    // `luac5.1 -l` lists eight instructions: four LOADK, FORPREP, ADD, FORLOOP and RETURN. Ten
    // iterations run ADD and FORLOOP ten times each, and FORLOOP once more to leave the loop.
    let output = kahlua(&["-e", "local s = 0 for i = 1, 10 do s = s + i end", "--stats"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let line = stderr(&output);
    assert!(
        line.contains("kahlua: worker 0: ") && line.contains(" s, 27 instructions"),
        "{line}"
    );
}
