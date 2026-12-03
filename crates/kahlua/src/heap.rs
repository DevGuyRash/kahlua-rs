use std::{any::Any, mem::size_of};

use crate::{
    Error, ErrorKind, FnRef, LuaStr, StrRef, Table, TableRef, UdRef, Value,
    string::Interner,
    table::BadSet,
    value::{CoRef, ProtoRef, UpRef},
    vm::{Coroutine, LoadedProto, LuaClosure, NativeClosure, ProtoData, UpValue},
};

pub const OUT_OF_MEMORY: &str = "not enough memory";

pub(crate) fn out_of_memory() -> Error {
    Error::of(ErrorKind::Memory, OUT_OF_MEMORY)
}

#[derive(Clone, Copy)]
pub(crate) struct Handle {
    pub index: u32,
    #[cfg(debug_assertions)]
    pub generation: u32,
}

struct Slot<T> {
    value: Option<T>,
    next_free: Option<u32>,
    marked: bool,
    #[cfg(debug_assertions)]
    generation: u32,
}

pub(crate) struct Arena<T> {
    slots: Vec<Slot<T>>,
    free: Option<u32>,
    len: usize,
}

impl<T> Default for Arena<T> {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            free: None,
            len: 0,
        }
    }
}

impl<T> Arena<T> {
    pub(crate) const SLOT_BYTES: usize = size_of::<Slot<T>>();

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn insert(&mut self, value: T) -> Handle {
        let index = if let Some(index) = self.free {
            let slot = &mut self.slots[index as usize];
            self.free = slot.next_free.take();
            slot.value = Some(value);
            index
        } else {
            let index = self.slots.len() as u32;
            assert!(index < NATIVE_BIT);
            self.slots.push(Slot {
                value: Some(value),
                next_free: None,
                marked: false,
                #[cfg(debug_assertions)]
                generation: 0,
            });
            index
        };
        self.len += 1;
        self.handle(index)
    }

    fn handle(&self, index: u32) -> Handle {
        Handle {
            index,
            #[cfg(debug_assertions)]
            generation: self.slots[index as usize].generation,
        }
    }

    fn check(&self, handle: Handle) {
        #[cfg(debug_assertions)]
        assert_eq!(
            self.slots[handle.index as usize].generation, handle.generation,
            "stale heap reference"
        );
        #[cfg(not(debug_assertions))]
        let _ = handle;
    }

    pub fn get(&self, handle: Handle) -> &T {
        self.check(handle);
        self.slots[handle.index as usize]
            .value
            .as_ref()
            .expect("freed heap reference")
    }

    pub fn get_mut(&mut self, handle: Handle) -> &mut T {
        self.check(handle);
        self.slots[handle.index as usize]
            .value
            .as_mut()
            .expect("freed heap reference")
    }

    pub fn live(&self) -> impl Iterator<Item = (Handle, &T)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| slot.value.as_ref().map(|value| (self.handle(index as u32), value)))
    }

    pub fn mark(&mut self, handle: Handle) -> bool {
        self.check(handle);
        let slot = &mut self.slots[handle.index as usize];
        assert!(slot.value.is_some(), "freed heap reference");
        !std::mem::replace(&mut slot.marked, true)
    }

    pub fn sweep(&mut self, payload_size: impl Fn(&T) -> usize) -> usize {
        self.sweep_charged(Self::SLOT_BYTES, payload_size)
    }

    pub(crate) fn sweep_charged(&mut self, slot_bytes: usize, payload_size: impl Fn(&T) -> usize) -> usize {
        let mut freed = 0;
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if std::mem::take(&mut slot.marked) {
                continue;
            }
            if let Some(value) = slot.value.take() {
                freed += slot_bytes + payload_size(&value);
                slot.next_free = self.free.replace(index as u32);
                self.len -= 1;
                #[cfg(debug_assertions)]
                {
                    slot.generation = slot.generation.wrapping_add(1);
                }
            }
        }
        freed
    }
}

const NATIVE_BIT: u32 = 1 << 31;

impl Arena<NativeClosure> {
    pub(crate) fn insert_native(&mut self, closure: NativeClosure) -> FnRef {
        let mut handle = self.insert(closure);
        handle.index |= NATIVE_BIT;
        handle.into()
    }
}

impl FnRef {
    pub(crate) fn is_native(self) -> bool {
        self.index & NATIVE_BIT != 0
    }

    pub(crate) fn arena_handle(self) -> Handle {
        Handle {
            index: self.index & !NATIVE_BIT,
            ..self.into()
        }
    }
}

pub(crate) struct Userdata {
    pub value: Box<dyn Any + Send>,
    pub bytes: usize,
    /// Kahlua gives a Java object the metatable registered for its class in `__classmetatables`, so two
    /// userdata of different classes have different metatables and a plain `new Object()` has none.
    pub metatable: Option<TableRef>,
    /// Lua values the host keeps in this userdata. The collector traces them, so a host object may
    /// hold tables, closures and strings without pinning each one.
    pub slots: Vec<Value>,
}

/// One step of a `table.pairs` iterator over `table`, whose cursor is `cursor`: the next entry of the live table,
/// or, for a cursor over a snapshot, the next key it holds with that key's own value now, which is nil for a key
/// deleted since (`KahluaTableImpl.iterator`: `delegate.get(keys[i])`).
pub(crate) fn pairs_step(tables: &Arena<Table>, cursor: &mut Userdata, table: TableRef) -> Option<(Value, Value)> {
    let table = tables.get(table.into());
    let Userdata { value, slots, .. } = cursor;
    let cursor: &mut crate::TableCursor = value.downcast_mut().expect("table.pairs owns its iterator cursor");
    match cursor.next_key() {
        Some(at) => slots.get(at).map(|&key| (key, table.rawget(key))),
        None => table.next(cursor),
    }
}

#[derive(Default)]
pub struct Heap {
    pub(crate) strings: Arena<LuaStr>,
    pub(crate) tables: Arena<Table>,
    pub(crate) closures: Arena<LuaClosure>,
    pub(crate) natives: Arena<NativeClosure>,
    pub(crate) upvalues: Arena<UpValue>,
    pub(crate) coroutines: Arena<Coroutine>,
    pub(crate) userdata: Arena<Userdata>,
    pub(crate) protos: Arena<LoadedProto>,
    pub(crate) interner: Interner,
    pub(crate) bytes: usize,
    pub(crate) allocated: usize,
    pub(crate) threshold: usize,
    pub(crate) limit: Option<usize>,
    /// `Dialect::nil_key_ignored`, kept here because a key is refused where a table is written.
    pub(crate) nil_key_ignored: bool,
    /// `Dialect::metatable_reads`, kept here because a table is read here.
    pub(crate) metatable_reads: bool,
    /// `Dialect::typed_table_names`, kept here because a table is turned into text here.
    pub(crate) typed_table_names: bool,
    pub(crate) java_error_messages: bool,
}

macro_rules! arena_alloc {
    ($name:ident, $arena:ident, $object:ty, $reference:ty) => {
        pub(crate) fn $name(&mut self, object: $object, payload: usize) -> Result<$reference, Error> {
            self.charge(size_of::<Slot<$object>>() + payload)?;
            Ok(self.$arena.insert(object).into())
        }
    };
}

impl Heap {
    pub fn memory_used(&self) -> usize {
        self.bytes
    }

    pub(crate) fn charge(&mut self, bytes: usize) -> Result<(), Error> {
        let total = self.bytes.checked_add(bytes).ok_or_else(out_of_memory)?;
        if bytes > 0 && self.limit.is_some_and(|limit| total > limit) {
            return Err(out_of_memory());
        }
        self.bytes = total;
        self.allocated = self.allocated.saturating_add(bytes);
        Ok(())
    }

    /// Popped registers and frames are reclaimed immediately, and the coroutine reuses their
    /// backing storage. Count them against the live byte limit, but only use this traffic to
    /// schedule a tracing collection when a limit requires the original collection schedule.
    pub(crate) fn charge_stack(&mut self, bytes: usize) -> Result<(), Error> {
        if self.limit.is_some() {
            self.charge(bytes)
        } else {
            self.bytes = self.bytes.checked_add(bytes).ok_or_else(out_of_memory)?;
            Ok(())
        }
    }

    /// Gives back a charge taken for a temporary buffer that has now been freed.
    ///
    /// A buffer whose size comes from Lua input is charged before it is built, so that a memory
    /// limit bounds what the process really allocates and not only what the heap keeps.
    pub(crate) fn release(&mut self, bytes: usize) {
        self.bytes -= bytes;
    }

    pub fn intern(&mut self, text: &str) -> Result<StrRef, Error> {
        // Text the heap already holds is the common case and needs no buffer: hashing and comparing
        // both read the str where it lies. Only a string new to the heap is gathered into units.
        let hash = LuaStr::hash(text.encode_utf16());
        if let Some(reference) = self.interner.find(&self.strings, text.encode_utf16(), hash) {
            return Ok(reference);
        }
        self.intern_units(&text.encode_utf16().collect::<Vec<_>>())
    }

    pub fn intern_units(&mut self, units: &[u16]) -> Result<StrRef, Error> {
        let hash = LuaStr::hash(units.iter().copied());
        if let Some(reference) = self.interner.find(&self.strings, units.iter().copied(), hash) {
            return Ok(reference);
        }
        self.charge(size_of::<Slot<LuaStr>>() + LuaStr::allocation_size(units))?;
        let reference = self.strings.insert(LuaStr::new(units, hash)).into();
        self.interner.insert(&self.strings, reference, hash);
        Ok(reference)
    }

    pub(crate) fn find_string(&self, text: &str) -> Option<StrRef> {
        let units = text.encode_utf16();
        self.interner.find(&self.strings, units.clone(), LuaStr::hash(units))
    }

    pub fn string(&self, reference: StrRef) -> &LuaStr {
        self.strings.get(reference.into())
    }

    pub fn new_table(&mut self) -> Result<TableRef, Error> {
        self.charge(size_of::<Slot<Table>>())?;
        Ok(self.tables.insert(Table::default()).into())
    }

    /// `new KahluaArray()`, the table `table.newarray` returns.
    pub fn new_array(&mut self) -> Result<TableRef, Error> {
        let table = Table::new_array();
        self.charge(size_of::<Slot<Table>>() + table.allocation_size())?;
        Ok(self.tables.insert(table).into())
    }

    pub fn table(&self, reference: TableRef) -> &Table {
        self.tables.get(reference.into())
    }

    pub(crate) fn next_pair(&mut self, table: TableRef, cursor: UdRef) -> Option<(Value, Value)> {
        pairs_step(&self.tables, self.userdata.get_mut(cursor.into()), table)
    }

    pub fn rawget(&self, table: TableRef, key: Value) -> Value {
        self.table(table).rawget(key)
    }

    /// `table[key]` as Kahlua's own `KahluaTable.rawget` answers it.
    ///
    /// In a dialect whose reads fall back to the metatable (`Dialect::metatable_reads`, the game's
    /// `KahluaTableImpl.rawget`), a key the table lacks is read from its metatable the same way, and so on up
    /// the chain, however long. A chain that never ends (a table that is its own metatable, or two that are
    /// each other's) overflows the game's Java stack, which a pcall catches; here, found by Brent's cycle
    /// detection, it raises "loop in gettable". Elsewhere, and for a `KahluaArray`, it is the table's own entry.
    pub(crate) fn get(&self, table: TableRef, key: Value) -> Result<Value, Error> {
        self.walk(table, |held| held.rawget(key), || key.is_nil())
    }

    /// `get` for a key no table holds, such as a name never interned: nil, after walking the same chain, so a
    /// chain that never ends still raises "loop in gettable" as the game's walk overflows its stack whatever
    /// the key.
    pub(crate) fn get_absent(&self, table: TableRef) -> Result<Value, Error> {
        self.walk(table, |_| Value::Nil, || false)
    }

    /// The walk `get` makes: `read` of each table in turn, up the metatable chain while it answers nil and
    /// `stop` (asked only then, so a hit costs nothing more) does not end the walk at the first table.
    #[inline(always)]
    fn walk(&self, table: TableRef, read: impl Fn(&Table) -> Value, stop: impl Fn() -> bool) -> Result<Value, Error> {
        let (mut current, mut marker) = (table, table);
        let (mut steps, mut power) = (0usize, 1usize);
        loop {
            let held = self.table(current);
            let value = read(held);
            if !value.is_nil() || !self.metatable_reads || stop() || held.is_array() {
                return Ok(value);
            }
            let Some(next) = held.metatable() else {
                return Ok(Value::Nil);
            };
            // Brent: the marker waits at the last power-of-two step; reaching it again closes a cycle.
            if next == marker {
                return Err(Error::runtime("loop in gettable"));
            }
            steps += 1;
            if steps == power {
                (marker, steps, power) = (next, 0, power * 2);
            }
            current = next;
        }
    }

    /// The name a table gives itself in text: its `Type` field when that is a string and the dialect names
    /// tables so (`Dialect::typed_table_names`, the game's `KahluaTableImpl.toString`, which reads it with
    /// `rawget`), else "table".
    fn table_type_name(&self, table: TableRef) -> Option<StrRef> {
        if !self.typed_table_names {
            return None;
        }
        let key = self.find_string("Type")?;
        match self.get(table, Value::Str(key)) {
            Ok(Value::Str(name)) => Some(name),
            _ => None,
        }
    }

    pub(crate) fn table_name(&self, table: TableRef) -> String {
        self.table_type_name(table)
            .map_or_else(|| "table".to_owned(), |name| self.string(name).to_utf8_lossy())
    }

    /// `#table` as Kahlua answers it: `KahluaUtil.len(table, 0, 2 * size)`, the border search over the
    /// table's reads, which in a dialect whose reads fall back to the metatable reach its entries too.
    pub(crate) fn length(&self, table: TableRef) -> Result<usize, Error> {
        let held = self.table(table);
        if !self.metatable_reads || held.metatable().is_none() || held.is_array() {
            return Ok(held.len());
        }
        let present = |n: usize| self.get(table, Value::Number(n as f64)).map(|value| !value.is_nil());
        let (mut low, mut high) = (0, 2 * held.count());
        while low < high {
            let middle = low + (high - low).div_ceil(2);
            if present(middle)? {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        while present(low + 1)? {
            low += 1;
        }
        Ok(low)
    }

    pub fn rawset(&mut self, table: TableRef, key: Value, value: Value) -> Result<(), Error> {
        // One probe serves the charge and the write: charging does not touch the table, so where
        // the key sits is still where it sits. One look in the arena serves all three readings of
        // the table, and one more the write.
        let (place, before, cost) = {
            let held = self.table(table);
            let place = held.place(key);
            let cost = held.insertion_cost(&place, key, value);
            (place, held.allocation_size(), cost)
        };
        self.charge(cost)?;
        let held = self.tables.get_mut(table.into());
        let result = held.rawset_at(place, key, value);
        let after = held.allocation_size();
        self.bytes -= before + cost - after;
        match result {
            Ok(()) => Ok(()),
            // Kahlua's own tables throw a Java `NullPointerException` for a nil key; this is the
            // port's wording, as `docs/architecture.md` says. A dialect whose tables ignore such a write
            // (`Dialect::nil_key_ignored`) answers as though it had happened.
            Err(BadSet::NilKey) if self.nil_key_ignored => Ok(()),
            Err(BadSet::NilKey) => Err(Error::runtime("table index is nil")),
            Err(BadSet::InvalidKey) => {
                let mut message: Vec<_> = "Invalid table key: ".encode_utf16().collect();
                self.append_java_units(&mut message, key, false);
                Err(Error::runtime_units(message).project_to_host())
            }
            Err(BadSet::IndexOutOfRange(index)) => Err(Error::runtime(format!("Index out of range: {index}"))),
            Err(BadSet::OutOfMemory) => Err(out_of_memory()),
        }
    }

    /// A value as Java's string concatenation renders it, which is what Kahlua's error messages and
    /// `KahluaUtil.tostring`'s fallback quote. `lua_nil` chooses between Lua's `nil` and Java's
    /// `null` for the absent value, which Kahlua writes both ways.
    pub fn java_string(&self, value: Value, lua_nil: bool) -> String {
        match value {
            Value::Nil => if lua_nil { "nil" } else { "null" }.into(),
            Value::Str(s) => self.string(s).to_utf8_lossy(),
            Value::Bool(b) => b.to_string(),
            // Java's string concatenation calls String.valueOf, which is Double.toString: "NaN",
            // "Infinity", "3.0", "1.0E7". This is not Lua's tostring, which would give "3" and "1e+07".
            Value::Number(n) => kahlua_java::double_to_string(n),
            // `KahluaArray` does not override `toString`, so it prints as Java's `Object.toString`;
            // `KahluaTableImpl` prints "table 0x" and its identity hash in decimal.
            Value::Table(t) if self.table(t).is_array() => format!("se.krka.kahlua.vm.KahluaArray@{:x}", t.index),
            Value::Table(t) => format!("{} 0x{}", self.table_name(t), t.index),
            Value::Function(f) if f.is_native() => self.java_native_name(f).into_owned(),
            Value::Function(_) => String::from_utf16_lossy(&self.java_units(value, lua_nil)),
            Value::Thread(t) => format!("se.krka.kahlua.vm.Coroutine@{:x}", t.index),
            // `KahluaThread.pcall`'s fourth result is the Java exception itself, and
            // `Throwable.toString()` is "<class>: <getMessage()>". `KahluaException` carries the
            // value `error` raised and answers its `toString` ("nil" for none).
            Value::Userdata(_) => String::from_utf16_lossy(&self.java_units(value, lua_nil)),
        }
    }

    /// The Java string that Lua sees. Decode it only when handing text to a Rust host.
    pub(crate) fn java_units(&self, value: Value, lua_nil: bool) -> Vec<u16> {
        let mut units = Vec::new();
        self.append_java_units(&mut units, value, lua_nil);
        units
    }

    pub(crate) fn append_java_units(&self, units: &mut Vec<u16>, value: Value, lua_nil: bool) {
        match value {
            Value::Str(text) => units.extend(self.string(text).units()),
            Value::Function(f) if !f.is_native() => {
                let proto = self.protos.get(self.closure(f).proto.into());
                if let Some(line) = proto.lines.first() {
                    units.extend("function ".encode_utf16());
                    proto.append_name(units, "null");
                    units.extend(format!(":{line}").encode_utf16());
                } else {
                    units.extend(format!("function[{}]", f.index).encode_utf16());
                }
            }
            Value::Table(table) if self.typed_table_names && !self.table(table).is_array() => {
                if let Some(name) = self.table_type_name(table) {
                    units.extend(self.string(name).units());
                } else {
                    units.extend("table".encode_utf16());
                }
                units.extend(format!(" 0x{}", table.index).encode_utf16());
            }
            Value::Userdata(user) => {
                if let Some(error) = self.userdata::<Error>(user) {
                    units.extend(error.exception.name().encode_utf16());
                    units.extend(": ".encode_utf16());
                    self.append_error_message(units, error);
                } else {
                    units.extend(format!("userdata 0x{}", user.index).encode_utf16());
                }
            }
            _ => units.extend(self.java_string(value, lua_nil).encode_utf16()),
        }
    }

    pub(crate) fn append_error_message(&self, units: &mut Vec<u16>, error: &Error) {
        match (error.message_units(), &error.message) {
            (Some(message), _) => units.extend_from_slice(message),
            (_, Some(message)) => units.extend(message.encode_utf16()),
            _ => self.append_java_units(units, error.value, true),
        }
    }

    pub(crate) fn java_native_name(&self, function: FnRef) -> std::borrow::Cow<'_, str> {
        let native = self.native(function);
        if self.java_error_messages {
            if let Some(identity) = native.java_identity.filter(|identity| identity.uses_object_identity()) {
                // The live Rust slot identifies the object. The synthetic class's address is JVM-specific.
                let lambda = if matches!(identity, crate::vm::JavaNativeIdentity::IPairsIterator) {
                    "/0x0"
                } else {
                    ""
                };
                return format!("{}{lambda}@{:x}", identity.class(), function.arena_handle().index).into();
            }
        }
        native.name().into()
    }

    pub fn set_metatable(&mut self, table: TableRef, metatable: Option<TableRef>) {
        self.tables.get_mut(table.into()).metatable = metatable;
    }

    pub fn new_userdata<T: Any + Send>(&mut self, value: T) -> Result<UdRef, Error> {
        self.new_userdata_with_size(value, 0)
    }

    /// Userdata of a class that has a metatable, as `RandomLib` registers one for `java.util.Random`.
    pub fn new_userdata_with_metatable<T: Any + Send>(
        &mut self,
        value: T,
        metatable: TableRef,
    ) -> Result<UdRef, Error> {
        self.new_boxed_userdata(Box::new(value), size_of::<T>(), Some(metatable))
    }

    pub fn userdata_metatable(&self, reference: UdRef) -> Option<TableRef> {
        self.userdata.get(reference.into()).metatable
    }

    /// Charge an additional allocation owned by the userdata payload.
    pub fn new_userdata_with_size<T: Any + Send>(&mut self, value: T, bytes: usize) -> Result<UdRef, Error> {
        let bytes = bytes.checked_add(size_of::<T>()).ok_or_else(out_of_memory)?;
        self.new_boxed_userdata(Box::new(value), bytes, None)
    }

    /// A userdata over an already boxed payload, so a host can hand over a `Box<dyn Any + Send>`
    /// together with the class metatable it answers to.
    pub(crate) fn new_boxed_userdata(
        &mut self,
        value: Box<dyn Any + Send>,
        bytes: usize,
        metatable: Option<TableRef>,
    ) -> Result<UdRef, Error> {
        let total = bytes
            .checked_add(size_of::<Slot<Userdata>>())
            .ok_or_else(out_of_memory)?;
        self.charge(total)?;
        Ok(self
            .userdata
            .insert(Userdata {
                value,
                bytes,
                metatable,
                slots: Vec::new(),
            })
            .into())
    }

    pub fn userdata<T: Any>(&self, reference: UdRef) -> Option<&T> {
        self.userdata.get(reference.into()).value.downcast_ref()
    }

    pub fn userdata_mut<T: Any>(&mut self, reference: UdRef) -> Option<&mut T> {
        self.userdata.get_mut(reference.into()).value.downcast_mut()
    }

    /// The Lua values this userdata holds. The collector traces them.
    pub fn userdata_slots(&self, reference: UdRef) -> &[Value] {
        &self.userdata.get(reference.into()).slots
    }

    pub fn set_userdata_slots(&mut self, reference: UdRef, slots: Vec<Value>) -> Result<(), Error> {
        let held = size_of_val(self.userdata_slots(reference));
        let wanted = size_of_val(slots.as_slice());
        if wanted > held {
            self.charge(wanted - held)?;
        } else {
            self.release(held - wanted);
        }
        let userdata = self.userdata.get_mut(reference.into());
        userdata.bytes = userdata.bytes + wanted - held;
        userdata.slots = slots;
        Ok(())
    }

    pub(crate) const PROTO_SLOT_BYTES: usize = Arena::<ProtoData>::SLOT_BYTES;
    pub(crate) const CLOSURE_SLOT_BYTES: usize = Arena::<(ProtoRef, TableRef, Box<[UpRef]>)>::SLOT_BYTES;

    pub(crate) fn new_proto(&mut self, proto: LoadedProto, payload: usize) -> Result<ProtoRef, Error> {
        self.charge(Self::PROTO_SLOT_BYTES + payload)?;
        Ok(self.protos.insert(proto).into())
    }

    pub(crate) fn new_closure(&mut self, closure: LuaClosure, payload: usize) -> Result<FnRef, Error> {
        self.charge(Self::CLOSURE_SLOT_BYTES + payload)?;
        Ok(self.closures.insert(closure).into())
    }
    arena_alloc!(new_coroutine, coroutines, Coroutine, CoRef);
    arena_alloc!(new_upvalue, upvalues, UpValue, UpRef);

    pub(crate) const NATIVE_SLOT_BYTES: usize =
        Arena::<(crate::vm::NativeCode, Option<Box<str>>, Box<[Value]>)>::SLOT_BYTES;

    pub(crate) fn new_native(&mut self, native: NativeClosure) -> Result<FnRef, Error> {
        self.charge(Self::NATIVE_SLOT_BYTES + native.allocation_size())?;
        Ok(self.natives.insert_native(native))
    }

    pub(crate) fn closure(&self, reference: FnRef) -> &LuaClosure {
        self.closures.get(reference.arena_handle())
    }

    pub(crate) fn native(&self, reference: FnRef) -> &NativeClosure {
        self.natives.get(reference.arena_handle())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Lua;

    #[cfg(all(target_arch = "x86_64", target_pointer_width = "64"))]
    #[test]
    fn caught_exception_charges_the_original_payload_and_utf8_lengths() {
        let source = "return pcall(function() local t; return t[string.char(233)] end)";
        for (dialect, message, traceback) in [
            (
                crate::Dialect::default(),
                "attempted index of non-table: null",
                "at charge.lua:1\n",
            ),
            (
                crate::Dialect {
                    token_function_names: true,
                    java_error_messages: true,
                    ..Default::default()
                },
                "attempted index: é of non-table: null",
                "at pcall:1\n",
            ),
        ] {
            let mut lua = Lua::new_bare();
            lua.set_dialect(dialect);
            let root = lua.load(source, "charge.lua").unwrap();
            let values = lua.call(root, &[]).unwrap();
            assert_eq!(values.len(), 4);
            let Value::Userdata(exception) = values[3] else {
                panic!("expected exception userdata, got {:?}", values[3]);
            };
            let userdata = lua.heap().userdata.get(exception.into());
            // The pre-diagnostics 64-bit Error payload is 120 bytes.
            assert_eq!(userdata.bytes, 120 + 16 + message.len() + traceback.len());
        }
    }

    #[test]
    fn memory_limit_rejects_growth_without_changing_the_table() {
        let mut lua = Lua::new_bare();
        let table = lua.heap_mut().new_table().unwrap();
        let used = lua.heap().memory_used();
        lua.set_memory_limit(used);
        let error = lua.heap_mut().new_table().unwrap_err();
        // docs/architecture.md specifies this port-specific error.
        assert_eq!(error.message.as_deref(), Some("not enough memory"));
        let error = lua
            .heap_mut()
            .rawset(table, Value::Number(1.0), Value::Bool(true))
            .unwrap_err();
        assert_eq!(error.message.as_deref(), Some("not enough memory"));
        assert!(lua.heap().table(table).is_empty());
        assert_eq!(lua.heap().memory_used(), used);
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "stale heap reference")]
    fn arena_generation_is_checked_after_slot_reuse() {
        let mut lua = Lua::new_bare();
        let stale = lua.heap_mut().new_table().unwrap();
        lua.gc_collect();
        let fresh = lua.heap_mut().new_table().unwrap();
        assert_eq!(stale.index, fresh.index);
        let _ = lua.heap().table(stale);
    }
}
