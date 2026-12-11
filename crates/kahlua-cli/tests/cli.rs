//! The built `kahlua` binary, run the way a lab runs it.
//!
//! Check successful runs, script errors, limits and rejected arguments against the real process.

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

fn readerless_pipe() -> Stdio {
    // Let a harmless invocation own the read end, then wait for it to close before
    // running the test. This creates a broken pipe without raw descriptors or a race.
    let mut reader = Command::new(KAHLUA)
        .arg("--help")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("create the output test pipe");
    let writer = reader.stdin.take().expect("own the pipe's writer");
    assert!(reader.wait().expect("reap the pipe's reader").success());
    Stdio::from(writer)
}

fn kahlua_with_readerless_stderr(args: &[&str]) -> Output {
    Command::new(KAHLUA)
        .args(args)
        .stderr(readerless_pipe())
        .output()
        .expect("run the kahlua binary with readerless stderr")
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
fn string_reverse_keeps_existing_utf16_pairs_together_next_to_lone_surrogates() {
    // Print code units, not the string itself: host UTF-8 output replaces lone surrogates.
    let script = r#"
        local function show(label, text)
            local reversed = text:reverse()
            local units = {}
            for i = 1, #reversed do
                units[i] = tostring(string.byte(reversed, i))
            end
            print(label, table.concat(units, ','))
        end
        local face = string.char(55357, 56832)
        local rocket = string.char(55357, 56960)
        local low = string.char(56323)
        local sliced_high = string.char(81, 55298, 56323):sub(2, 2)
        show('empty', '')
        show('ascii', 'abc')
        show('two pairs', face .. rocket)
        show('pair before lone low', face .. low)
        show('pair after sliced high', sliced_high .. face)
        show('lone high', sliced_high)
        show('new pair', low .. sliced_high)
    "#;
    let output = kahlua(&["-e", script]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        // The upstream Kahlua2 runner obtains these units with Java's StringBuffer.reverse.
        concat!(
            "empty\t\n",
            "ascii\t99,98,97\n",
            "two pairs\t55357,56960,55357,56832\n",
            "pair before lone low\t56323,55357,56832\n",
            "pair after sliced high\t55357,56832,55298\n",
            "lone high\t55298\n",
            "new pair\t55298,56323\n",
        )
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
fn a_short_positive_deadline_cannot_miss_a_finite_script() {
    // The same small, finite workload must complete without a limit, but cannot sneak
    // through a gap between worker setup and a watchdog's next poll after the cutoff.
    let script = "local s=0 for i=1,5000 do s=s+i end print('completed',s)";
    for options in [&[][..], &["--deadline", "60"][..]] {
        let mut args = vec!["-e", script];
        args.extend_from_slice(options);
        let output = bounded_kahlua(&args);
        assert_eq!(code(&output), 0, "{}", stderr(&output));
        assert_eq!(stdout(&output), "completed\t12502500\n");
    }

    // Test a positive, one-microsecond cutoff rather than depending on how zero is interpreted.
    // Assert only the terminal result, not a scheduling-dependent wall time or instruction count.
    let output = bounded_kahlua(&["-e", script, "--deadline", "0.000001"]);
    assert_eq!(
        code(&output),
        2,
        "stdout: {:?}; stderr: {}",
        stdout(&output),
        stderr(&output)
    );
    assert!(output.stdout.is_empty(), "{}", stdout(&output));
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

#[cfg(unix)]
fn symlinked_require_script(dir: &Path) -> (PathBuf, PathBuf) {
    let script = write(dir, "actual/main.lua", "print(require('beside'))");
    write(dir, "actual/beside.lua", "return 'physical sibling'");
    let link = dir.join("launcher/entry.lua");
    std::fs::create_dir(link.parent().unwrap()).expect("a folder for the script symlink");
    std::os::unix::fs::symlink("../actual/main.lua", &link).expect("a relative script symlink");
    (script, link)
}

#[cfg(unix)]
#[test]
fn require_finds_the_script_sibling_from_a_direct_or_symlinked_entry() {
    let dir = workspace("require-script-symlink");
    let (script, link) = symlinked_require_script(&dir);
    for entry in [script, link] {
        let output = kahlua(&["run", entry.to_str().unwrap()]);
        assert_eq!(code(&output), 0, "{}: {}", entry.display(), stderr(&output));
        assert_eq!(stdout(&output), "physical sibling\n");
    }
}

#[cfg(unix)]
#[test]
fn require_keeps_explicit_roots_before_the_script_symlinks_target_folder() {
    let dir = workspace("require-script-symlink-roots");
    let (_, link) = symlinked_require_script(&dir);
    write(&dir, "launcher/beside.lua", "return 'lexical decoy'");
    write(&dir, "explicit/beside.lua", "return 'explicit root'");

    let link = link.to_str().unwrap();
    let root = dir.join("explicit");
    let output = kahlua(&["run", link, "--root", root.to_str().unwrap()]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(stdout(&output), "explicit root\n");

    let output = kahlua(&["run", link]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(stdout(&output), "physical sibling\n");
}

#[test]
fn claim_distinguishes_exact_lua_string_names() {
    let output = kahlua(&[
        "-e",
        "local a, b, c = string.char(55296), string.char(55297), string.char(65533)
         print(a == b, b == c)
         print(claim(a), claim(b), claim(c), claim(a), claim(b), claim(c))
         print(claim('oak'), claim(string.char(111, 97, 107)))
         print(claim(string.char(55357, 56328)), claim(string.char(55357) .. string.char(56328)))",
    ]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "false\tfalse\ntrue\ttrue\ttrue\tfalse\tfalse\tfalse\ntrue\tfalse\ntrue\tfalse\n"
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
        let help = stdout(&output);
        assert!(help.starts_with("usage: kahlua run"), "{flag}");
        assert!(help.contains("1 the script file could not be read"), "{flag}");
        assert!(help.contains("3 a worker panicked or could not start"), "{flag}");
        assert!(help.contains("per-worker instruction budget, checked at VM checkpoints"), "{flag}");
        assert!(help.contains("the count can stop at the budget before the script stops"), "{flag}");
        assert_eq!(stderr(&output), "");
    }
}

#[test]
fn help_preserves_success_when_stdout_is_closed() {
    for flag in ["--help", "-h"] {
        let output = Command::new(KAHLUA)
            .arg(flag)
            .stdout(readerless_pipe())
            .output()
            .expect("run help with readerless stdout");
        assert_eq!(code(&output), 0, "{flag}: {}", stderr(&output));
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

#[test]
fn a_closed_stderr_pipe_preserves_stdout_and_exit_codes() {
    let missing = workspace("closed-stderr").join("missing.lua");
    let finite_loop = "print('before-limit') local n = 0 for i = 1, 4096 do n = n + i end print(n)";
    for (args, expected_code, expected_stdout) in [
        (&["-e", "print('with stats')", "--stats"][..], 0, "with stats\n"),
        (
            &["-e", "print('block start') print('block end')", "--workers", "2"][..],
            0,
            "block start\nblock end\nblock start\nblock end\n",
        ),
        (&["-e", "print('before-error') error('fixture error')"][..], 1, "before-error\n"),
        (&["-e", finite_loop, "--instructions", "1000"][..], 2, "before-limit\n"),
        (&["run", missing.to_str().unwrap()][..], 1, ""),
        (&["-e"][..], 64, ""),
    ] {
        let output = kahlua_with_readerless_stderr(args);
        assert_eq!(
            (output.status.code(), stdout(&output).as_str()),
            (Some(expected_code), expected_stdout),
            "{args:?} with no stderr reader"
        );
    }
}

// Private native Linux Steam layouts; no installed game or client needed.
#[cfg(target_os = "linux")]
mod steam_discovery {
    use super::*;
    use std::fs;

    fn register(primary: &Path, header: &str, entries: &str) {
        write(
            primary,
            "steamapps/libraryfolders.vdf",
            &format!("\"{header}\"\n{{\n{entries}\n}}\n"),
        );
    }

    fn run(home: &Path, named: Option<&Path>, explicit: Option<&Path>) -> Output {
        let mut cli = Command::new(KAHLUA);
        cli.args(["-e", "print(fixture)", "--profile", "pz"])
            .current_dir(home)
            .env("HOME", home)
            .env_remove("KAHLUA_PZ_GAME_DIR");
        if let Some(dir) = named {
            cli.env("KAHLUA_PZ_GAME_DIR", dir);
        }
        if let Some(dir) = explicit {
            cli.arg("--game").arg(dir);
        }
        cli.output().expect("run the built kahlua binary")
    }

    fn install(library: &Path, nested: bool, name: &str) -> PathBuf {
        let mut dir = library.join("steamapps/common/ProjectZomboid");
        if nested {
            dir.push("projectzomboid");
        }
        // The jar is only a discovery marker. The runtime must actually read this stdlib.
        write(&dir, "projectzomboid.jar", "");
        write(&dir, "stdlib.lua", &format!("fixture = '{name}'"));
        dir
    }

    fn quoted(path: &Path) -> String {
        let path = path.to_str().unwrap().replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{path}\"")
    }

    fn entry(index: u8, path: &Path) -> String {
        format!(
            "\t\"{index}\" {{ \"path\" {} \"apps\" {{ \"108600\" \"1\" }} }}",
            quoted(path)
        )
    }

    fn returned(output: Output, name: &str) {
        assert_eq!(code(&output), 0, "{}", stderr(&output));
        assert_eq!(stdout(&output), format!("{name}\n"));
    }

    fn not_found(output: Output) {
        assert_eq!(code(&output), 64, "{}", stderr(&output));
        assert!(stderr(&output).contains("KAHLUA_PZ_GAME_DIR"), "{}", stderr(&output));
        assert!(output.stdout.is_empty());
    }

    #[test]
    fn finds_a_registered_secondary_library_and_skips_incomplete_installs() {
        let dir = workspace("steam-secondary");
        let primary = dir.join(".local/share/Steam");
        let stale = dir.join("stale");
        let stale_game = install(&stale, false, "not a complete install");
        fs::remove_file(stale_game.join("projectzomboid.jar")).unwrap();
        let actual = dir.join("External Steam Library");
        let desktop = [entry(0, &primary), entry(1, &stale), entry(2, &actual)].join("\n");
        // Valve's Proton writes this mixed-case header with just a path in each numbered entry.
        let minimal = format!("\"1\" {{ \"path\" {} }}", quoted(&actual));
        for (nested, header, entries) in [(false, "libraryfolders", &desktop), (true, "LibraryFolders", &minimal)] {
            register(&primary, header, entries);
            let game = install(&actual, nested, "secondary");
            returned(run(&dir, None, None), "secondary");
            fs::remove_dir_all(game).unwrap();
        }
    }

    #[test]
    fn explicit_then_named_then_default_installs_take_precedence_over_registration() {
        let dir = workspace("steam-precedence");
        let primary = dir.join(".local/share/Steam");
        let secondary = dir.join("secondary");
        install(&secondary, true, "secondary");
        register(&primary, "libraryfolders", &entry(1, &secondary));
        install(&primary, false, "default");
        let named = install(&dir.join("named"), false, "environment");
        let explicit = install(&dir.join("explicit"), false, "flag");

        returned(run(&dir, None, None), "default");
        returned(run(&dir, Some(&named), None), "environment");
        returned(run(&dir, Some(&named), Some(&explicit)), "flag");
    }

    #[test]
    fn unrelated_paths_and_a_malformed_index_do_not_register_libraries() {
        let dir = workspace("steam-unrelated");
        let primary = dir.join(".local/share/Steam");
        let unrelated = dir.join("a real layout but not registered");
        install(&unrelated, false, "wrong");
        let path = quoted(&unrelated);
        register(
            &primary,
            "libraryfolders",
            &format!(
                "\"0\" {{ \"path\" {} \"apps\" {{ \"path\" {path} }} }}\n\"metadata\" {{ \"path\" {path} }}",
                quoted(&primary),
            ),
        );
        not_found(run(&dir, None, None));

        let index = primary.join("steamapps/libraryfolders.vdf");
        fs::write(index, "\"libraryfolders\" { \"1\" { \"path\" \"unfinished").unwrap();
        not_found(run(&dir, None, None));
        install(&primary, false, "still available");
        returned(run(&dir, None, None), "still available");
    }

    #[test]
    fn a_usable_primary_index_takes_precedence_over_the_config_mirror() {
        let dir = workspace("steam-mirror");
        let primary = dir.join(".local/share/Steam");
        let actual = dir.join("library named only by config");
        install(&actual, true, "from the mirror");
        write(
            &primary,
            "config/libraryfolders.vdf",
            &format!("\"libraryfolders\" {{ {} }}", entry(1, &actual)),
        );
        returned(run(&dir, None, None), "from the mirror"); // no primary index
        let index = write(&primary, "steamapps/libraryfolders.vdf", "\"libraryfolders\" {");
        returned(run(&dir, None, None), "from the mirror"); // malformed primary index
        fs::remove_file(&index).unwrap();
        fs::create_dir(&index).unwrap();
        returned(run(&dir, None, None), "from the mirror"); // unreadable as a regular file
        fs::remove_dir(&index).unwrap();
        for entries in [String::new(), entry(1, &dir.join("old library"))] {
            register(&primary, "libraryfolders", &entries);
            not_found(run(&dir, None, None)); // valid primary: don't resurrect a removed library
        }
    }
}
