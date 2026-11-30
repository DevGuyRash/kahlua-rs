/// The Rust stack a VM thread needs.
///
/// Lua-to-Lua calls, returns and tail calls stay inside one interpreter loop, but native-to-Lua
/// calls (`Ctx::call`, and a metamethod a native invokes) recurse on the Rust stack, bounded by the
/// native call depth limit of 200.
///
/// `tests/stack.rs` measures the space used by a native call chain on the current target and
/// build profile. Run it with `--nocapture` to see the depth and bytes used. The test checks
/// that four such chains fit in this stack, leaving room for larger native callback frames.
///
/// Hosts can use [`run_on_large_stack`] to provide that space on threads with a small default
/// stack. A Rust stack overflow aborts the process before Lua can report its depth limit.
/// Thread stacks commit pages as they are touched.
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
