use crate::{
    Value,
    value::{ProtoRef, UpRef},
    vm::{UpValue, Vm},
};

enum Edge {
    Value(Value),
    Proto(ProtoRef),
    Upvalue(UpRef),
}

/// The smallest pause the collector takes: it runs again once this much has been allocated, even
/// where the live heap is smaller still.
pub(crate) const MIN_PAUSE: usize = 1024 * 1024;

impl Vm {
    /// Collects when the pause since the last collection has been spent.
    ///
    /// The interpreter loop runs this for every instruction, so the whole condition is one
    /// comparison: stress and a requested collection are held as a threshold of zero
    /// ([`Self::pause`]) rather than as flags of their own to test here.
    pub(crate) fn safe_point(&mut self) {
        if self.heap.allocated >= self.heap.threshold {
            self.collect();
        }
    }

    /// Asks for a collection at the next safe point, as `collectgarbage` does.
    pub(crate) fn request_collection(&mut self) {
        self.collect_requested = true;
        self.heap.threshold = 0;
    }

    /// Sizes the next pause: nothing at all while stress or a request is outstanding, else twice the
    /// live heap, which lets the heap treble between collections.
    ///
    /// Under a memory limit the pause decides where that limit falls, since the bytes a collection
    /// has not yet reclaimed count against it. So a state with a limit keeps the pause it had, one
    /// live heap, and the limit is reached in exactly the same place as before.
    pub(crate) fn pause(&mut self) {
        self.heap.threshold = if self.stress || self.collect_requested {
            0
        } else if self.heap.limit.is_some() {
            self.heap.bytes.max(MIN_PAUSE)
        } else {
            self.heap.bytes.saturating_mul(2).max(MIN_PAUSE)
        };
    }

    /// Cold and never inlined: it runs once in millions of instructions, and the interpreter loop
    /// keeps its own state in registers across a call it is told to expect not to make.
    #[cold]
    #[inline(never)]
    pub(crate) fn collect(&mut self) {
        let mut gray = Vec::new();
        gray.extend(self.pins.values().copied().map(Edge::Value));
        gray.extend(self.pending_args.iter().copied().map(Edge::Value));
        // The running coroutine's stack lives in the VM while it runs, not in its arena slot.
        gray.extend(self.stack.iter().copied().map(Edge::Value));
        gray.extend(
            self.metatables
                .iter()
                .flatten()
                .map(|&table| Edge::Value(Value::Table(table))),
        );
        gray.extend(self.names.iter().map(|&name| Edge::Value(Value::Str(name))));
        gray.extend([
            Edge::Value(Value::Table(self.globals)),
            Edge::Value(Value::Table(self.registry)),
            Edge::Value(Value::Thread(self.main)),
            Edge::Value(Value::Thread(self.current)),
            Edge::Value(self.oom),
            Edge::Value(self.empty),
        ]);

        let heap = &mut self.heap;
        while let Some(edge) = gray.pop() {
            match edge {
                Edge::Value(Value::Str(reference)) => {
                    heap.strings.mark(reference.into());
                }
                Edge::Value(Value::Table(reference)) if heap.tables.mark(reference.into()) => {
                    let table = heap.table(reference);
                    gray.extend(table.metatable().map(|meta| Edge::Value(Value::Table(meta))));
                    for (key, value) in table.entries() {
                        gray.extend([Edge::Value(key), Edge::Value(value)]);
                    }
                }
                Edge::Value(Value::Function(reference)) if reference.is_native() => {
                    if heap.natives.mark(reference.arena_handle()) {
                        gray.extend(heap.native(reference).upvalues.iter().copied().map(Edge::Value));
                    }
                }
                Edge::Value(Value::Function(reference)) if heap.closures.mark(reference.arena_handle()) => {
                    let closure = heap.closure(reference);
                    gray.extend([Edge::Proto(closure.proto), Edge::Value(Value::Table(closure.env))]);
                    gray.extend(closure.upvalues.iter().copied().map(Edge::Upvalue));
                }
                Edge::Value(Value::Thread(reference)) if heap.coroutines.mark(reference.into()) => {
                    let co = if reference == self.current {
                        &self.running
                    } else {
                        heap.coroutines.get(reference.into())
                    };
                    gray.push(Edge::Value(Value::Table(co.env)));
                    gray.extend(co.parent.map(|parent| Edge::Value(Value::Thread(parent))));
                    gray.extend(co.entry.map(|entry| Edge::Value(Value::Function(entry))));
                    gray.extend(co.stack.iter().copied().map(Edge::Value));
                    gray.extend(
                        co.frames
                            .iter()
                            .map(|frame| Edge::Value(Value::Function(frame.function))),
                    );
                    gray.extend(co.open.iter().map(|&(_, reference)| Edge::Upvalue(reference)));
                }
                Edge::Value(Value::Userdata(reference)) if heap.userdata.mark(reference.into()) => {
                    gray.extend(
                        heap.userdata_metatable(reference)
                            .map(|table| Edge::Value(Value::Table(table))),
                    );
                    gray.extend(heap.userdata_slots(reference).iter().copied().map(Edge::Value));
                }
                Edge::Proto(reference) if heap.protos.mark(reference.into()) => {
                    let proto = heap.protos.get(reference.into());
                    #[cfg(all(
                        feature = "native-templates",
                        target_arch = "x86_64",
                        target_os = "linux",
                        target_pointer_width = "64",
                        not(miri)
                    ))]
                    self.code_arena.mark(proto);
                    gray.extend(proto.constants.iter().copied().map(Edge::Value));
                    gray.extend(proto.children.iter().copied().map(Edge::Proto));
                }
                Edge::Upvalue(reference) if heap.upvalues.mark(reference.into()) => {
                    gray.push(Edge::Value(match *heap.upvalues.get(reference.into()) {
                        UpValue::Closed(value) => value,
                        UpValue::Open(co, _) => Value::Thread(co),
                    }));
                }
                _ => {}
            }
        }

        heap.field_values.clear();
        heap.bytes -= heap.strings.sweep(crate::LuaStr::payload_size)
            + heap.tables.sweep(crate::Table::allocation_size)
            + heap.closures.sweep(crate::vm::LuaClosure::allocation_size)
            + heap.natives.sweep(crate::vm::NativeClosure::allocation_size)
            + heap.upvalues.sweep(|_| 0)
            + heap.coroutines.sweep(crate::vm::Coroutine::allocation_size)
            + heap.userdata.sweep(|user| user.bytes)
            + heap.protos.sweep(crate::vm::LoadedProto::allocation_size);
        heap.interner.sweep(&heap.strings);
        heap.allocated = 0;
        #[cfg(all(
            feature = "native-templates",
            target_arch = "x86_64",
            target_os = "linux",
            target_pointer_width = "64",
            not(miri)
        ))]
        self.code_arena.sweep();
        self.collect_requested = false;
        self.pause();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use crate::{Lua, Value, ValueType};

    struct OnDrop(Arc<AtomicUsize>);

    impl Drop for OnDrop {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn field_cache_rejects_recycled_table_and_string_slots() {
        let mut lua = Lua::new_bare();
        let read = lua.load("local t,k = ...; return t[k]", "read field").unwrap();
        let _read = lua.pin(read);
        lua.gc_collect();

        let old = lua.create_table().unwrap();
        let old_key = lua.heap_mut().intern("field before collection").unwrap();
        lua.heap_mut()
            .rawset(old, Value::Str(old_key), Value::Number(42.0))
            .unwrap();
        assert_eq!(
            lua.call(read, &[Value::Table(old), Value::Str(old_key)]).unwrap(),
            [Value::Number(42.0)]
        );

        lua.gc_collect();
        let new = lua.create_table().unwrap();
        let new_key = lua.heap_mut().intern("field after collection").unwrap();
        assert_eq!(new.index, old.index);
        assert_eq!(new_key.index, old_key.index);
        assert_eq!(
            lua.call(read, &[Value::Table(new), Value::Str(new_key)]).unwrap(),
            [Value::Nil]
        );
    }

    #[test]
    fn cycles_are_reclaimed_and_live_keys_values_and_metatables_survive() {
        let mut lua = Lua::new_bare();
        let initial = lua.heap().memory_used();
        let drops = Arc::new(AtomicUsize::new(0));
        let a = lua.heap_mut().new_table().unwrap();
        let b = lua.heap_mut().new_table().unwrap();
        let key = Value::Str(lua.heap_mut().intern("tag").unwrap());
        let userdata = lua.heap_mut().new_userdata(OnDrop(drops.clone())).unwrap();
        lua.heap_mut().rawset(a, key, Value::Table(b)).unwrap();
        lua.heap_mut()
            .rawset(b, Value::Table(a), Value::Userdata(userdata))
            .unwrap();
        lua.heap_mut().set_metatable(b, Some(a));
        let pin = lua.pin(Value::Table(a));
        lua.gc_collect();
        assert_eq!(drops.load(Ordering::Relaxed), 0);
        assert_eq!(lua.heap().rawget(a, key), Value::Table(b));
        assert_eq!(lua.heap().table(b).metatable(), Some(a));
        lua.unpin(pin);
        lua.gc_collect();
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        assert_eq!(lua.heap().memory_used(), initial);
    }

    #[test]
    fn registry_type_metatables_and_interner_are_traced() {
        let mut lua = Lua::new_bare();
        let registry = lua.registry();
        let alive = lua.heap_mut().intern("alive").unwrap();
        let dead = lua.heap_mut().intern("dead string").unwrap();
        let table = lua.heap_mut().new_table().unwrap();
        lua.set_type_metatable(ValueType::String, Some(table));
        lua.heap_mut()
            .rawset(registry, Value::Str(alive), Value::Table(table))
            .unwrap();
        lua.gc_collect();
        assert_eq!(lua.heap().find_string("alive"), Some(alive));
        assert_eq!(lua.heap().find_string("dead string"), None);
        let new_dead = lua.heap_mut().intern("dead string").unwrap();
        #[cfg(debug_assertions)]
        assert_ne!(dead, new_dead);
        #[cfg(not(debug_assertions))]
        let _ = (dead, new_dead);

        lua.heap_mut().rawset(registry, Value::Str(alive), Value::Nil).unwrap();
        lua.gc_collect();
        assert_eq!(lua.heap().table(table).len(), 0);
    }

    #[test]
    fn running_parent_edge_keeps_an_unpinned_parked_coroutine_alive() {
        use crate::vm::Coroutine;
        let mut lua = Lua::new_bare();
        let drops = Arc::new(AtomicUsize::new(0));
        let parent_env = lua.create_table().unwrap();
        let marker = lua.heap_mut().new_userdata(OnDrop(drops.clone())).unwrap();
        lua.heap_mut()
            .rawset(parent_env, Value::Bool(true), Value::Userdata(marker))
            .unwrap();

        let main = lua.vm.main;
        let globals = lua.globals();
        let parent = lua
            .heap_mut()
            .new_coroutine(Coroutine::new(parent_env, None), 0)
            .unwrap();
        let child = lua.heap_mut().new_coroutine(Coroutine::new(globals, None), 0).unwrap();
        lua.vm.switch_to(parent);
        lua.vm.running.parent = Some(main);
        lua.vm.switch_to(child);
        lua.vm.running.parent = Some(parent);

        lua.gc_collect();
        assert_eq!(drops.load(Ordering::Relaxed), 0);
        lua.vm.running.parent = None;
        lua.gc_collect();
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        lua.vm.switch_to(main);
    }
}
