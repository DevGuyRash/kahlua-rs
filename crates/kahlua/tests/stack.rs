//! What the native call depth limit costs on the Rust stack, and the thread hosts run the VM on.
//!
//! Run with `--nocapture` to read the measurement; run it in both profiles, because the dev profile
//! costs several times what an optimised build does.

use std::cell::Cell;

use kahlua::{Ctx, Error, LARGE_STACK, Lua, Proto, Ret, Value, run_on_large_stack};
use kahlua_compiler::{Constant, opcode::*};

thread_local! {
    static LOWEST: Cell<usize> = const { Cell::new(usize::MAX) };
    static HIGHEST: Cell<usize> = const { Cell::new(0) };
    static LEVELS: Cell<usize> = const { Cell::new(0) };
}

/// One level of the deepest native-to-Lua path there is: a native that makes a coroutine and resumes
/// it, which runs the same native again inside the new coroutine.
fn descend(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let marker = 0u8;
    let here = std::hint::black_box(&marker) as *const u8 as usize;
    LOWEST.with(|cell| cell.set(cell.get().min(here)));
    HIGHEST.with(|cell| cell.set(cell.get().max(here)));
    LEVELS.with(|cell| cell.set(cell.get() + 1));

    let function = ctx.arg(1);
    let create = ctx.heap().intern("create")?;
    let resume = ctx.heap().intern("resume")?;
    let globals = ctx.globals();
    let create = ctx.heap().rawget(globals, Value::Str(create));
    let resume = ctx.heap().rawget(globals, Value::Str(resume));
    let coroutine = ctx.call(create, &[function])?[0];
    let outcome = ctx.call(resume, &[coroutine, function])?;
    if outcome[0] == Value::Bool(false) {
        return Err(Error::raised(outcome[1]));
    }
    Ok(Ret::Values(0))
}

fn field(lua: &mut Lua, table: Value, name: &str) -> Value {
    let Value::Table(table) = table else {
        panic!("expected a table")
    };
    let key = Value::Str(lua.heap_mut().intern(name).unwrap());
    lua.heap().rawget(table, key)
}

/// `descend(...)` with the function itself as the argument.
fn caller() -> Proto {
    Proto {
        name: Default::default(),
        source: "stack".into(),
        line_defined: 0,
        last_line_defined: 0,
        num_upvalues: 0,
        num_params: 1,
        is_vararg: false,
        max_stack_size: 2,
        lines: vec![1, 2, 3, 4],
        code: vec![
            abc(OP_MOVE, 1, 0, 0),
            abx(OP_GETGLOBAL, 0, 0),
            abc(OP_CALL, 0, 2, 1),
            abc(OP_RETURN, 0, 1, 0),
        ],
        constants: vec![Constant::String("descend".encode_utf16().collect())],
        protos: Vec::new(),
        local_vars: Vec::new(),
        upvalue_names: Vec::new(),
    }
}

#[test]
fn the_native_depth_limit_fits_the_large_stack_with_room_to_spare() {
    // The outer thread gets a megabyte, the size a Windows main thread has and less than a debug
    // build needs for the full depth. run_on_large_stack is what makes the run safe.
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(|| {
            run_on_large_stack(|| {
                let mut lua = Lua::new_bare();
                let library = lua.get_global("coroutine");
                let create = field(&mut lua, library, "create");
                let resume = field(&mut lua, library, "resume");
                lua.set_global("create", create).unwrap();
                lua.set_global("resume", resume).unwrap();
                lua.register("descend", descend).unwrap();
                let f = lua.load_proto(caller(), "stack").unwrap();
                lua.pin(f);

                // Recurse until the native call depth limit stops it, and read the Lua error back.
                let coroutine = lua.call(create, &[f]).unwrap()[0];
                let outcome = lua.call(resume, &[coroutine, f]).unwrap();
                assert_eq!(outcome[0], Value::Bool(false));
                let Value::Str(message) = outcome[1] else {
                    panic!("expected a message")
                };
                assert_eq!(lua.heap().string(message).to_utf8_lossy(), "stack overflow");

                let levels = LEVELS.with(Cell::get);
                let span = HIGHEST.with(Cell::get) - LOWEST.with(Cell::get);
                let per_level = span / levels.max(1);
                println!("STACK {levels} native levels, {span} bytes, {per_level} bytes per level");
                assert!(levels > 1, "the native path did not recurse");
                // Four times the room the limit needs, so heavier natives than this one still fit.
                assert!(
                    per_level * levels * 4 < LARGE_STACK,
                    "{levels} levels at {per_level} bytes leave too little of the {LARGE_STACK} byte stack"
                );
            });
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn run_on_large_stack_returns_a_value_and_passes_a_panic_on() {
    assert_eq!(run_on_large_stack(|| 1 + 1), 2);
    let mut borrowed = String::from("kept");
    run_on_large_stack(|| borrowed.push_str(" across"));
    assert_eq!(borrowed, "kept across");
    let panic = std::panic::catch_unwind(|| run_on_large_stack(|| panic!("from inside")));
    let payload = panic.unwrap_err();
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"from inside"));
}
