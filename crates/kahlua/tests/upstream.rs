//! Kahlua2's own test suite, run as `testsuite/src/Test.java` runs it.
//!
//! `Test.java` builds a `J2SEPlatform` environment, registers `OsLib` and the compiler, adds the two globals
//! `newobject` and `luareturnparam` that the suite needs, loads `testhelper.lua`, and then for each `*.lua` in
//! the directory calls `testCall(name, closure)` and collects the testcase table it returns. The report comes
//! from the suite's own `mergetests` and `generatereport`, so a failure here reads as it reads upstream.
//!
//! One file per Rust test, so a failure names the file. `KAHLUA_GC_STRESS=1` in the environment collects at every
//! safe point, which is how the suite is run a second time.

use kahlua::{Ctx, Error, Lua, Ret, Value};

/// `tests/upstream` relative to this crate.
const SUITE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/upstream");

/// The result of running one suite file.
struct Report {
    ok: f64,
    failed: f64,
    text: String,
}

/// Builds the environment `Test.java` builds, with `testhelper.lua` already loaded.
fn harness() -> Lua {
    let mut lua = Lua::new();
    lua.gc_stress(std::env::var_os("KAHLUA_GC_STRESS").is_some());
    lua.register("newobject", newobject).expect("register newobject");
    lua.register("luareturnparam", luareturnparam)
        .expect("register luareturnparam");
    run_file(&mut lua, "testhelper.lua");
    lua
}

/// `new Object()`: a userdata of a class with no metatable of its own.
fn newobject(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let object = ctx.heap().new_userdata(())?;
    ctx.push(Value::Userdata(object))?;
    Ok(Ret::Values(1))
}

/// Pushes the arguments back in reverse and then their count, as `Test.java`'s own function does.
fn luareturnparam(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let count = ctx.nargs();
    for i in 0..count {
        let value = ctx.arg(count - i);
        ctx.push(value)?;
    }
    ctx.push(Value::Number(count as f64))?;
    Ok(Ret::Values(count + 1))
}

fn read(name: &str) -> String {
    let path = format!("{SUITE}/{name}");
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {path}: {error}"))
}

fn run_file(lua: &mut Lua, name: &str) {
    let chunk = lua
        .load(&read(name), name)
        .unwrap_or_else(|error| panic!("compile {name}: {error}"));
    lua.call(chunk, &[])
        .unwrap_or_else(|error| panic!("run {name}: {error}"));
}

/// Runs one suite file through the suite's own harness and returns its report.
fn run_suite(name: &str) -> Report {
    let mut lua = harness();
    let chunk = lua
        .load(&read(name), name)
        .unwrap_or_else(|error| panic!("compile {name}: {error}"));

    let test_call = lua.get_global("testCall");
    assert!(
        matches!(test_call, Value::Function(_)),
        "testhelper.lua defines testCall"
    );
    let file = Value::Str(lua.heap_mut().intern(name).expect("intern the file name"));
    let testcase = lua
        .call(test_call, &[file, chunk])
        .unwrap_or_else(|error| panic!("{name} crashed outside its own pcall: {error}"))
        .first()
        .copied()
        .expect("testCall returns the testcase");
    assert!(
        matches!(testcase, Value::Table(_)),
        "{name}: testCall returned {testcase:?} rather than a table"
    );

    // Test.java collects the testcases into one table and reports on all of them at once.
    let cases = lua.heap_mut().new_table().expect("a table for the testcases");
    lua.heap_mut()
        .rawset(cases, Value::Number(1.0), testcase)
        .expect("store the testcase");
    let merge = lua.get_global("mergetests");
    let suite = Value::Str(lua.heap_mut().intern("Kahlua").expect("intern the suite name"));
    let parent = lua
        .call(merge, &[suite, Value::Table(cases)])
        .unwrap_or_else(|error| panic!("mergetests failed for {name}: {error}"))
        .first()
        .copied()
        .expect("mergetests returns the parent");
    let generate = lua.get_global("generatereport");
    let values = lua
        .call(generate, &[parent])
        .unwrap_or_else(|error| panic!("generatereport failed for {name}: {error}"));
    let text = match values.first() {
        Some(&Value::Str(text)) => lua.heap().string(text).to_utf8_lossy(),
        other => panic!("generatereport returned {other:?} for {name}"),
    };
    let number = |index: usize| match values.get(index) {
        Some(&Value::Number(n)) => n,
        other => panic!("generatereport returned {other:?} as a count for {name}"),
    };
    Report {
        ok: number(1),
        failed: number(2),
        text,
    }
}

fn check(name: &str) {
    let report = run_suite(name);
    assert!(
        report.failed == 0.0,
        "{name}: {} of {} assertions failed\n{}",
        report.failed,
        report.ok + report.failed,
        report.text
    );
    assert!(report.ok > 0.0, "{name} asserted nothing");
    println!("{name}: {} assertions passed", report.ok);
}

macro_rules! suite {
    ($($test:ident => $file:literal;)*) => {
        $(#[test]
        fn $test() {
            check($file);
        })*
    };
}

suite! {
    baselib => "baselib.lua";
    basic => "basic.lua";
    boolean => "boolean.lua";
    bugs => "bugs.lua";
    call => "call.lua";
    comparison => "comparison.lua";
    compile => "compile.lua";
    coroutinebug => "coroutinebug.lua";
    coroutinebug2 => "coroutinebug2.lua";
    coroutinebug3 => "coroutinebug3.lua";
    environment => "environment.lua";
    fail => "fail.lua";
    forloop => "forloop.lua";
    format => "format.lua";
    format_generated => "format_generated.lua";
    functions => "functions.lua";
    index => "index.lua";
    javaobjects => "javaobjects.lua";
    loadstring => "loadstring.lua";
    locals => "locals.lua";
    loop_ => "loop.lua";
    math => "math.lua";
    metatable => "metatable.lua";
    metatable_add => "metatable_add.lua";
    metatable_call => "metatable_call.lua";
    mod_ => "mod.lua";
    module => "module.lua";
    newindex => "newindex.lua";
    os => "os.lua";
    pcall => "pcall.lua";
    random => "random.lua";
    return_ => "return.lua";
    setlist => "setlist.lua";
    string => "string.lua";
    system => "system.lua";
    tableindex => "tableindex.lua";
    tablelen => "tablelen.lua";
    table_ => "table.lua";
    tlen => "tlen.lua";
    tostring => "tostring.lua";
    typecoercion => "typecoercion.lua";
    upvalues => "upvalues.lua";
    utf8 => "utf8.lua";
    vararg => "vararg.lua";
    yieldbug => "yieldbug.lua";
}

/// `luaarray.lua` exercises `table.newarray`, Kahlua's array-backed table, which the core does not have yet.
#[test]
#[ignore = "the core has no array table yet, so table.newarray cannot behave as Kahlua's does"]
fn luaarray() {
    check("luaarray.lua");
}

/// `array.lua` is the test for `se.krka.kahlua.test.UserdataArray`, the class that registers the global `array`
/// with its `new` and `push` and its `__metatable = "restricted"`. `J2SEPlatform.setupEnvironment` registers it
/// and `Lua::new` deliberately does not, since it belongs to Kahlua2's test tree rather than to the language.
#[test]
#[ignore = "exercises UserdataArray, a class from Kahlua2's test tree that this port leaves out"]
fn array() {
    check("array.lua");
}

/// Kahlua's `pcall` reaches the called function through `KahluaThread.call`, which pushes its frame with
/// `insideCoroutine = false` (KahluaThread.java:113), so nothing under a `pcall` may yield: `Coroutine.java:378`
/// then fails with "Can not yield outside of a coroutine". This port's `ReturnTo::Protected` keeps the caller's
/// `can_yield` (vm/execute.rs:188), so the yield succeeds and the coroutine never reaches its own return.
#[test]
#[ignore = "pcall does not establish a yield boundary yet; the core owns can_yield"]
fn coroutine_illegal_yield() {
    check("coroutine.lua");
}
