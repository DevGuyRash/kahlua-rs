//! `TableLib`: Kahlua's table library, including its own `pairs`.

use kahlua_java::number_to_string;

use crate::{
    Ctx, Error, Lua, NativeFn, Ret, TableCursor, TableRef, Value,
    java::{self, class},
};

pub fn register(lua: &mut Lua) -> Result<(), Error> {
    let table = lua.heap_mut().new_table()?;
    // TableLib.java:36-54 registers them in this order; the port's tables keep insertion order.
    let functions: &[(&str, &str, NativeFn)] = &[
        ("concat", "table.concat", concat),
        ("insert", "table.insert", insert),
        ("remove", "table.remove", remove),
        ("newarray", "table.newarray", newarray),
        ("pairs", "table.pairs", pairs),
        ("isempty", "table.isempty", isempty),
        ("wipe", "table.wipe", wipe),
    ];
    for &(key, name, function) in functions {
        lua.register_java_native(table, key, name, function, crate::vm::JavaNativeIdentity::TableLib)?;
    }
    lua.set_global("table", Value::Table(table))
}

/// `TableLib.getTable`: the argument count, then Java's cast of the first argument.
fn get_table(ctx: &Ctx<'_>) -> Result<Option<TableRef>, Error> {
    if ctx.nargs() < 1 {
        return Err(Error::runtime("expected table, got no arguments"));
    }
    table_arg(ctx, 1)
}

/// The table argument, or `None` for a nil: a Java null passes the cast and fails at the first method the
/// library calls on it, which [`table_of`] raises.
fn table_arg(ctx: &Ctx<'_>, n: usize) -> Result<Option<TableRef>, Error> {
    match ctx.arg(n) {
        Value::Table(table) => Ok(Some(table)),
        Value::Nil => Ok(None),
        value => Err(ctx.vm.cast_error(value, class::KAHLUA_TABLE)),
    }
}

/// A `KahluaTable` method on the table a `TableLib` function was handed. Most of them are static, so the table
/// is the third slot of their frames.
fn table_of(ctx: &Ctx<'_>, table: Option<TableRef>, method: &str, game_name: &'static str) -> Result<TableRef, Error> {
    table.ok_or_else(|| {
        java::invoke_with(
            ctx.dialect(),
            method,
            java::Null::NamedSlot(java::STATIC_TABLE, game_name),
        )
    })
}

/// The same for `TableLib`'s two instance methods.
fn table_in_method(ctx: &Ctx<'_>, table: Option<TableRef>, method: &str) -> Result<TableRef, Error> {
    table.ok_or_else(|| {
        java::invoke_with(
            ctx.dialect(),
            method,
            java::Null::NamedSlot(java::METHOD_TABLE, "table"),
        )
    })
}

/// `KahluaUtil.rawTonumber(...).intValue()`. Kahlua reaches through the result without a check, so a value
/// that is neither a number nor a numeric string raises Java's own null, named by where that site keeps it:
/// `concat` in a local of its own, `insert` and `remove` straight out of the call.
fn position_arg(ctx: &Ctx<'_>, n: usize, null: java::Null) -> Result<i32, Error> {
    ctx.vm
        .raw_number(ctx.arg(n))
        .map(|number| number as i32)
        .ok_or_else(|| java::invoke_with(ctx.dialect(), java::INT_VALUE, null))
}

/// `KahluaUtil.rawTostring`, appended to a `StringBuffer`: anything but a string or a number
/// is a Java null, which `StringBuffer.append` writes as "null".
fn raw_tostring(ctx: &mut Ctx<'_>, value: Value) -> Vec<u16> {
    match value {
        Value::Str(string) => ctx.heap().string(string).units().collect(),
        Value::Number(number) => number_to_string(number).encode_utf16().collect(),
        _ => "null".encode_utf16().collect(),
    }
}

fn key(index: i32) -> Value {
    Value::Number(f64::from(index))
}

/// `table.len()`: Kahlua's border search, through the metatable where the dialect reads through it.
fn length(ctx: &mut Ctx<'_>, table: TableRef) -> Result<i32, Error> {
    Ok(ctx.heap().length(table)? as i32)
}

fn concat(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let table = get_table(ctx)?;
    let nargs = ctx.nargs();
    let separator = if nargs >= 2 {
        raw_tostring(ctx, ctx.arg(2))
    } else {
        Vec::new()
    };
    let first = if nargs >= 3 {
        position_arg(ctx, 3, java::Null::NamedSlot(java::CONCAT_FIRST, "firstDouble"))?
    } else {
        1
    };
    let last = if nargs >= 4 {
        position_arg(ctx, 4, java::Null::NamedSlot(java::CONCAT_LAST, "lastDouble"))?
    } else {
        let table = table_of(ctx, table, java::TABLE_LEN, "table")?;
        length(ctx, table)?
    };
    let mut buffer = Vec::new();
    for index in first..=last {
        ctx.poll_interrupt()?;
        let table = table_of(ctx, table, java::TABLE_RAWGET, "table")?;
        if index > first {
            buffer.extend_from_slice(&separator);
        }
        let value = ctx.heap().get(table, key(index))?;
        buffer.extend(raw_tostring(ctx, value));
    }
    let result = ctx.heap().intern_units(&buffer)?;
    ctx.push(Value::Str(result))?;
    Ok(Ret::Values(1))
}

fn insert(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    if ctx.nargs() < 2 {
        return Err(Error::runtime("Not enough arguments"));
    }
    // `TableLib.insert` reads the border before it looks at the argument count, so a nil table fails there
    // whichever form it was called in (TableLib.java:208–220).
    let table = table_of(ctx, table_arg(ctx, 1)?, java::TABLE_LEN, "t")?;
    let end = length(ctx, table)? + 1;
    let (position, element) = if ctx.nargs() > 2 {
        (
            position_arg(ctx, 2, java::Null::Result(java::RAW_TONUMBER))?,
            ctx.arg(3),
        )
    } else {
        (end, ctx.arg(2))
    };
    // TableLib.insert(KahluaThread, KahluaTable, int, Object) shifts with __index and
    // __newindex in play, and re-reads the border after the position was taken from it.
    let len = length(ctx, table)?;
    for index in (position..=len).rev() {
        ctx.poll_interrupt()?;
        let value = ctx.index(Value::Table(table), key(index))?;
        ctx.set_index(Value::Table(table), key(index + 1), value)?;
    }
    ctx.set_index(Value::Table(table), key(position), element)?;
    Ok(Ret::Values(0))
}

fn remove(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    // The border again, read before the argument count as `TableLib.remove` reads it.
    let table = table_of(ctx, get_table(ctx)?, java::TABLE_LEN, "t")?;
    let end = length(ctx, table)?;
    let position = if ctx.nargs() > 1 {
        position_arg(ctx, 2, java::Null::Result(java::RAW_TONUMBER))?
    } else {
        end
    };
    let removed = ctx.index(Value::Table(table), key(position))?;
    // The result stays on the stack, so the shifts below cannot collect it.
    ctx.push(removed)?;
    let len = length(ctx, table)?;
    for index in position..len {
        ctx.poll_interrupt()?;
        let value = ctx.index(Value::Table(table), key(index + 1))?;
        ctx.set_index(Value::Table(table), key(index), value)?;
    }
    ctx.set_index(Value::Table(table), key(len), Value::Nil)?;
    Ok(Ret::Values(1))
}

/// `new KahluaArray()` filled from one table's `1..#t` or from every argument.
///
/// TableLib.java:118–132 fills it from the top index down, so the first `rawset` sizes the array
/// once and the rest land inside it.
fn newarray(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let nargs = ctx.nargs();
    let array = ctx.heap().new_array()?;
    // The array is not rooted anywhere yet, so hold it on the stack across the copy, which allocates.
    ctx.push(Value::Table(array))?;
    match ctx.arg(1) {
        Value::Table(source) if nargs == 1 => {
            let len = length(ctx, source)?;
            for index in (1..=len).rev() {
                let value = ctx.heap().get(source, key(index))?;
                ctx.heap().rawset(array, key(index), value)?;
            }
        }
        _ => {
            for index in (1..=nargs).rev() {
                let value = ctx.arg(index);
                ctx.heap().rawset(array, key(index as i32), value)?;
            }
        }
    }
    Ok(Ret::Values(1))
}

fn pairs(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    if ctx.nargs() < 1 {
        return Err(Error::runtime("Not enough arguments"));
    }
    let Value::Table(table) = ctx.arg(1) else {
        return Err(Error::runtime("Expected a table"));
    };
    // KahluaTableIterator over the entries, as a native closure over a cursor. A dialect whose iterator copies
    // the keys when it is made (`Dialect::pairs_snapshot`) keeps them in the cursor's slots, where the collector
    // traces them.
    // A `KahluaArray`, which `table.newarray` makes, has its own live iterator in the game too.
    let array = ctx.heap().table(table).is_array();
    let cursor = if ctx.vm.dialect.pairs_snapshot && !array {
        let keys: Vec<Value> = ctx.heap().table(table).entries().map(|(key, _)| key).collect();
        let cursor = ctx.heap().new_userdata(TableCursor::over_keys())?;
        ctx.heap().set_userdata_slots(cursor, keys)?;
        cursor
    } else {
        ctx.heap().new_userdata(TableCursor::default())?
    };
    let iterator = ctx.new_code(
        "table.pairs iterator",
        crate::vm::NativeCode::PairsStep,
        &[Value::Table(table), Value::Userdata(cursor)],
    )?;
    ctx.vm.heap.natives.get_mut(iterator.arena_handle()).java_identity = Some(if array {
        crate::vm::JavaNativeIdentity::ArrayIterator
    } else {
        crate::vm::JavaNativeIdentity::TableIterator
    });
    ctx.push(Value::Function(iterator))?;
    Ok(Ret::Values(1))
}

/// Install the raw integer iterator used by profiles with a native table.ipairs.
///
/// The game's `TableLib` keeps one static `ipairs_iterator` and hands it to every call, so the iterator is made
/// once here and `table.ipairs` carries it.
pub fn register_raw_ipairs(lua: &mut Lua, table: TableRef) -> Result<(), Error> {
    let step = lua.vm.heap.new_native(crate::vm::NativeClosure::ipairs_step())?;
    let native = lua.register_code_capturing(
        table,
        "ipairs",
        "table.ipairs",
        crate::vm::NativeCode::IPairs,
        &[Value::Function(step)],
    )?;
    lua.vm.heap.natives.get_mut(native.arena_handle()).java_identity = Some(crate::vm::JavaNativeIdentity::TableLib);
    Ok(())
}

/// A raw integer iterator for profiles that provide native Lua 5.1 ipairs: the one iterator `table.ipairs`
/// carries, the table and 0.
pub fn raw_ipairs(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let table = ctx.arg(1);
    if !matches!(table, Value::Table(_)) {
        return Err(Error::runtime("Expected a table"));
    }
    let step = ctx.upvalue(0);
    ctx.push(step)?;
    ctx.push(table)?;
    ctx.push(Value::Number(0.0))?;
    Ok(Ret::Values(3))
}

pub(crate) fn ipairs_step(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    if ctx.nargs() < 2 {
        return Err(Error::runtime("Not enough arguments"));
    }
    let Value::Table(table) = ctx.arg(1) else {
        return Err(Error::runtime("Expected a table"));
    };
    let index = match ctx.arg(2) {
        Value::Number(index) => index,
        _ => return Err(Error::runtime("Expected a number")),
    };
    // `t.rawget(i + 1)`, which reads through the metatable where the dialect does (`Heap::get`).
    let key = Value::Number(index + 1.0);
    let value = ctx.heap().get(table, key)?;
    if value.is_nil() {
        return Ok(Ret::Values(0));
    }
    ctx.push(key)?;
    ctx.push(value)?;
    Ok(Ret::Values(2))
}

pub(crate) fn iterate(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let (Value::Table(table), Value::Userdata(reference)) = (ctx.upvalue(0), ctx.upvalue(1)) else {
        unreachable!("table.pairs builds the iterator with a table and a cursor");
    };
    let pair = ctx.heap().next_pair(table, reference);
    // An exhausted KahluaTableIterator returns no values at all.
    let Some((key, value)) = pair else {
        return Ok(Ret::Values(0));
    };
    ctx.push(key)?;
    ctx.push(value)?;
    Ok(Ret::Values(2))
}

fn isempty(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    // `isempty` and `wipe` are instance methods of `TableLib`, so their frames hold the table one slot higher
    // than the static ones above.
    let table = table_in_method(ctx, get_table(ctx)?, java::TABLE_IS_EMPTY)?;
    let empty = ctx.heap().table(table).is_empty();
    ctx.push(Value::Bool(empty))?;
    Ok(Ret::Values(1))
}

fn wipe(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
    let table = table_in_method(ctx, get_table(ctx)?, java::TABLE_WIPE)?;
    let keys: Vec<Value> = ctx.heap().table(table).entries().map(|(key, _)| key).collect();
    for key in keys {
        ctx.heap().rawset(table, key, Value::Nil)?;
    }
    Ok(Ret::Values(0))
}

#[cfg(test)]
mod tests {
    use crate::{
        Ctx, Error, Lua, Ret, TableRef, Value,
        java::{self, class},
    };

    /// Calls `table.<name>`, as Lua code would.
    fn call(lua: &mut Lua, name: &str, args: &[Value]) -> Result<Vec<Value>, Error> {
        let Value::Table(library) = lua.get_global("table") else {
            panic!("table library is registered");
        };
        let function = lua
            .heap()
            .rawget(library, Value::Str(lua.heap().find_string(name).unwrap()));
        assert!(!function.is_nil(), "table.{name} is registered");
        lua.call(function, args)
    }

    fn one(lua: &mut Lua, name: &str, args: &[Value]) -> Value {
        call(lua, name, args).unwrap().first().copied().unwrap_or(Value::Nil)
    }

    fn failure(lua: &mut Lua, name: &str, args: &[Value]) -> String {
        let error = call(lua, name, args).unwrap_err();
        error.message.as_deref().unwrap_or("<raised value>").to_string()
    }

    fn text(lua: &Lua, value: Value) -> String {
        match value {
            Value::Str(string) => lua.heap().string(string).to_utf8_lossy(),
            other => panic!("expected a string, got {other:?}"),
        }
    }

    fn string(lua: &mut Lua, value: &str) -> Value {
        Value::Str(lua.heap_mut().intern(value).unwrap())
    }

    fn number(value: f64) -> Value {
        Value::Number(value)
    }

    /// A table holding the values at 1..n, as a Lua constructor would build it.
    fn array(lua: &mut Lua, values: &[Value]) -> TableRef {
        let table = lua.heap_mut().new_table().unwrap();
        for (index, &value) in values.iter().enumerate() {
            lua.heap_mut()
                .rawset(table, Value::Number(index as f64 + 1.0), value)
                .unwrap();
        }
        table
    }

    fn strings(lua: &mut Lua, values: &[&str]) -> TableRef {
        let values: Vec<Value> = values.iter().map(|&value| string(lua, value)).collect();
        array(lua, &values)
    }

    fn at(lua: &Lua, table: TableRef, index: f64) -> Value {
        lua.heap().rawget(table, Value::Number(index))
    }

    #[test]
    fn the_library_holds_kahluas_seven_functions_in_order() {
        let lua = Lua::new_bare();
        let Value::Table(library) = lua.get_global("table") else {
            panic!("table library is registered");
        };
        let names: Vec<String> = lua
            .heap()
            .table(library)
            .entries()
            .map(|(key, _)| text(&lua, key))
            .collect();
        assert_eq!(
            names,
            ["concat", "insert", "remove", "newarray", "pairs", "isempty", "wipe"]
        );
    }

    #[test]
    fn concat_joins_the_border_with_a_separator_and_bounds() {
        // tests/upstream/table.lua:80-107.
        let mut lua = Lua::new_bare();
        let hello = strings(&mut lua, &["Hello", "World"]);
        let result = one(&mut lua, "concat", &[Value::Table(hello)]);
        assert_eq!(text(&lua, result), "HelloWorld");
        let space = string(&mut lua, " ");
        let result = one(&mut lua, "concat", &[Value::Table(hello), space]);
        assert_eq!(text(&lua, result), "Hello World");
        let result = one(&mut lua, "concat", &[Value::Table(hello), number(1.5)]);
        assert_eq!(text(&lua, result), "Hello1.5World");

        let abc = strings(&mut lua, &["a", "b", "c"]);
        for (first, last, expected) in [
            (1.0, 3.0, "a b c"),
            (2.0, 3.0, "b c"),
            (1.0, 2.0, "a b"),
            (1.0, 1.0, "a"),
            (100.0, 99.0, ""),
        ] {
            let result = one(
                &mut lua,
                "concat",
                &[Value::Table(abc), space, number(first), number(last)],
            );
            assert_eq!(text(&lua, result), expected, "concat bounds {first}..{last}");
        }
        let result = one(&mut lua, "concat", &[Value::Table(abc), space]);
        assert_eq!(text(&lua, result), "a b c");
    }

    #[test]
    fn concat_writes_java_nulls_for_values_and_separators_it_cannot_render() {
        let mut lua = Lua::new_bare();
        // StringBuffer.append((String) null) writes "null": TableLib.java:150-160.
        let nested = lua.heap_mut().new_table().unwrap();
        let table = array(&mut lua, &[number(1.0), Value::Table(nested), Value::Bool(true)]);
        let result = one(&mut lua, "concat", &[Value::Table(table)]);
        assert_eq!(text(&lua, result), "1nullnull");
        // The separator goes through rawTostring too, so a table separator is "null".
        let result = one(&mut lua, "concat", &[Value::Table(table), Value::Table(nested)]);
        assert_eq!(text(&lua, result), "1nullnullnullnull");
        // Keys past the border are missing values, which are nulls as well.
        let result = one(
            &mut lua,
            "concat",
            &[Value::Table(table), Value::Nil, number(4.0), number(5.0)],
        );
        assert_eq!(text(&lua, result), "nullnullnull");
    }

    #[test]
    fn insert_and_remove_shift_around_the_position() {
        // tests/upstream/table.lua:132-155.
        let mut lua = Lua::new_bare();
        let table = lua.heap_mut().new_table().unwrap();
        call(&mut lua, "insert", &[Value::Table(table), number(1.0)]).unwrap();
        assert_eq!(at(&lua, table, 1.0), number(1.0));
        assert_eq!(at(&lua, table, 2.0), Value::Nil);

        call(&mut lua, "insert", &[Value::Table(table), number(1.0), number(2.0)]).unwrap();
        assert_eq!(
            [at(&lua, table, 1.0), at(&lua, table, 2.0), at(&lua, table, 3.0)],
            [number(2.0), number(1.0), Value::Nil]
        );

        call(&mut lua, "insert", &[Value::Table(table), number(2.0), number(3.0)]).unwrap();
        assert_eq!(
            [
                at(&lua, table, 1.0),
                at(&lua, table, 2.0),
                at(&lua, table, 3.0),
                at(&lua, table, 4.0)
            ],
            [number(2.0), number(3.0), number(1.0), Value::Nil]
        );

        let removed = one(&mut lua, "remove", &[Value::Table(table), number(1.0)]);
        assert_eq!(removed, number(2.0));
        assert_eq!(
            [at(&lua, table, 1.0), at(&lua, table, 2.0), at(&lua, table, 3.0)],
            [number(3.0), number(1.0), Value::Nil]
        );
    }

    #[test]
    fn insert_without_a_position_appends_past_the_border() {
        let mut lua = Lua::new_bare();
        let table = array(&mut lua, &[number(10.0), number(20.0)]);
        call(&mut lua, "insert", &[Value::Table(table), number(30.0)]).unwrap();
        assert_eq!(at(&lua, table, 3.0), number(30.0));
        // A position past the border writes there and shifts nothing.
        call(&mut lua, "insert", &[Value::Table(table), number(9.0), number(90.0)]).unwrap();
        assert_eq!(at(&lua, table, 9.0), number(90.0));
        assert_eq!(at(&lua, table, 4.0), Value::Nil);
        assert_eq!(lua.heap().table(table).len(), 3);
    }

    #[test]
    fn remove_clears_the_border_even_when_the_position_is_past_it() {
        // TableLib.java:236-243 always assigns nil at the border, whatever the position was.
        let mut lua = Lua::new_bare();
        let table = array(&mut lua, &[number(1.0), number(2.0), number(3.0)]);
        let removed = one(&mut lua, "remove", &[Value::Table(table), number(100.0)]);
        assert_eq!(removed, Value::Nil);
        assert_eq!(at(&lua, table, 3.0), Value::Nil);
        assert_eq!(lua.heap().table(table).len(), 2);

        // With no position it takes the last element, and an empty table clears key 0.
        let removed = one(&mut lua, "remove", &[Value::Table(table)]);
        assert_eq!(removed, number(2.0));
        let empty = lua.heap_mut().new_table().unwrap();
        lua.heap_mut().rawset(empty, number(0.0), number(7.0)).unwrap();
        let removed = one(&mut lua, "remove", &[Value::Table(empty)]);
        assert_eq!(removed, number(7.0));
        assert!(lua.heap().table(empty).is_empty());
    }

    #[test]
    fn insert_and_remove_go_through_index_and_newindex() {
        // Kahlua's insert and remove use tableGet and tableSet, not rawget and rawset.
        let mut lua = Lua::new_bare();
        let proxy = lua.heap_mut().new_table().unwrap();
        let sink = lua.heap_mut().new_table().unwrap();
        let meta = lua.heap_mut().new_table().unwrap();
        let index = string(&mut lua, "__index");
        let newindex = string(&mut lua, "__newindex");
        lua.heap_mut().rawset(meta, index, Value::Table(sink)).unwrap();
        lua.heap_mut().rawset(meta, newindex, Value::Table(sink)).unwrap();
        lua.heap_mut().set_metatable(proxy, Some(meta));

        // The border is the raw one, 0, so the element lands at 1 through __newindex.
        call(&mut lua, "insert", &[Value::Table(proxy), number(9.0)]).unwrap();
        assert_eq!(at(&lua, proxy, 1.0), Value::Nil);
        assert_eq!(at(&lua, sink, 1.0), number(9.0));

        // remove reads through __index, and clears the raw border, which is still 0.
        let removed = one(&mut lua, "remove", &[Value::Table(proxy), number(1.0)]);
        assert_eq!(removed, number(9.0), "__index finds the value __newindex stored");
        assert_eq!(at(&lua, sink, 1.0), number(9.0), "key 1 was never the border");
        assert_eq!(at(&lua, sink, 0.0), Value::Nil);

        // Shifting a table that has entries of its own: __newindex only sees the new key.
        let table = array(&mut lua, &[number(1.0), number(2.0), number(3.0)]);
        lua.heap_mut().set_metatable(table, Some(meta));
        call(&mut lua, "insert", &[Value::Table(table), number(1.0), number(0.0)]).unwrap();
        assert_eq!(
            (1..=3).map(|i| at(&lua, table, f64::from(i))).collect::<Vec<_>>(),
            [number(0.0), number(1.0), number(2.0)]
        );
        assert_eq!(at(&lua, sink, 4.0), number(3.0), "the new key went to __newindex");
    }

    #[test]
    fn newarray_copies_arguments_or_one_table_in_ascending_order() {
        // tests/upstream/luaarray.lua:44-62.
        let mut lua = Lua::new_bare();
        let from_arguments = one(&mut lua, "newarray", &[number(40.0), number(50.0), number(60.0)]);
        let source = array(&mut lua, &[number(40.0), number(50.0), number(60.0)]);
        let from_table = one(&mut lua, "newarray", &[Value::Table(source)]);
        for array in [from_arguments, from_table] {
            let Value::Table(array) = array else {
                panic!("newarray returns a table");
            };
            assert!(lua.heap().table(array).is_array(), "newarray returns a KahluaArray");
            assert_eq!(
                lua.heap().table(array).entries().collect::<Vec<_>>(),
                [
                    (number(1.0), number(40.0)),
                    (number(2.0), number(50.0)),
                    (number(3.0), number(60.0))
                ],
                "the iteration order is the array's: 1, 2, 3"
            );
            assert_eq!(lua.heap().table(array).len(), 3);
            assert_eq!(at(&lua, array, 4.0), Value::Nil);
        }

        let empty = one(&mut lua, "newarray", &[]);
        let Value::Table(empty) = empty else {
            panic!("newarray returns a table");
        };
        assert!(lua.heap().table(empty).is_empty());

        // Two arguments where the first is a table: the table itself becomes element 1.
        let pair = one(&mut lua, "newarray", &[Value::Table(source), number(7.0)]);
        let Value::Table(pair) = pair else {
            panic!("newarray returns a table");
        };
        assert_eq!(at(&lua, pair, 1.0), Value::Table(source));
        assert_eq!(at(&lua, pair, 2.0), number(7.0));
    }

    /// `KahluaUtil.fail` from `KahluaArray.rawset`, through the state that renders the key.
    #[test]
    fn an_array_refuses_keys_that_are_not_its_own_indices() {
        let mut lua = Lua::new_bare();
        let Value::Table(array) = one(&mut lua, "newarray", &[number(40.0)]) else {
            panic!("newarray returns a table");
        };
        let key = string(&mut lua, "x");
        let failure = |lua: &mut Lua, key: Value| {
            lua.heap_mut()
                .rawset(array, key, number(1.0))
                .unwrap_err()
                .message
                .unwrap_or_default()
        };
        assert_eq!(failure(&mut lua, key), "Invalid table key: x");
        assert_eq!(failure(&mut lua, Value::Bool(false)), "Invalid table key: false");
        assert_eq!(failure(&mut lua, Value::Nil), "Invalid table key: null");
        // Java's concatenation renders the key, so a number reads as Double.toString writes it.
        assert_eq!(failure(&mut lua, number(-1.0)), "Invalid table key: -1.0");
        assert_eq!(failure(&mut lua, number(0.0)), "Index out of range: 0");
        assert_eq!(failure(&mut lua, number(-7.0)), "Index out of range: -7");
        // A failed cast names the array's own class, not the hash table's.
        let error = lua.vm.cast_error(Value::Table(array), class::STRING);
        assert_eq!(
            error.message.as_deref(),
            Some(
                "class se.krka.kahlua.vm.KahluaArray cannot be cast to class java.lang.String \
                 (se.krka.kahlua.vm.KahluaArray is in unnamed module of loader 'app'; java.lang.String is in \
                 module java.base of loader 'bootstrap')"
            )
        );
    }

    #[test]
    fn pairs_walks_every_entry_once_and_then_returns_nothing() {
        // tests/upstream/table.lua:1-23.
        let mut lua = Lua::new_bare();
        let values: Vec<Value> = (1..=100).map(|i| number(f64::from(i) * 3.0)).collect();
        let table = array(&mut lua, &values);
        let iterator = one(&mut lua, "pairs", &[Value::Table(table)]);
        let mut seen = Vec::new();
        loop {
            let results = lua.call(iterator, &[]).unwrap();
            if results.is_empty() {
                break;
            }
            assert_eq!(results.len(), 2, "an iterator step is a key and a value");
            seen.push((results[0], results[1]));
        }
        assert_eq!(seen.len(), 100);
        for (index, &(key, value)) in seen.iter().enumerate() {
            assert_eq!(key, number(index as f64 + 1.0));
            assert_eq!(value, number((index as f64 + 1.0) * 3.0));
        }
        // An exhausted iterator keeps returning nothing.
        assert!(lua.call(iterator, &[]).unwrap().is_empty());
    }

    #[test]
    fn pairs_iterators_are_independent_and_survive_collection() {
        let mut lua = Lua::new_bare();
        lua.gc_stress(true);
        let table = array(&mut lua, &[number(1.0), number(2.0), number(3.0)]);
        let first = one(&mut lua, "pairs", &[Value::Table(table)]);
        let pin = lua.pin(first);
        let second = one(&mut lua, "pairs", &[Value::Table(table)]);
        let pinned = lua.pin(second);
        assert_eq!(lua.call(first, &[]).unwrap()[0], number(1.0));
        assert_eq!(lua.call(first, &[]).unwrap()[0], number(2.0));
        assert_eq!(lua.call(second, &[]).unwrap()[0], number(1.0), "a fresh cursor");
        lua.gc_collect();
        assert_eq!(lua.call(first, &[]).unwrap()[0], number(3.0));
        assert!(lua.call(first, &[]).unwrap().is_empty());
        assert_eq!(lua.call(second, &[]).unwrap()[0], number(2.0));
        lua.unpin(pin);
        lua.unpin(pinned);
    }

    #[test]
    fn isempty_and_wipe_follow_the_live_entries() {
        // tests/upstream/table.lua:159-165.
        let mut lua = Lua::new_bare();
        let table = lua.heap_mut().new_table().unwrap();
        assert_eq!(one(&mut lua, "isempty", &[Value::Table(table)]), Value::Bool(true));
        let asd = string(&mut lua, "asd");
        lua.heap_mut().rawset(table, asd, Value::Bool(true)).unwrap();
        assert_eq!(one(&mut lua, "isempty", &[Value::Table(table)]), Value::Bool(false));
        lua.heap_mut().rawset(table, asd, Value::Nil).unwrap();
        assert_eq!(one(&mut lua, "isempty", &[Value::Table(table)]), Value::Bool(true));

        let table = array(&mut lua, &[number(1.0), number(2.0), number(3.0)]);
        lua.heap_mut().rawset(table, asd, Value::Bool(true)).unwrap();
        assert!(call(&mut lua, "wipe", &[Value::Table(table)]).unwrap().is_empty());
        assert!(lua.heap().table(table).is_empty());
        assert_eq!(lua.heap().table(table).len(), 0);
        assert_eq!(lua.heap().table(table).entries().count(), 0);
        // A wiped table takes new entries from the start, and pairs walks those.
        lua.heap_mut().rawset(table, number(1.0), number(5.0)).unwrap();
        assert_eq!(lua.heap().table(table).len(), 1);
        let iterator = one(&mut lua, "pairs", &[Value::Table(table)]);
        assert_eq!(lua.call(iterator, &[]).unwrap(), [number(1.0), number(5.0)]);
        assert!(lua.call(iterator, &[]).unwrap().is_empty());
    }

    #[test]
    fn insert_and_remove_use_the_border_search_over_holes() {
        // KahluaUtil.len over keys 1, 3 and 4 walks 3, 5, 4 and answers 4; insert appends at 5.
        let mut lua = Lua::new_bare();
        let table = lua.heap_mut().new_table().unwrap();
        for index in [1.0, 3.0, 4.0] {
            lua.heap_mut().rawset(table, number(index), number(index)).unwrap();
        }
        assert_eq!(lua.heap().table(table).len(), 4);
        call(&mut lua, "insert", &[Value::Table(table), number(99.0)]).unwrap();
        assert_eq!(at(&lua, table, 5.0), number(99.0));

        // With key 3 gone the border is 1, so remove takes element 1 and leaves the rest.
        lua.heap_mut().rawset(table, number(3.0), Value::Nil).unwrap();
        lua.heap_mut().rawset(table, number(5.0), Value::Nil).unwrap();
        assert_eq!(lua.heap().table(table).len(), 1);
        let removed = one(&mut lua, "remove", &[Value::Table(table)]);
        assert_eq!(removed, number(1.0));
        assert_eq!(at(&lua, table, 4.0), number(4.0));
    }

    #[test]
    fn the_arguments_kahlua_rejects_fail_with_its_own_messages() {
        let mut lua = Lua::new_bare();
        let table = lua.heap_mut().new_table().unwrap();
        // What a real upstream Kahlua2 raises at each of these, run through its own stdlib on OpenJDK 27.
        let double_to_table = java::cast(class::DOUBLE, class::KAHLUA_TABLE);
        for (name, null) in [
            (
                "concat",
                java::invoke(java::TABLE_LEN, java::Null::Slot(java::STATIC_TABLE)),
            ),
            (
                "remove",
                java::invoke(java::TABLE_LEN, java::Null::Slot(java::STATIC_TABLE)),
            ),
            (
                "isempty",
                java::invoke(java::TABLE_IS_EMPTY, java::Null::Slot(java::METHOD_TABLE)),
            ),
            (
                "wipe",
                java::invoke(java::TABLE_WIPE, java::Null::Slot(java::METHOD_TABLE)),
            ),
        ] {
            assert_eq!(failure(&mut lua, name, &[]), "expected table, got no arguments");
            assert_eq!(
                failure(&mut lua, name, &[number(1.0)]),
                double_to_table,
                "{name} with a number"
            );
            // Java casts null without complaint and fails on the first call through it.
            assert_eq!(
                failure(&mut lua, name, &[Value::Nil]),
                null.message.unwrap_or_default(),
                "{name} with nil"
            );
        }
        assert_eq!(failure(&mut lua, "insert", &[]), "Not enough arguments");
        assert_eq!(
            failure(&mut lua, "insert", &[Value::Table(table)]),
            "Not enough arguments"
        );
        assert_eq!(
            failure(&mut lua, "insert", &[number(1.0), number(1.0)]),
            double_to_table
        );
        // rawTonumber returns null for a table, and Kahlua calls intValue on it.
        assert_eq!(
            failure(
                &mut lua,
                "insert",
                &[Value::Table(table), Value::Table(table), number(1.0)]
            ),
            java::invoke(java::INT_VALUE, java::Null::Result(java::RAW_TONUMBER))
                .message
                .unwrap_or_default()
        );
        assert_eq!(
            failure(&mut lua, "remove", &[Value::Table(table), Value::Bool(true)]),
            java::invoke(java::INT_VALUE, java::Null::Result(java::RAW_TONUMBER))
                .message
                .unwrap_or_default()
        );
        assert_eq!(failure(&mut lua, "pairs", &[]), "Not enough arguments");
        assert_eq!(failure(&mut lua, "pairs", &[number(1.0)]), "Expected a table");
        assert_eq!(failure(&mut lua, "pairs", &[Value::Nil]), "Expected a table");
    }

    /// An `__index` that answers with a table nothing else holds.
    fn fresh_value(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        let table = ctx.heap().new_table()?;
        let key = ctx.arg(2);
        ctx.heap().rawset(table, Value::Number(0.0), key)?;
        ctx.push(Value::Table(table))?;
        Ok(Ret::Values(1))
    }

    /// An `__newindex` that keeps what it is handed in the "sink" global.
    fn store(ctx: &mut Ctx<'_>) -> Result<Ret, Error> {
        let Value::Table(sink) = ctx.vm.named_rawget(ctx.globals(), "sink") else {
            panic!("the test sets a sink global");
        };
        let (key, value) = (ctx.arg(2), ctx.arg(3));
        ctx.heap().rawset(sink, key, value)?;
        Ok(Ret::Values(0))
    }

    #[test]
    fn insert_shifts_over_holes_through_metamethods_while_collecting() {
        // The border of these keys is 10: the search probes 8, 12, 10 and 11, so the shift
        // crosses the holes at 5 and 6, where __index and __newindex answer instead.
        let mut lua = Lua::new_bare();
        let table = lua.heap_mut().new_table().unwrap();
        for index in [1.0, 2.0, 3.0, 4.0, 7.0, 8.0, 9.0, 10.0] {
            lua.heap_mut().rawset(table, number(index), number(index)).unwrap();
        }
        assert_eq!(lua.heap().table(table).len(), 10);
        let sink = lua.heap_mut().new_table().unwrap();
        lua.set_global("sink", Value::Table(sink)).unwrap();
        // Both tables are globals, so the collections below cannot reclaim them.
        lua.set_global("t", Value::Table(table)).unwrap();
        let meta = lua.heap_mut().new_table().unwrap();
        lua.register_in(meta, "__index", "__index", fresh_value).unwrap();
        lua.register_in(meta, "__newindex", "__newindex", store).unwrap();
        lua.heap_mut().set_metatable(table, Some(meta));

        lua.gc_stress(true);
        let marker = string(&mut lua, "marker");
        call(&mut lua, "insert", &[Value::Table(table), number(1.0), marker]).unwrap();
        lua.gc_collect();

        // Worked through by hand from TableLib.insert: the writes to 11, 6 and 5 find no key
        // of their own and go to __newindex, and the reads of 5 and 6 come from __index.
        assert_eq!(at(&lua, table, 1.0), marker);
        for (index, expected) in [(2.0, 1.0), (3.0, 2.0), (4.0, 3.0), (8.0, 7.0), (9.0, 8.0), (10.0, 9.0)] {
            assert_eq!(at(&lua, table, index), number(expected), "t[{index}]");
        }
        assert_eq!(at(&lua, sink, 11.0), number(10.0));
        assert_eq!(at(&lua, sink, 5.0), number(4.0));
        // The values __index made are still whole after the collections during the writes.
        for (table, index, expected) in [(table, 7.0, 6.0), (sink, 6.0, 5.0)] {
            let Value::Table(fresh) = at(&lua, table, index) else {
                panic!("expected the table __index answered with at {index}");
            };
            assert_eq!(at(&lua, fresh, 0.0), number(expected));
        }
    }

    #[test]
    fn numeric_strings_stand_in_for_positions_and_separators() {
        // rawTonumber and rawTostring coerce as Kahlua's own helpers do.
        let mut lua = Lua::new_bare();
        let table = strings(&mut lua, &["a", "b", "c"]);
        let two = string(&mut lua, "2");
        let dash = string(&mut lua, "-");
        let result = one(&mut lua, "concat", &[Value::Table(table), dash, two]);
        assert_eq!(text(&lua, result), "b-c");
        let numbered = array(&mut lua, &[number(1.0), number(2.0)]);
        call(&mut lua, "insert", &[Value::Table(numbered), two, number(9.0)]).unwrap();
        assert_eq!(at(&lua, numbered, 2.0), number(9.0));
        assert_eq!(at(&lua, numbered, 3.0), number(2.0));
    }
}
