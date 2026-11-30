//! `kahlua`: run Lua with kahlua-rs.
//!
//! `kahlua run <script> [--root DIR]... [-- ARGS...]` runs a script in the upstream Kahlua2 environment, with the
//! extra globals a lab runner gives: `require` resolved against the roots (the script's own folder last), `ARGS`,
//! `clock()` (seconds, monotonic) and `claim(name)` (true: one worker).

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::OnceLock;
use std::time::Instant;

use kahlua::{Ctx, Error, Lua, NativeFn, Ret, TableRef, Value};

const ROOTS: &str = "kahlua.cli.roots";
const LOADED: &str = "kahlua.cli.loaded";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("run") => run(&args[1..]),
        _ => {
            eprintln!("usage: kahlua run <script> [--root DIR]... [-- ARGS...]");
            ExitCode::from(64)
        }
    }
}

fn run(args: &[String]) -> ExitCode {
    let Some(script) = args.first().map(PathBuf::from) else {
        eprintln!("kahlua run: no script given");
        return ExitCode::from(64);
    };
    let mut roots = Vec::new();
    let mut script_args = Vec::new();
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--root" => match rest.next() {
                Some(dir) => roots.push(PathBuf::from(dir)),
                None => {
                    eprintln!("kahlua run: --root needs a folder");
                    return ExitCode::from(64);
                }
            },
            "--" => {
                script_args.extend(rest.by_ref().cloned());
            }
            other => script_args.push(other.to_string()),
        }
    }
    if let Some(parent) = script.parent() {
        roots.push(if parent.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            parent.to_path_buf()
        });
    }
    let started = clock_start();
    let _ = started;
    match execute(&script, &roots, &script_args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(1)
        }
    }
}

fn execute(script: &Path, roots: &[PathBuf], script_args: &[String]) -> Result<(), Error> {
    let mut lua = Lua::new();
    let globals = lua.globals();
    let registry = lua.registry();

    let root_table = lua.heap_mut().new_table()?;
    for (i, root) in roots.iter().enumerate() {
        let text = lua.heap_mut().intern(&root.to_string_lossy())?;
        lua.heap_mut()
            .rawset(root_table, Value::Number((i + 1) as f64), Value::Str(text))?;
    }
    set_field(&mut lua, registry, ROOTS, Value::Table(root_table))?;
    let loaded = lua.heap_mut().new_table()?;
    set_field(&mut lua, registry, LOADED, Value::Table(loaded))?;

    let arg_table = lua.heap_mut().new_table()?;
    for (i, arg) in script_args.iter().enumerate() {
        let text = lua.heap_mut().intern(arg)?;
        lua.heap_mut()
            .rawset(arg_table, Value::Number((i + 1) as f64), Value::Str(text))?;
    }
    set_field(&mut lua, globals, "ARGS", Value::Table(arg_table))?;

    let natives: &[(&str, NativeFn)] = &[("require", require), ("clock", clock), ("claim", claim)];
    for &(name, function) in natives {
        lua.register(name, function)?;
    }

    let source = std::fs::read_to_string(script).map_err(|e| Error::runtime(format!("{}: {e}", script.display())))?;
    let name = script
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let chunk = lua.load(&source, &name)?;
    lua.call(chunk, &[])?;
    Ok(())
}

fn set_field(lua: &mut Lua, table: TableRef, key: &str, value: Value) -> Result<(), Error> {
    let key = lua.heap_mut().intern(key)?;
    lua.heap_mut().rawset(table, Value::Str(key), value)
}

fn registry_table(ctx: &mut Ctx<'_>, key: &str) -> Result<TableRef, Error> {
    let registry = ctx.registry();
    let key = ctx.heap().intern(key)?;
    match ctx.heap().rawget(registry, Value::Str(key)) {
        Value::Table(table) => Ok(table),
        _ => Err(Error::runtime(format!("{key:?} missing from the registry"))),
    }
}

/// `require(name)`: the first `<root>/<name>.lua` in root order, run once; its first result (or `true`) is cached.
fn require(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let name_ref = ctx.check_str(1, "require")?;
    let name = ctx.heap().string(name_ref).to_utf8_lossy();
    let loaded = registry_table(ctx, LOADED)?;
    let cached = ctx.heap().rawget(loaded, Value::Str(name_ref));
    if !cached.is_nil() {
        ctx.push(cached)?;
        return Ok(Ret::Values(1));
    }
    let roots = registry_table(ctx, ROOTS)?;
    let mut found = None;
    for i in 1.. {
        let root = match ctx.heap().rawget(roots, Value::Number(f64::from(i))) {
            Value::Str(root) => PathBuf::from(ctx.heap().string(root).to_utf8_lossy()),
            _ => break,
        };
        let candidate = root.join(format!("{name}.lua"));
        if candidate.is_file() {
            found = Some(candidate);
            break;
        }
    }
    let Some(path) = found else {
        return Err(Error::runtime(format!("module not found: {name}")));
    };
    let source = std::fs::read_to_string(&path).map_err(|e| Error::runtime(format!("{}: {e}", path.display())))?;
    let chunk_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let proto = kahlua_compile(&source, &chunk_name)?;
    let env = ctx.globals();
    let function = ctx.load_proto(&proto, &chunk_name, env)?;
    let results = ctx.call(Value::Function(function), &[])?;
    let value = match results.first() {
        Some(v) if !v.is_nil() => *v,
        _ => Value::Bool(true),
    };
    ctx.heap().rawset(loaded, Value::Str(name_ref), value)?;
    ctx.push(value)?;
    Ok(Ret::Values(1))
}

fn kahlua_compile(source: &str, chunk_name: &str) -> Result<kahlua::Proto, Error> {
    kahlua_compiler::compile(source, chunk_name).map_err(|e| Error::runtime(e.into_message()))
}

fn clock_start() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

fn clock(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    ctx.push(Value::Number(clock_start().elapsed().as_secs_f64()))?;
    Ok(Ret::Values(1))
}

fn claim(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    ctx.push(Value::Bool(true))?;
    Ok(Ret::Values(1))
}
