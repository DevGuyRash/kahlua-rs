use super::{
    NativeClosure, NativeCode, Vm,
    execute::CallStyle,
    meta::{Lookup, Name},
};
use std::mem::size_of;

use crate::{Error, Heap, StrRef, TableRef, Value, ValueType, value::FnRef};

/// The arguments and result stack of one native call.
///
/// Arguments are indexed from one and native upvalues from zero. A callback through
/// `call`, `index`, `set_index` or `tostring` can run the collector. Push any live
/// heap values the callback will need afterward, unless an existing root already owns them.
pub struct Ctx<'a> {
    pub(crate) vm: &'a mut Vm,
    /// The three numbers of the running frame a native reads: where its arguments start, where they
    /// end and its own result area begins, and the closure it was called as. A whole frame is wide
    /// and copying one into every native call costs more than these.
    pub(super) base: usize,
    pub(super) top: usize,
    pub(super) function: FnRef,
}

impl Ctx<'_> {
    pub fn nargs(&self) -> usize {
        self.top - self.base
    }

    pub fn arg(&self, n: usize) -> Value {
        if n == 0 || n > self.nargs() {
            Value::Nil
        } else {
            self.vm.stack[self.base + n - 1]
        }
    }

    pub fn push(&mut self, value: Value) -> Result<(), Error> {
        // Kahlua also counts the function slots below this physical register stack.
        let (slack, len) = {
            let co = &self.vm.running;
            (co.frames.last().map_or(0, |frame| frame.slack), self.vm.stack.len())
        };
        if len + 1 + slack > self.vm.max_stack {
            return Err(Error::of(crate::ErrorKind::StackOverflow, "Stack overflow"));
        }
        self.vm.heap.charge_stack(size_of::<Value>())?;
        self.vm.stack.push(value);
        Ok(())
    }

    pub fn push_str(&mut self, text: &str) -> Result<(), Error> {
        let string = self.heap().intern(text)?;
        self.push(Value::Str(string))
    }

    /// How many values this native has pushed: the size of its result area.
    ///
    /// The area sits above the arguments and survives a [`Self::call`], so a native anchors a heap
    /// value by pushing it once and overwriting that slot each time round a loop, rather than
    /// pushing a slot per iteration.
    pub fn pushed(&self) -> usize {
        self.vm.stack.len() - self.top
    }

    /// A value this native pushed, read back after a call that may have collected.
    pub fn pushed_at(&self, index: usize) -> Value {
        self.vm.stack.get(self.top + index).copied().unwrap_or(Value::Nil)
    }

    pub fn replace_pushed(&mut self, index: usize, value: Value) -> Result<(), Error> {
        let at = self.top + index;
        if at >= self.vm.stack.len() {
            return Err(Error::runtime("invalid pushed value index"));
        }
        self.vm.set(at, value);
        Ok(())
    }

    /// Keeps `count` pushed values, dropping the rest or padding with nil: Kahlua's `setTop`.
    pub fn set_pushed(&mut self, count: usize) -> Result<(), Error> {
        self.vm.stack_resize(self.top + count)
    }

    /// Makes this call's own area hold `count` values, over its arguments: `LuaCallFrame.setTop`.
    ///
    /// Kahlua's `unpack` and `string.byte` build a result of any size this way, so the results take
    /// the arguments' slots instead of slots above them and the stack limit falls in the same place.
    /// The arguments are gone afterwards, so read them first, write the results with
    /// [`Self::set_slot`], and return `Ret::Values(count)`. Not to be mixed with [`Self::push`].
    pub fn set_top(&mut self, count: usize) -> Result<(), Error> {
        self.vm.stack_resize(self.base + count)
    }

    /// Writes slot `index` of this call's own area, counted from zero: `LuaCallFrame.set`.
    pub fn set_slot(&mut self, index: usize, value: Value) -> Result<(), Error> {
        let at = self.base + index;
        if at >= self.vm.stack.len() {
            return Err(Error::runtime("invalid result index"));
        }
        self.vm.set(at, value);
        Ok(())
    }

    pub fn upvalue(&self, i: usize) -> Value {
        self.vm
            .heap
            .native(self.function)
            .upvalues
            .get(i)
            .copied()
            .unwrap_or(Value::Nil)
    }

    pub fn set_upvalue(&mut self, i: usize, value: Value) -> Result<(), Error> {
        let closure = self.vm.heap.natives.get_mut(self.function.arena_handle());
        let slot = closure
            .upvalues
            .get_mut(i)
            .ok_or_else(|| Error::runtime("invalid native upvalue index"))?;
        *slot = value;
        Ok(())
    }

    /// The running coroutine's environment (`LuaCallFrame.getEnvironment`).
    pub fn environment(&self) -> TableRef {
        self.vm.environment()
    }

    /// Instantiate a compiled prototype as a Lua function over `env`.
    pub fn load_proto(&mut self, proto: &crate::Proto, chunk_name: &str, env: TableRef) -> Result<crate::FnRef, Error> {
        self.vm.load_proto(proto, chunk_name, env)
    }

    /// The behaviours the state answers with.
    pub fn dialect(&self) -> crate::Dialect {
        self.vm.dialect
    }

    pub fn heap(&mut self) -> &mut Heap {
        &mut self.vm.heap
    }

    pub fn globals(&self) -> TableRef {
        self.vm.environment()
    }

    pub fn registry(&self) -> TableRef {
        self.vm.registry
    }

    pub fn set_type_metatable(&mut self, kind: ValueType, table: Option<TableRef>) {
        self.vm.set_type_metatable(kind, table);
    }

    pub fn new_native(&mut self, name: &str, func: super::NativeFn, upvalues: &[Value]) -> Result<FnRef, Error> {
        self.new_code(name, NativeCode::Host(func), upvalues)
    }

    pub(crate) fn new_code(&mut self, name: &str, code: NativeCode, upvalues: &[Value]) -> Result<FnRef, Error> {
        self.vm.heap.new_native(NativeClosure::named(name, code, upvalues))
    }

    pub fn call(&mut self, function: Value, args: &[Value]) -> Result<Vec<Value>, Error> {
        self.vm.call_boundary(function, args).map_err(Error::project_to_host)
    }

    /// `object[key]` as the VM reads it, `__index` included. A metamethod runs Lua, which can collect: keep
    /// any heap reference needed afterwards on the Lua stack.
    pub fn index(&mut self, object: Value, key: Value) -> Result<Value, Error> {
        match self.vm.find_index(object, key).map_err(Error::project_to_host)? {
            Lookup::Value(value) => Ok(value),
            Lookup::Call(fun) => self
                .call_meta(fun, [object, key, Value::Nil])
                .map_err(Error::project_to_host),
        }
    }

    /// `object[key] = value` as the VM assigns it, `__newindex` included. A metamethod runs Lua, which can
    /// collect: keep any heap reference needed afterwards on the Lua stack.
    pub fn set_index(&mut self, object: Value, key: Value, value: Value) -> Result<(), Error> {
        if let Some(fun) = self
            .vm
            .find_newindex(object, key, value)
            .map_err(Error::project_to_host)?
        {
            self.call_meta(fun, [object, key, value])
                .map_err(Error::project_to_host)?;
        }
        Ok(())
    }

    pub(crate) fn call_meta(&mut self, fun: Value, args: [Value; 3]) -> Result<Value, Error> {
        self.vm
            .call_boundary_with_style(fun, &args, CallStyle::Direct)
            .map(|values| values.first().copied().unwrap_or(Value::Nil))
    }

    /// `tostring(value)`, `__tostring` included. A metamethod runs Lua, which can collect: keep any heap
    /// reference needed afterwards on the Lua stack.
    pub fn tostring(&mut self, value: Value) -> Result<StrRef, Error> {
        self.tostring_value(value)
            .map_err(Error::project_to_host)
            .and_then(|value| match value {
                Value::Str(s) => Ok(s),
                _ => Err(Error::runtime("expected a string")),
            })
    }

    pub(crate) fn tostring_value(&mut self, value: Value) -> Result<Value, Error> {
        if let Some(string) = self.vm.raw_string(value)? {
            return Ok(Value::Str(string));
        }
        let fallback = match value {
            Value::Function(f) => {
                let (kind, index) = if f.is_native() {
                    ("function", f.arena_handle().index)
                } else {
                    ("closure", f.index)
                };
                format!("{kind} 0x{index}")
            }
            Value::Nil | Value::Bool(_) => self.vm.heap.java_string(value, true),
            _ if self.vm.dialect.tostring_writes_entries => return self.tostring_with_entries(value),
            _ => {
                let fun = self.vm.meta(value, Name::ToString)?;
                if !fun.is_nil() {
                    let result = self.call_meta(fun, [value, Value::Nil, Value::Nil])?;
                    if matches!(result, Value::Nil | Value::Str(_)) {
                        return Ok(result);
                    }
                    return Err(self.vm.cast_error(result, crate::java::class::STRING));
                }
                let units = self.vm.heap.java_units(value, true);
                return self.heap().intern_units(&units).map(Value::Str);
            }
        };
        self.heap().intern(&fallback).map(Value::Str)
    }

    /// `tostring` of a table, userdata or thread as the game's `KahluaUtil.tostring` answers it
    /// (`Dialect::tostring_writes_entries`): a table's own `tostring` function, then `__tostring`, each result
    /// converted as `String.valueOf` converts it; else, for a table, its name and identity and its entries.
    fn tostring_with_entries(&mut self, value: Value) -> Result<Value, Error> {
        if let Value::Table(_) = value {
            let key = Value::Str(self.heap().intern("tostring")?);
            let method = self.index(value, key)?;
            if let Value::Function(_) = method {
                let result = self.call_meta(method, [value, Value::Nil, Value::Nil])?;
                return self.java_text(result);
            }
        }
        let fun = self.vm.meta(value, Name::ToString)?;
        if !fun.is_nil() {
            let result = self.call_meta(fun, [value, Value::Nil, Value::Nil])?;
            return self.java_text(result);
        }
        let Value::Table(table) = value else {
            let text = self.vm.heap.java_units(value, true);
            return self.heap().intern_units(&text).map(Value::Str);
        };
        // The name first and the keys after it, as `KahluaUtil.tostring` calls `tableToString` before it takes
        // the table's iterator: a name lookup that runs Lua can add an entry, and the game lists it.
        let mut text = self.table_text(table)?;
        // The table's own iterator, as `table.pairs` makes it: over the keys as they are now for a
        // `KahluaTableImpl`, over the live array for a `KahluaArray`.
        let cursor = if self.heap().table(table).is_array() {
            self.heap().new_userdata(crate::TableCursor::default())?
        } else {
            let keys: Vec<Value> = self.heap().table(table).entries().map(|(key, _)| key).collect();
            let cursor = self.heap().new_userdata(crate::TableCursor::over_keys())?;
            self.heap().set_userdata_slots(cursor, keys)?;
            cursor
        };
        // What is anchored on the stack while the entries are written comes off again, whatever happens, so
        // a caller of `Ctx::tostring` finds its own result area as it left it.
        let mark = self.vm.stack.len();
        let written = self.write_entries(table, cursor, &mut text);
        self.vm.stack_truncate(mark);
        written?;
        self.heap().intern_units(&text).map(Value::Str)
    }

    /// "{ k=v, k=v }" for `tostring_with_entries`, walking `cursor` as the game's `KahluaUtil.tostring` walks
    /// the table's iterator. The cursor is held on the stack, and each value, read when the iterator advances
    /// and so before its key's text is written, in a stack slot of its own: a key's or value's name lookup can
    /// run Lua, which can collect, and can change the table.
    fn write_entries(&mut self, table: TableRef, cursor: crate::UdRef, text: &mut Vec<u16>) -> Result<(), Error> {
        self.push(Value::Userdata(cursor))?;
        self.push(Value::Nil)?;
        let anchor = self.pushed() - 1;
        text.extend("{ ".encode_utf16());
        let mut first = true;
        while let Some((key, entry)) = self.heap().next_pair(table, cursor) {
            if !first {
                text.extend(", ".encode_utf16());
            }
            first = false;
            self.replace_pushed(anchor, entry)?;
            self.entry_text(text, key)?;
            text.push(u16::from(b'='));
            self.entry_text(text, entry)?;
        }
        text.extend(" }".encode_utf16());
        Ok(())
    }

    /// A key or value in a table's entries: a table as its name and identity, anything else as `tostring`.
    fn entry_text(&mut self, text: &mut Vec<u16>, value: Value) -> Result<(), Error> {
        if let Value::Table(table) = value {
            text.extend(self.table_text(table)?);
            return Ok(());
        }
        let Value::Str(string) = self.tostring_value(value)? else {
            unreachable!("tostring of anything but a table is a string here");
        };
        text.extend(self.vm.heap.string(string).units());
        Ok(())
    }

    /// `KahluaUtil.tableToString`: a table's name, its `Type` read as the VM reads a field (`__index` and all)
    /// when that is a string, else "table", then its identity.
    fn table_text(&mut self, table: TableRef) -> Result<Vec<u16>, Error> {
        let key = Value::Str(self.heap().intern("Type")?);
        let mut text: Vec<u16> = match self.index(Value::Table(table), key)? {
            Value::Str(name) => self.vm.heap.string(name).units().collect(),
            _ => "table".encode_utf16().collect(),
        };
        text.extend(format!(" 0x{}", table.index).encode_utf16());
        Ok(text)
    }

    /// What `String.valueOf` makes of a value a `tostring` method returned: a string as itself, nil as "null",
    /// a number as `Double.toString` writes it, anything else as Java writes it.
    fn java_text(&mut self, value: Value) -> Result<Value, Error> {
        if let Value::Str(_) = value {
            return Ok(value);
        }
        let text = self.vm.heap.java_units(value, false);
        self.heap().intern_units(&text).map(Value::Str)
    }

    /// Fails with [`crate::ErrorKind::Interrupt`] once the host has raised the interrupt flag. The interpreter
    /// checks the flag at calls and backward jumps; a native function that loops over input of any size
    /// (`table.insert` shifting a long table, `table.concat`) checks it here, so a deadline stops it too.
    pub fn poll_interrupt(&self) -> Result<(), Error> {
        if self.vm.interrupt.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(Error::of(crate::ErrorKind::Interrupt, "interrupted"));
        }
        Ok(())
    }

    pub fn error_str(&mut self, message: impl Into<String>) -> Error {
        Error::runtime(message)
    }

    pub fn require_arg(&self, n: usize, function: &str) -> Result<Value, Error> {
        let value = self.arg(n);
        if value.is_nil() {
            Err(self.vm.missing_argument(n, function))
        } else {
            Ok(value)
        }
    }

    pub fn check_str(&mut self, n: usize, function: &str) -> Result<StrRef, Error> {
        let value = self.require_arg(n, function)?;
        self.vm
            .raw_string(value)?
            .ok_or_else(|| Self::argument_error(n, function, "string", "nil"))
    }

    pub fn check_number(&self, n: usize, function: &str) -> Result<f64, Error> {
        let value = self.require_arg(n, function)?;
        self.vm
            .raw_number(value)
            .ok_or_else(|| Self::argument_error(n, function, "double", "nil"))
    }

    pub fn opt_number(&self, n: usize) -> Option<f64> {
        self.vm.raw_number(self.arg(n))
    }

    pub fn argument_error(n: usize, function: &str, expected: &str, got: &str) -> Error {
        Error::runtime(format!(
            "bad argument #{n} to '{function}' ({expected} expected, got {got})"
        ))
    }
}
