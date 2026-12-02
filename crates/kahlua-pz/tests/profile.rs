//! What the profile's environment must hold for the install's own `stdlib.lua` to work.
//!
//! The expectations come from that file and from the Lua 5.1 manual, not from this port: the install's
//! `stdlib.lua` opens with `ipairs = table.ipairs` and `pairs = table.pairs` and goes on to define
//! `table.sort`, `string.len`, `string.rep`, `string.gmatch`, `math.max`, `math.min` and `coroutine.wrap`, so
//! a profile in which any of those is missing has not built the environment the install has.

use std::sync::{Arc, Mutex};

use kahlua::{Lua, Value};

fn profile() -> Option<Lua> {
    let game_dir = kahlua_pz::find_game_dir()?;
    Some(kahlua_pz::profile(&game_dir).expect("the install builds a profile"))
}

/// Runs a chunk and returns what it printed.
fn printed(lua: &mut Lua, source: &str) -> Vec<String> {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let collected = lines.clone();
    lua.set_output(Box::new(move |line| {
        collected.lock().expect("not poisoned").push(line.to_owned())
    }));
    let chunk = lua.load(source, "probe.lua").expect("the chunk compiles");
    lua.call(chunk, &[]).expect("the chunk runs");
    lines.lock().expect("not poisoned").clone()
}

#[test]
fn the_profile_has_what_the_installs_stdlib_needs() {
    let Some(mut lua) = profile() else {
        println!("NOT RUN (no Project Zomboid install found; set KAHLUA_PZ_GAME_DIR)");
        return;
    };
    for name in ["ipairs", "pairs", "assert", "newrandom", "pcall", "print", "unpack"] {
        assert!(
            matches!(lua.get_global(name), Value::Function(_)),
            "{name} is {:?}",
            lua.get_global(name)
        );
    }
    let fields = printed(
        &mut lua,
        "print(type(table.sort), type(table.ipairs), type(table.pairs), type(table.concat))\n\
         print(type(string.len), type(string.rep), type(string.gmatch), type(string.format))\n\
         print(type(math.max), type(math.min), type(math.floor), type(coroutine.wrap))",
    );
    assert_eq!(
        fields,
        [
            "function\tfunction\tfunction\tfunction",
            "function\tfunction\tfunction\tfunction",
            "function\tfunction\tfunction\tfunction",
        ]
    );
}

/// `ipairs` is the game's `table.ipairs`, and Lua 5.1 says what it walks: 1 upwards, stopping at the first nil.
#[test]
fn ipairs_walks_from_one_and_stops_at_the_first_nil() {
    let Some(mut lua) = profile() else {
        println!("NOT RUN (no Project Zomboid install found; set KAHLUA_PZ_GAME_DIR)");
        return;
    };
    let lines = printed(
        &mut lua,
        "local seen = {}\n\
         for i, v in ipairs({ 10, 20, 30 }) do seen[#seen + 1] = i .. ':' .. v end\n\
         print(table.concat(seen, ' '), #seen)\n\
         local stops = 0\n\
         for _ in ipairs({ 1, nil, 3 }) do stops = stops + 1 end\n\
         print(stops)\n\
         local empty = 0\n\
         for _ in ipairs({}) do empty = empty + 1 end\n\
         print(empty)\n\
         print(select('#', ipairs({})), type((ipairs({}))))",
    );
    assert_eq!(lines, ["1:10 2:20 3:30\t3", "1", "0", "3\tfunction"]);
}

/// The install's own `stdlib.lua` is what the profile loaded: its `table.sort` is the quicksort in that file,
/// which sorts `#tbl` elements with or without a comparator.
#[test]
fn table_sort_is_the_installs_own_quicksort() {
    let Some(mut lua) = profile() else {
        println!("NOT RUN (no Project Zomboid install found; set KAHLUA_PZ_GAME_DIR)");
        return;
    };
    let lines = printed(
        &mut lua,
        "local t = { 5, 3, 9, 1 }\n\
         table.sort(t)\n\
         print(table.concat(t, ','))\n\
         table.sort(t, function(a, b) return a > b end)\n\
         print(table.concat(t, ','))",
    );
    assert_eq!(lines, ["1,3,5,9", "9,5,3,1"]);
}

/// The game's `TableLib` hands every `ipairs` call its one static `ipairs_iterator` (the `pairssnapshot` probe
/// records `rawequal` of two of them as true in the game), and the iterator outlives a collection.
#[test]
fn ipairs_hands_every_call_one_iterator_and_preserves_the_table_argument() {
    let Some(mut lua) = profile() else { return };
    lua.gc_stress(std::env::var_os("KAHLUA_GC_STRESS").is_some());
    let lines = printed(
        &mut lua,
        r#"
        local factory, t = ipairs, {"first", "second"}
        local function make(factory, t)
            local f, state, start = factory(t, "unused argument")
            return f, state, start
        end
        local f, state, start = make(factory, t)
        local g, state2, start2 = make(factory, t)
        collectgarbage("collect")
        print(f == g, state == t, state2 == t, start, start2)
        print(f(state, start))
        print(g(state2, 1))
    "#,
    );
    assert_eq!(lines, ["true\ttrue\ttrue\t0\t0", "1\tfirst", "2\tsecond"]);
}
