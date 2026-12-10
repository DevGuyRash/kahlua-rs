//! `kahlua`: run Lua with kahlua-rs.
//!
//! One script in N states at once, in the upstream Kahlua environment plus the globals a lab runner
//! gives (`require` over the module roots, `ARGS`, `clock()` and `claim(name)`), under whatever
//! limits were asked for. Every worker goes through [`kahlua::pool`], so a single run and a
//! many-worker run see exactly the same environment.

use std::{
    ffi::OsString,
    io::Write,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use kahlua::{Error, ErrorKind, Lua, Script, WorkerResult, pool, runner};

const USAGE: &str = "\
usage: kahlua run <script> [options] [-- ARGS...]
       kahlua -e <chunk> [options] [-- ARGS...]

options:
  --root DIR          a folder `require` searches, in the order given; the script's own folder is
                      searched after them
  --workers N         run the script in N states at once (default 1). Workers share nothing but
                      `claim(name)`, which is true for the first worker to ask for a name
  --profile NAME      kahlua2 (the default), upstream Kahlua's own environment, or pz, the
                      environment a Project Zomboid install has
  --game DIR          the install `--profile pz` reads, and whose media/lua folders `require`
                      searches. Found on its own when it is left out
  --instructions N    stop a worker after N virtual machine instructions
  --memory BYTES      stop a worker when its live storage would pass BYTES
  --deadline SECONDS  interrupt every worker still running after SECONDS
  --stats             print each worker's wall time and virtual machine instructions to stderr

exit codes: 0 the script returned, 1 it raised an error, 2 a limit stopped it (instructions,
            memory, an interrupt or the deadline), 3 a worker panicked, 64 these arguments
";

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).peekable();
    if let Some("--help" | "-h") = args.peek().and_then(|arg| arg.to_str()) {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match parse(args) {
        Ok(options) => execute(&options),
        Err(message) => {
            eprintln!("kahlua: {message}\n\n{USAGE}");
            ExitCode::from(64)
        }
    }
}

/// What to run: a file, or a chunk given on the command line.
enum Source {
    Path(PathBuf),
    Chunk(String),
}

/// Which environment a worker gets.
enum Profile {
    Kahlua2,
    Zomboid { game: PathBuf },
}

struct Options {
    source: Source,
    roots: Vec<PathBuf>,
    workers: usize,
    profile: Profile,
    instructions: Option<u64>,
    memory: Option<usize>,
    deadline: Option<Duration>,
    stats: bool,
    args: Vec<String>,
}

fn parse(mut rest: impl Iterator<Item = OsString>) -> Result<Options, String> {
    let command = rest.next().ok_or("no command given")?;
    let source = match command.to_str().ok_or("command must be valid UTF-8")? {
        "run" => Source::Path(PathBuf::from(next(&mut rest, "run")?)),
        "-e" => Source::Chunk(next_text(&mut rest, "-e")?),
        other => return Err(format!("unknown command: {other}")),
    };
    let mut options = Options {
        source,
        roots: Vec::new(),
        workers: 1,
        profile: Profile::Kahlua2,
        instructions: None,
        memory: None,
        deadline: None,
        stats: false,
        args: Vec::new(),
    };
    let mut game = None;
    let mut profile = String::from("kahlua2");
    while let Some(arg) = rest.next() {
        let option = arg.to_str().ok_or("option name must be valid UTF-8")?;
        match option {
            "--root" => options.roots.push(PathBuf::from(next(&mut rest, option)?)),
            "--workers" => options.workers = number(&next_text(&mut rest, option)?, option)?,
            "--profile" => profile = next_text(&mut rest, option)?,
            "--game" => game = Some(PathBuf::from(next(&mut rest, option)?)),
            "--stats" => options.stats = true,
            "--instructions" => options.instructions = Some(number(&next_text(&mut rest, option)?, option)?),
            "--memory" => options.memory = Some(number(&next_text(&mut rest, option)?, option)?),
            "--deadline" => options.deadline = Some(seconds(&next_text(&mut rest, option)?)?),
            "--" => {
                for arg in rest {
                    options.args.push(
                        arg.into_string()
                            .map_err(|_| "script arguments after -- must be valid UTF-8")?,
                    );
                }
                break;
            }
            other => return Err(format!("unknown option: {other}")),
        }
    }
    if options.workers == 0 {
        return Err("--workers needs at least one worker".into());
    }
    options.profile = match (profile.as_str(), game) {
        ("kahlua2", None) => Profile::Kahlua2,
        ("kahlua2", Some(_)) => return Err("--game belongs to --profile pz".into()),
        ("pz", Some(game)) => Profile::Zomboid { game },
        // An install states where it is in no file, so kahlua-pz looks where one is usually put.
        ("pz", None) => match kahlua_pz::find_game_dir() {
            Some(game) => Profile::Zomboid { game },
            None => {
                return Err(
                    "--profile pz found no install: give --game DIR, or set KAHLUA_PZ_GAME_DIR to the folder \
                     holding projectzomboid.jar and stdlib.lua"
                        .into(),
                );
            }
        },
        (other, _) => return Err(format!("unknown profile: {other}")),
    };
    Ok(options)
}

fn next(rest: &mut impl Iterator<Item = OsString>, option: &str) -> Result<OsString, String> {
    rest.next().ok_or_else(|| format!("{option} needs a value"))
}

fn next_text(rest: &mut impl Iterator<Item = OsString>, option: &str) -> Result<String, String> {
    next(rest, option)?
        .into_string()
        .map_err(|_| format!("the value for {option} must be valid UTF-8"))
}

fn number<T: std::str::FromStr>(text: &str, option: &str) -> Result<T, String> {
    text.parse()
        .map_err(|_| format!("{option} needs a whole number, not {text}"))
}

fn seconds(text: &str) -> Result<Duration, String> {
    let seconds: f64 = text
        .parse()
        .map_err(|_| format!("--deadline needs a number of seconds, not {text}"))?;
    Duration::try_from_secs_f64(seconds).map_err(|_| format!("--deadline cannot be {text} seconds"))
}

fn execute(options: &Options) -> ExitCode {
    let (source, name) = match &options.source {
        Source::Path(path) => match std::fs::read_to_string(path) {
            Ok(source) => {
                let name = path.file_name().unwrap_or(path.as_os_str());
                (source, Some(name.to_string_lossy().into_owned()))
            }
            Err(error) => {
                eprintln!("kahlua: {}: {error}", path.display());
                return ExitCode::from(1);
            }
        },
        // A chunk from the command line has no name, so Kahlua positions its compile errors by its
        // own text, as `loadstring(source)` does.
        Source::Chunk(chunk) => (chunk.clone(), None),
    };
    let script = Script {
        source: &source,
        name: name.as_deref(),
    };

    let mut roots = options.roots.clone();
    // Then the install's own media/lua folders, in the order the game loads them, so a module a
    // --root holds shadows the game's own of that name.
    if let Profile::Zomboid { game } = &options.profile {
        roots.extend(kahlua_pz::game_roots(game));
    }
    // `require` searches the roots given first and the script's own folder after them, as the
    // reference runner's `roots.add(script.getParent())` does.
    if let Source::Path(path) = &options.source {
        let parent = path.parent().unwrap_or(Path::new(""));
        roots.push(if parent.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            parent.to_path_buf()
        });
    }
    let require = runner::Require::new(roots);

    // Every worker's interrupt flag, for the deadline to raise. A worker adds its own as it starts.
    let interrupts: Mutex<Vec<Arc<AtomicBool>>> = Mutex::new(Vec::new());
    let finished = AtomicBool::new(false);
    // The environment a worker starts from. A profile is a state of its own rather than something
    // added to one: the game's Kahlua loads the install's own stdlib.lua in place of the embedded one.
    let state = || match &options.profile {
        Profile::Kahlua2 => Ok(Lua::new()),
        Profile::Zomboid { game } => kahlua_pz::profile(game),
    };
    let setup = |lua: &mut Lua, _worker: usize| -> Result<(), Error> {
        require.register(lua)?;
        if let Some(limit) = options.instructions {
            lua.set_instruction_limit(limit);
        }
        if let Some(limit) = options.memory {
            lua.set_memory_limit(limit);
        }
        if options.deadline.is_some() {
            interrupts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(lua.interrupt_handle());
        }
        Ok(())
    };

    // One worker's lines go out as it prints them. Several workers would interleave theirs line by
    // line, so each worker's output is kept and printed as a block, in worker order, at the end.
    let streaming = options.workers == 1;
    let (watched, raised) = (&finished, &interrupts);
    let results = std::thread::scope(|scope| {
        if let Some(deadline) = options.deadline {
            scope.spawn(move || watchdog(deadline, watched, raised));
        }
        let results = pool::run_streaming(options.workers, state, setup, &script, &options.args, move |_, line| {
            if streaming {
                print_line(line);
            }
        });
        finished.store(true, Ordering::Relaxed);
        results
    });

    if !streaming {
        eprintln!(
            "kahlua: {} workers, so each worker's output is printed as a block, in worker order",
            options.workers
        );
        for (worker, result) in results.iter().enumerate() {
            eprintln!("kahlua: worker {worker}");
            for line in &result.lines {
                print_line(line);
            }
        }
    }
    if options.stats {
        for (worker, result) in results.iter().enumerate() {
            eprintln!(
                "kahlua: worker {worker}: {:.3} s, {} instructions",
                result.wall_time.as_secs_f64(),
                result.instructions
            );
        }
    }
    for (worker, result) in results.iter().enumerate() {
        if let Some(error) = &result.error {
            if streaming {
                eprintln!("{error}");
            } else {
                eprintln!("worker {worker}: {error}");
            }
        }
    }
    ExitCode::from(exit_code(&results))
}

/// Raises every worker's interrupt flag once the deadline has passed, and keeps raising it until the
/// run is over, so a worker that started late is interrupted too.
fn watchdog(deadline: Duration, finished: &AtomicBool, interrupts: &Mutex<Vec<Arc<AtomicBool>>>) {
    const SLICE: Duration = Duration::from_millis(20);
    let started = Instant::now();
    while !finished.load(Ordering::Relaxed) {
        let left = deadline.saturating_sub(started.elapsed());
        if left.is_zero() {
            for interrupt in interrupts.lock().unwrap_or_else(PoisonError::into_inner).iter() {
                interrupt.store(true, Ordering::Relaxed);
            }
        }
        std::thread::sleep(if left.is_zero() { SLICE } else { left.min(SLICE) });
    }
}

/// The worst thing that happened to any worker.
fn exit_code(results: &[WorkerResult]) -> u8 {
    results
        .iter()
        .filter_map(|result| result.error.as_ref())
        .map(|error| kind_exit_code(error.kind))
        .max()
        .unwrap_or(0)
}

/// The exit code for a worker that stopped with `kind`: 1 a script error, 2 a limit the host set, 3 a panic.
fn kind_exit_code(kind: ErrorKind) -> u8 {
    match kind {
        // A stack overflow is a Lua error a script can catch, so it is the script's own failure, and so is a
        // halt: the runtime stopped the program over what the script asked it to do, which is not a limit the
        // host set.
        ErrorKind::Runtime | ErrorKind::Syntax | ErrorKind::StackOverflow | ErrorKind::Halted => 1,
        ErrorKind::Memory | ErrorKind::InstructionLimit | ErrorKind::Interrupt => 2,
        ErrorKind::Panic => 3,
    }
}

/// Writes one line to stdout, swallowing a closed pipe as Kahlua's `PrintStream` does, so
/// `kahlua run script.lua | head -1` neither panics nor fails the script.
fn print_line(line: &str) {
    let _ = writeln!(std::io::stdout().lock(), "{line}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_kind_has_the_agreed_exit_code() {
        // The codes agreed with the lab that runs this binary: 1 a script error, 2 a limit hit, 3 a panic.
        for (kind, code) in [
            (ErrorKind::Runtime, 1),
            (ErrorKind::Syntax, 1),
            (ErrorKind::StackOverflow, 1),
            (ErrorKind::Halted, 1),
            (ErrorKind::Memory, 2),
            (ErrorKind::InstructionLimit, 2),
            (ErrorKind::Interrupt, 2),
            (ErrorKind::Panic, 3),
        ] {
            assert_eq!(kind_exit_code(kind), code, "{kind:?}");
        }
    }
}
