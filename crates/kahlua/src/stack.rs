/// The Rust stack a VM thread needs.
///
/// Lua-to-Lua calls, returns and tail calls stay inside one interpreter loop, but native-to-Lua
/// calls (`Ctx::call`, and a metamethod a native invokes) recurse on the Rust stack, bounded by the
/// native call depth limit of 200.
///
/// `tests/stack.rs` measures what one level of the deepest native-to-Lua path costs, on x86-64
/// Linux: 1671 bytes in the release profile (334 KiB at the limit), 2356 at `opt-level = 1` (471
/// KiB), and 7546 with no optimisation (1.44 MiB). So a debug build at the full depth already needs
/// more than the megabyte a Windows main thread has, and a heavier native than that one costs more.
/// A Rust stack overflow aborts the process instead of raising the catchable Lua error, so this
/// leaves a wide margin rather than a tight one. Thread stacks commit only the pages they touch, so
/// the unused part costs nothing.
pub const LARGE_STACK: usize = 64 << 20;

/// Runs `f` on a thread with [`LARGE_STACK`] bytes of Rust stack.
///
/// Hosts should create and drive their `Lua` state inside this call: a thread with the usual one or
/// two megabytes can overflow before the VM's own call depth limit raises the Lua error that stops
/// the program. A panic in `f` is passed on to the caller unchanged.
///
/// ```
/// let answer = kahlua::run_on_large_stack(|| {
///     let mut lua = kahlua::Lua::new_bare();
///     lua.get_global("_VERSION")
/// });
/// assert!(matches!(answer, kahlua::Value::Str(_)));
/// ```
pub fn run_on_large_stack<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(LARGE_STACK)
            .spawn_scoped(scope, f)
            .expect("a thread for the vm")
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}
