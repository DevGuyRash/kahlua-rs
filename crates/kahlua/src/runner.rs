//! The globals a lab runner adds to Kahlua's own environment: `require` over a list of module
//! roots, `ARGS`, `clock()` and `claim(name)`.
//!
//! Nothing here is specific to one script or one game. [`crate::pool`] gives every worker `ARGS`,
//! `clock` and `claim`, since those are the three it can supply itself; a host adds `require` with
//! its own roots, which is what `tools/reference/ReferenceRunner.java` gives the real Kahlua so the
//! two can be compared.

use std::{
    collections::HashSet,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use crate::{Ctx, Error, Lua, Ret, Value};

/// `require(name)` over module roots, searched in order.
///
/// A name resolves to the first `<root>/<name>.lua` that exists. The file is run once and its first
/// result is remembered, or `true` when it returned nothing, so a second `require` of the same name
/// gives the same value without running it again. A name that is not a plain relative path finds
/// nothing, as the reference runner's own containment check refuses it.
pub struct Require {
    roots: Vec<PathBuf>,
}

impl Require {
    pub fn new(roots: impl IntoIterator<Item = PathBuf>) -> Self {
        Self {
            roots: roots.into_iter().collect(),
        }
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// Registers the global `require`, with the roots and the cache as the closure's own state.
    pub fn register(&self, lua: &mut Lua) -> Result<(), Error> {
        let roots = lua.heap_mut().new_userdata(self.roots.clone())?;
        let loaded = lua.create_table()?;
        let closure = lua.create_closure("require", require, &[Value::Userdata(roots), Value::Table(loaded)])?;
        lua.set_global("require", Value::Function(closure))
    }
}

/// The names claimed across one run's workers. Every worker holds a clone of the same set.
#[derive(Clone, Default)]
pub struct Claims(Arc<Mutex<HashSet<Box<[u16]>>>>);

impl Claims {
    /// True for the first caller to ask for `name`, and false for every caller after it.
    pub fn claim(&self, name: &str) -> bool {
        self.claim_units(name.encode_utf16().collect())
    }

    // Claim names follow Lua string equality, including any unpaired UTF-16 units.
    fn claim_units(&self, name: Box<[u16]>) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(name)
    }

    /// Registers the global `claim(name)` over this set.
    pub fn register(&self, lua: &mut Lua) -> Result<(), Error> {
        let shared = lua.heap_mut().new_userdata(self.clone())?;
        let closure = lua.create_closure("claim", claim, &[Value::Userdata(shared)])?;
        lua.set_global("claim", Value::Function(closure))
    }
}

/// Registers `clock()`: the state's own clock in seconds, as the reference runner's
/// `System.nanoTime() / 1e9` gives it. A [`crate::Clock::Fixed`] makes it repeat.
pub fn register_clock(lua: &mut Lua) -> Result<(), Error> {
    lua.register("clock", clock).map(|_| ())
}

/// Sets `ARGS` to a table holding the arguments at 1..n.
pub fn set_args(lua: &mut Lua, args: &[String]) -> Result<(), Error> {
    let table = lua.create_table()?;
    for (index, arg) in args.iter().enumerate() {
        let text = lua.heap_mut().intern(arg)?;
        let key = Value::Number((index + 1) as f64);
        lua.heap_mut().rawset(table, key, Value::Str(text))?;
    }
    lua.set_global("ARGS", Value::Table(table))
}

/// `<name>.lua` as a path below a root, or `None` for a name that would not stay below one: an
/// absolute name, a name with a `..` step, an empty name, or one ending in a separator.
///
/// `ReferenceRunner` resolves and normalises the name and then refuses what no longer starts with
/// its root, which comes to the same thing. Every `require` in this workspace resolves names with it.
pub fn module_path(name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.ends_with('/') {
        return None;
    }
    let mut path = PathBuf::new();
    for component in Path::new(&format!("{name}.lua")).components() {
        match component {
            Component::Normal(part) => path.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!path.as_os_str().is_empty()).then_some(path)
}

fn require(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let name_ref = ctx.check_str(1, "require")?;
    let name = ctx.heap().string(name_ref).to_utf8_lossy();
    let (Value::Userdata(roots), Value::Table(loaded)) = (ctx.upvalue(0), ctx.upvalue(1)) else {
        unreachable!("Require::register builds the closure with its roots and its cache");
    };
    let cached = ctx.heap().rawget(loaded, Value::Str(name_ref));
    if !cached.is_nil() {
        ctx.push(cached)?;
        return Ok(Ret::Values(1));
    }
    let found = module_path(&name).and_then(|relative| {
        ctx.heap()
            .userdata::<Vec<PathBuf>>(roots)
            .expect("Require::register stores the roots")
            .iter()
            .map(|root| root.join(&relative))
            .find(|candidate| candidate.is_file())
    });
    let Some(path) = found else {
        return Err(Error::runtime(format!("module not found: {name}")));
    };
    let source = std::fs::read_to_string(&path).map_err(|e| Error::runtime(format!("{}: {e}", path.display())))?;
    let chunk_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let proto = ctx.dialect().compile_source(&source, Some(&chunk_name)).map_err(|e| {
        if e.is_token_index_error() {
            Error::java(crate::error::JavaException::ArrayIndex, e.into_message())
        } else {
            Error::runtime(e.into_message())
        }
    })?;
    let env = ctx.globals();
    let function = ctx.load_proto(&proto, &chunk_name, env)?;
    let results = ctx.call(Value::Function(function), &[])?;
    // The module's own first result, or `true` when it returned nothing, as the reference runner
    // caches `value == null ? Boolean.TRUE : value`.
    let value = match results.first() {
        Some(&value) if !value.is_nil() => value,
        _ => Value::Bool(true),
    };
    // The result is on this native's own stack area, so the cache's growth cannot collect it.
    ctx.push(value)?;
    ctx.heap().rawset(loaded, Value::Str(name_ref), value)?;
    Ok(Ret::Values(1))
}

fn clock(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let seconds = ctx.now_nanos() as f64 / 1e9;
    ctx.push(Value::Number(seconds))?;
    Ok(Ret::Values(1))
}

fn claim(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let name = ctx.check_str(1, "claim")?;
    let name = ctx.heap().string(name).units().collect();
    let Value::Userdata(shared) = ctx.upvalue(0) else {
        unreachable!("Claims::register builds the closure with its set");
    };
    let claims = ctx
        .heap()
        .userdata::<Claims>(shared)
        .expect("Claims::register stores the set")
        .clone();
    ctx.push(Value::Bool(claims.claim_units(name)))?;
    Ok(Ret::Values(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Clock;

    fn text(lua: &Lua, value: Value) -> String {
        match value {
            Value::Str(string) => lua.heap().string(string).to_utf8_lossy(),
            other => panic!("expected a string, got {other:?}"),
        }
    }

    fn eval(lua: &mut Lua, source: &str) -> Vec<Value> {
        let chunk = lua
            .load(source, "fixture")
            .unwrap_or_else(|error| panic!("compile {source}: {error}"));
        lua.call(chunk, &[])
            .unwrap_or_else(|error| panic!("run {source}: {error}"))
    }

    #[test]
    fn args_land_in_a_table_at_one_upwards() {
        let mut lua = Lua::new();
        set_args(&mut lua, &["first".into(), "second".into()]).unwrap();
        let values = eval(&mut lua, "return ARGS[1], ARGS[2], ARGS[3], #ARGS");
        assert_eq!(text(&lua, values[0]), "first");
        assert_eq!(text(&lua, values[1]), "second");
        assert_eq!(values[2], Value::Nil);
        assert_eq!(values[3], Value::Number(2.0));
    }

    #[test]
    fn a_name_is_claimed_once_across_every_state_that_shares_the_set() {
        let claims = Claims::default();
        let mut one = Lua::new();
        let mut two = Lua::new();
        claims.register(&mut one).unwrap();
        claims.register(&mut two).unwrap();
        assert_eq!(eval(&mut one, "return claim('build')"), [Value::Bool(true)]);
        assert_eq!(eval(&mut two, "return claim('build')"), [Value::Bool(false)]);
        assert_eq!(eval(&mut two, "return claim('report')"), [Value::Bool(true)]);
        assert_eq!(eval(&mut one, "return claim('report')"), [Value::Bool(false)]);
        assert!(claims.claim("embedded"));
        assert_eq!(eval(&mut two, "return claim('embedded')"), [Value::Bool(false)]);
        assert!(!claims.claim("build"));
        // A state of its own claims its own names.
        let mut alone = Lua::new();
        Claims::default().register(&mut alone).unwrap();
        assert_eq!(eval(&mut alone, "return claim('build')"), [Value::Bool(true)]);
    }

    #[test]
    fn the_clock_reads_the_states_own_clock_in_seconds() {
        let mut lua = Lua::new();
        register_clock(&mut lua).unwrap();
        lua.set_clock(Clock::Fixed {
            start_ms: 2_000,
            step_ms: 500,
        });
        assert_eq!(
            eval(&mut lua, "return clock(), clock()"),
            [Value::Number(2.0), Value::Number(2.5)]
        );
    }

    #[test]
    fn require_runs_a_module_once_and_caches_its_first_result() {
        let dir = std::env::temp_dir().join(format!("kahlua-require-{}", std::process::id()));
        let (first, second) = (dir.join("first"), dir.join("second"));
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        // The same name in both roots: the first root wins.
        std::fs::write(first.join("shared.lua"), "return 'from first'").unwrap();
        std::fs::write(second.join("shared.lua"), "return 'from second'").unwrap();
        std::fs::write(second.join("only.lua"), "return 'from second'").unwrap();
        std::fs::write(first.join("counted.lua"), "runs = (runs or 0) + 1 return nil").unwrap();

        let mut lua = Lua::new();
        Require::new([first.clone(), second.clone()])
            .register(&mut lua)
            .unwrap();
        let shared = eval(&mut lua, "return require('shared')");
        assert_eq!(text(&lua, shared[0]), "from first", "the roots are searched in order");
        let only = eval(&mut lua, "return require('only')");
        assert_eq!(text(&lua, only[0]), "from second");
        // A module with no result caches `true`, and is run only the once.
        assert_eq!(
            eval(&mut lua, "return require('counted'), require('counted'), runs"),
            [Value::Bool(true), Value::Bool(true), Value::Number(1.0)]
        );

        let chunk = lua.load("return require('missing')", "fixture").unwrap();
        let error = lua.call(chunk, &[]).unwrap_err();
        assert_eq!(error.message.as_deref(), Some("module not found: missing"));
        // A name that climbs out of its roots finds nothing, whatever is really there.
        std::fs::write(dir.join("outside.lua"), "return 'outside'").unwrap();
        for name in ["../outside", "/outside", "", "shared/"] {
            let chunk = lua.load(&format!("return require('{name}')"), "fixture").unwrap();
            let error = lua.call(chunk, &[]).unwrap_err();
            assert_eq!(error.message.as_deref(), Some(&*format!("module not found: {name}")));
        }
        // A name below a root is found through its folders, and `./` in front of it is nothing.
        std::fs::create_dir_all(first.join("Mod")).unwrap();
        std::fs::write(first.join("Mod/Thing.lua"), "return 'nested'").unwrap();
        let nested = eval(&mut lua, "return require('Mod/Thing'), require('./Mod/Thing')");
        assert_eq!(text(&lua, nested[0]), "nested");
        assert_eq!(text(&lua, nested[1]), "nested");

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
