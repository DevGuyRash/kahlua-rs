//! N workers running one script, each in a state of its own.
//!
//! Nothing is shared between workers but `claim(name)`, which is true for the first worker to ask
//! for a name. Each worker runs on a thread of its own with [`crate::LARGE_STACK`] bytes of stack, keeps its own output, and reports
//! how it ended: a Lua error, a limit, or a panic turned into that worker's own
//! [`crate::ErrorKind::Panic`] error rather than an abort.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use crate::{Error, ErrorKind, LARGE_STACK, Lua, runner};

/// The chunk every worker runs.
pub struct Script<'a> {
    pub source: &'a str,
    /// The chunk name errors and tracebacks carry, as `loadstring(source, name)` takes one. `None`
    /// is `loadstring(source)`: the chunk is named `stdin` and its compile errors are positioned by
    /// its own first eighty characters.
    pub name: Option<&'a str>,
}

/// What one worker did.
pub struct WorkerResult {
    /// Everything the worker printed, one line per entry and no newlines, in the order it came.
    pub lines: Vec<String>,
    /// Why it stopped early, if it did. A panic arrives as [`crate::ErrorKind::Panic`].
    pub error: Option<Error>,
    /// The whole worker: its state, its `setup`, and the script.
    pub wall_time: Duration,
    /// The VM instructions the script itself ran, so a worker's own work is not counted with the
    /// environment's. Zero for a worker that panicked, whose state is gone with the panic.
    pub instructions: u64,
}

/// Runs `script` in `workers` states, one thread each, and reports every worker.
///
/// Each worker gets Kahlua's own environment ([`Lua::new`]), then `ARGS`, `clock()` and the shared
/// `claim(name)`, then whatever `setup(lua, worker_index)` adds: module roots, limits, host globals.
/// A worker whose `setup` fails reports that failure and runs nothing.
pub fn run(
    workers: usize,
    setup: impl Fn(&mut Lua, usize) -> Result<(), Error> + Sync,
    script: &Script<'_>,
    args: &[String],
) -> Vec<WorkerResult> {
    run_streaming(workers, || Ok(Lua::new()), setup, script, args, |_, _| {})
}

/// [`run`], with the state each worker starts from and every line as it is printed.
///
/// `state` builds one worker's state, which is where a profile belongs: upstream Kahlua's is
/// `Lua::new()`, and another environment (`kahlua_pz::profile`, say) is a state of its own rather
/// than something added to one. It is called on the worker's own thread, before anything is added to
/// the state, so a state that fails to build is that worker's error.
///
/// `on_line(worker_index, line)` sees every line as the worker prints it, for a host that shows
/// output while the run is still going; the line is kept in that worker's `lines` too. It is called
/// from the worker's own thread, so two workers can be inside it at once.
pub fn run_streaming<L>(
    workers: usize,
    state: impl Fn() -> Result<Lua, Error> + Sync,
    setup: impl Fn(&mut Lua, usize) -> Result<(), Error> + Sync,
    script: &Script<'_>,
    args: &[String],
    on_line: L,
) -> Vec<WorkerResult>
where
    L: Fn(usize, &str) + Clone + Send + 'static,
{
    let claims = runner::Claims::default();
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..workers)
            .map(|index| {
                let (claims, on_line) = (claims.clone(), on_line.clone());
                let (state, setup) = (&state, &setup);
                // Each worker is one thread with the stack a VM needs (`LARGE_STACK`).
                std::thread::Builder::new()
                    .stack_size(LARGE_STACK)
                    .spawn_scoped(scope, move || {
                        worker(index, state, setup, script, args, claims, on_line)
                    })
            })
            .collect();
        // A worker catches its own panic, so a thread that ends in one did so outside the worker; and a thread
        // the system would not start is that worker's failure too, never the pool's.
        let failed = |error: Error| WorkerResult {
            lines: Vec::new(),
            error: Some(error),
            wall_time: Duration::ZERO,
            instructions: 0,
        };
        threads
            .into_iter()
            .map(|thread| match thread {
                Ok(thread) => thread.join().unwrap_or_else(|payload| failed(panic_error(&*payload))),
                Err(error) => failed(Error::of(
                    ErrorKind::Panic,
                    format!("a thread for the worker could not start: {error}"),
                )),
            })
            .collect()
    })
}

fn worker<L: Fn(usize, &str) + Send + 'static>(
    index: usize,
    state: &(impl Fn() -> Result<Lua, Error> + Sync),
    setup: &(impl Fn(&mut Lua, usize) -> Result<(), Error> + Sync),
    script: &Script<'_>,
    args: &[String],
    claims: runner::Claims,
    on_line: L,
) -> WorkerResult {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let started = Instant::now();
    // A panic in a worker is that worker's own failure, not the pool's. The lines are held outside
    // the unwind, so what the worker printed before it panicked is still reported.
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        execute(index, state, setup, script, args, claims, on_line, &lines)
    }));
    let wall_time = started.elapsed();
    let (instructions, error) = match outcome {
        Ok(ended) => ended,
        Err(payload) => (0, Some(panic_error(&*payload))),
    };
    WorkerResult {
        lines: std::mem::take(&mut lines.lock().unwrap_or_else(PoisonError::into_inner)),
        error,
        wall_time,
        instructions,
    }
}

type Lines = Arc<Mutex<Vec<String>>>;

/// One worker's whole run: the instructions the script spent, and why it stopped if it did.
#[expect(
    clippy::too_many_arguments,
    reason = "one worker's whole description, passed straight through"
)]
fn execute<L: Fn(usize, &str) + Send + 'static>(
    index: usize,
    state: &(impl Fn() -> Result<Lua, Error> + Sync),
    setup: &(impl Fn(&mut Lua, usize) -> Result<(), Error> + Sync),
    script: &Script<'_>,
    args: &[String],
    claims: runner::Claims,
    on_line: L,
    lines: &Lines,
) -> (u64, Option<Error>) {
    let mut lua = match state() {
        Ok(lua) => lua,
        Err(error) => return (0, Some(error)),
    };
    let collected = lines.clone();
    lua.set_output(Box::new(move |line| {
        on_line(index, line);
        collected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(line.to_owned());
    }));
    let mut instructions = 0;
    let ended = (|| -> Result<(), Error> {
        runner::set_args(&mut lua, args)?;
        runner::register_clock(&mut lua)?;
        claims.register(&mut lua)?;
        setup(&mut lua, index)?;
        let chunk = match script.name {
            Some(name) => lua.load(script.source, name)?,
            None => lua.load_anonymous(script.source)?,
        };
        let baseline = lua.instructions();
        let result = lua.call(chunk, &[]);
        instructions = lua.instructions() - baseline;
        result.map(|_| ())
    })();
    (instructions, ended.err())
}

/// A panic payload as the message of a [`crate::ErrorKind::Panic`] error. `panic!` leaves a `&str`
/// or a `String`; anything else leaves only the fact of it.
///
/// Callers pass `&*payload`: a `&Box<dyn Any>` would unsize to the box itself, and every downcast
/// of it would miss.
fn panic_error(payload: &(dyn std::any::Any + Send)) -> Error {
    let message = payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panicked".to_owned());
    Error::of(ErrorKind::Panic, message)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::Value;

    fn script(source: &str) -> Script<'_> {
        Script {
            source,
            name: Some("fixture"),
        }
    }

    fn nothing(_: &mut Lua, _: usize) -> Result<(), Error> {
        Ok(())
    }

    #[test]
    fn every_worker_prints_into_its_own_lines() {
        let results = run(
            3,
            |lua, index| lua.set_global("WORKER", Value::Number(index as f64)),
            &script("print('worker ' .. WORKER .. ' of ' .. #ARGS) print(ARGS[1])"),
            &["one".into(), "two".into()],
        );
        assert_eq!(results.len(), 3);
        for (index, result) in results.iter().enumerate() {
            assert!(result.error.is_none(), "worker {index}: {:?}", result.error);
            assert_eq!(result.lines, [format!("worker {index} of 2"), "one".to_owned()]);
            assert!(result.instructions > 0, "the script ran instructions");
        }
    }

    /// The count is the instructions the interpreter fetched, worked out by hand from Lua 5.1's own
    /// code for these chunks: `return 1` is LOADK then RETURN, and one turn of a numeric for loop
    /// over a local is the body's ADD and then FORLOOP, so a hundred more turns is two hundred more
    /// instructions whatever the prologue costs.
    #[test]
    fn the_instruction_count_is_what_the_interpreter_fetched() {
        let count = |source: &str| {
            let results = run(1, nothing, &script(source), &[]);
            assert!(results[0].error.is_none(), "{source}: {:?}", results[0].error);
            results[0].instructions
        };
        assert_eq!(count("return 1"), 2);
        let loop_ = |turns: u32| count(&format!("local n = 0 for i = 1, {turns} do n = n + i end"));
        assert_eq!(loop_(200) - loop_(100), 200);
        // Nothing to run is nothing counted; a native is not an instruction of its own.
        assert_eq!(count(""), 1, "an empty chunk is one RETURN");
    }

    #[test]
    fn one_worker_claims_a_name_and_the_rest_see_it_taken() {
        let results = run(8, nothing, &script("if claim('once') then print('mine') end"), &[]);
        let claimed: Vec<&str> = results
            .iter()
            .flat_map(|result| result.lines.iter().map(String::as_str))
            .collect();
        assert_eq!(claimed, ["mine"], "exactly one worker claimed the name");
    }

    #[test]
    fn a_lua_error_is_that_workers_error_and_leaves_the_others_alone() {
        let results = run(
            2,
            |lua, index| lua.set_global("FAIL", Value::Bool(index == 0)),
            &script("print('before') if FAIL then error('no') end print('after')"),
            &[],
        );
        let failed = &results[0];
        assert_eq!(failed.error.as_ref().and_then(|e| e.message.as_deref()), Some("no"));
        assert_eq!(failed.lines, ["before"], "what it printed first is kept");
        assert!(results[1].error.is_none());
        assert_eq!(results[1].lines, ["before", "after"]);
    }

    #[test]
    fn a_limit_stops_its_own_worker_and_says_which_limit() {
        let results = run(
            1,
            |lua, _| {
                lua.set_instruction_limit(10_000);
                Ok(())
            },
            &script("print('starting') local n = 0 while true do n = n + 1 end"),
            &[],
        );
        let error = results[0].error.as_ref().expect("the limit stopped it");
        assert_eq!(error.kind, ErrorKind::InstructionLimit);
        assert_eq!(results[0].lines, ["starting"]);
        assert!(results[0].instructions >= 10_000, "{}", results[0].instructions);
    }

    #[test]
    fn a_panic_in_a_worker_becomes_that_workers_error() {
        /// A native that panics the way a bug in a host's own code would.
        fn burst(_: &mut crate::Ctx<'_>) -> Result<crate::Ret, Error> {
            panic!("a host native gave way");
        }
        static SETUPS: AtomicUsize = AtomicUsize::new(0);
        let results = run(
            2,
            |lua, _| {
                SETUPS.fetch_add(1, Ordering::Relaxed);
                lua.register("burst", burst).map(|_| ())
            },
            &script("print('before') burst()"),
            &[],
        );
        assert_eq!(SETUPS.load(Ordering::Relaxed), 2);
        for (index, result) in results.iter().enumerate() {
            let error = result.error.as_ref().expect("the panic is the worker's error");
            assert_eq!(error.kind, ErrorKind::Panic);
            assert_eq!(
                error.message.as_deref(),
                Some("a host native gave way"),
                "worker {index}"
            );
            assert_eq!(result.lines, ["before"], "what it printed first survives the panic");
        }
    }

    #[test]
    fn a_setup_that_fails_is_the_workers_error_and_nothing_runs() {
        let results = run(
            1,
            |_, _| Err(Error::runtime("no state for you")),
            &script("print('never')"),
            &[],
        );
        assert_eq!(
            results[0].error.as_ref().and_then(|e| e.message.as_deref()),
            Some("no state for you")
        );
        assert!(results[0].lines.is_empty());
        assert_eq!(results[0].instructions, 0);
    }

    #[test]
    fn the_state_a_worker_starts_from_is_the_hosts_to_build() {
        // A bare state has no `assert` from stdlib.lua, which is how a worker can tell which it got.
        let results = run_streaming(
            1,
            || Ok(Lua::new_bare()),
            nothing,
            &script("print(type(assert), type(pairs))"),
            &[],
            |_, _| {},
        );
        assert!(results[0].error.is_none(), "{:?}", results[0].error);
        assert_eq!(results[0].lines, ["nil\tnil"]);

        // A state that cannot be built is that worker's error, and nothing of the script runs.
        let results = run_streaming(
            1,
            || Err(Error::runtime("no install to profile")),
            nothing,
            &script("print('never')"),
            &[],
            |_, _| {},
        );
        assert_eq!(
            results[0].error.as_ref().and_then(|e| e.message.as_deref()),
            Some("no install to profile")
        );
        assert!(results[0].lines.is_empty());
    }

    #[test]
    fn streaming_hands_over_every_line_as_it_is_printed() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorded = seen.clone();
        let state = || Ok(Lua::new());
        let results = run_streaming(
            2,
            state,
            nothing,
            &script("print('a') print('b')"),
            &[],
            move |index, line| {
                recorded
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(format!("{index}:{line}"));
            },
        );
        let mut streamed = std::mem::take(&mut *seen.lock().unwrap());
        streamed.sort();
        assert_eq!(streamed, ["0:a", "0:b", "1:a", "1:b"]);
        assert_eq!(results[1].lines, ["a", "b"]);
    }
}
