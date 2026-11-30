use std::sync::{Arc, atomic::AtomicBool};

use crate::{
    Clock, CoRef, Error, FnRef, Heap, NativeFn, Proto, TableRef, Value, ValueType,
    heap::OUT_OF_MEMORY,
    output::Output,
    vm::{Coroutine, Name, NativeClosure, NativeCode, Vm},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pin(u64);

/// Resolves the Java classpath resource names requested by `bytecodeloader`.
pub type BytecodeLoader = fn(&str) -> Result<Option<Proto>, Error>;

/// One embeddable Kahlua state. Heap references belong to their originating state.
pub struct Lua {
    pub(crate) vm: Vm,
    next_pin: u64,
}

impl Lua {
    pub fn new_bare() -> Self {
        let mut heap = Heap::default();
        let globals = heap.new_table().expect("new heap has no memory limit");
        let registry = heap.new_table().expect("new heap has no memory limit");
        let main: CoRef = heap
            .new_coroutine(Coroutine::new(globals, None), 0)
            .expect("new heap has no memory limit");
        let oom = Value::Str(heap.intern(OUT_OF_MEMORY).expect("new heap has no memory limit"));
        let empty = Value::Str(heap.intern("").expect("new heap has no memory limit"));
        let names = Name::ALL
            .iter()
            .map(|name| heap.intern(name.text()))
            .collect::<Result<Box<[_]>, Error>>()
            .expect("new heap has no memory limit");
        let mut lua = Self {
            vm: Vm {
                heap,
                globals,
                registry,
                main,
                current: main,
                oom,
                empty,
                metatables: [None; 8],
                names,
                pins: Default::default(),
                stress: false,
                collect_requested: false,
                interrupt: Arc::new(AtomicBool::new(false)),
                instruction_limit: None,
                remaining: u64::MAX,
                native_depth: 0,
                pending_args: Vec::new(),
                bytecode_loader: None,
                clock: Clock::Real,
                output: Output::default(),
            },
            next_pin: 0,
        };
        lua.set_global("_G", Value::Table(globals))
            .expect("new heap has no memory limit");
        let version = lua
            .heap_mut()
            .intern("Kahlua 2.1.0 for Lua 5.1 (J2SE)")
            .expect("new heap has no memory limit");
        lua.set_global("_VERSION", Value::Str(version))
            .expect("new heap has no memory limit");
        crate::stdlib::base::register(&mut lua).expect("new heap has no memory limit");
        crate::stdlib::coroutine::register(&mut lua).expect("new heap has no memory limit");
        crate::stdlib::os::register(&mut lua).expect("new heap has no memory limit");
        crate::stdlib::table::register(&mut lua).expect("new heap has no memory limit");
        lua.vm.collect();
        lua
    }

    pub fn load(&mut self, _source: &str, _chunk_name: &str) -> Result<Value, Error> {
        let mut error = Error::runtime("compiler is not yet linked");
        self.vm.finalize_error(&mut error);
        Err(error)
    }

    pub fn load_proto(&mut self, proto: Proto, chunk_name: &str) -> Result<Value, Error> {
        self.vm
            .load_proto(&proto, chunk_name, self.globals())
            .map(Value::Function)
            .map_err(|mut error| {
                self.vm.finalize_error(&mut error);
                error
            })
    }

    /// A result or error value remains usable until the next collection. Pin values retained by the host.
    pub fn call(&mut self, function: Value, args: &[Value]) -> Result<Vec<Value>, Error> {
        self.vm.call(function, args).map_err(|mut error| {
            self.vm.finalize_error(&mut error);
            error
        })
    }

    pub fn globals(&self) -> TableRef {
        self.vm.environment()
    }

    pub fn registry(&self) -> TableRef {
        self.vm.registry
    }

    pub fn heap(&self) -> &Heap {
        &self.vm.heap
    }

    pub fn heap_mut(&mut self) -> &mut Heap {
        &mut self.vm.heap
    }

    pub fn get_global(&self, name: &str) -> Value {
        self.vm.named_rawget(self.globals(), name)
    }

    pub fn set_global(&mut self, name: &str, value: Value) -> Result<(), Error> {
        let env = self.globals();
        let key = Value::Str(self.heap_mut().intern(name)?);
        self.heap_mut().rawset(env, key, value)
    }

    pub fn register(&mut self, name: &str, function: NativeFn) -> Result<FnRef, Error> {
        self.register_in(self.globals(), name, name, function)
    }

    pub fn register_in(&mut self, table: TableRef, key: &str, name: &str, function: NativeFn) -> Result<FnRef, Error> {
        self.register_code(table, key, name, NativeCode::Host(function))
    }

    pub(crate) fn register_code(
        &mut self,
        table: TableRef,
        key: &str,
        name: &str,
        code: NativeCode,
    ) -> Result<FnRef, Error> {
        let native = self.vm.heap.new_native(NativeClosure {
            code,
            name: name.into(),
            upvalues: Box::new([]),
        })?;
        let key = Value::Str(self.heap_mut().intern(key)?);
        self.heap_mut().rawset(table, key, Value::Function(native))?;
        Ok(native)
    }

    pub fn set_type_metatable(&mut self, kind: ValueType, table: Option<TableRef>) {
        self.vm.set_type_metatable(kind, table);
    }

    pub fn set_bytecode_loader(&mut self, loader: Option<BytecodeLoader>) {
        self.vm.bytecode_loader = loader;
    }

    pub fn pin(&mut self, value: Value) -> Pin {
        let id = self.next_pin;
        self.next_pin += 1;
        self.vm.pins.insert(id, value);
        Pin(id)
    }

    pub fn unpin(&mut self, pin: Pin) -> Option<Value> {
        self.vm.pins.remove(&pin.0)
    }

    /// Limits accounted live VM storage in bytes. Pass `None` to remove the limit.
    pub fn set_memory_limit(&mut self, bytes: impl Into<Option<usize>>) {
        self.vm.heap.limit = bytes.into();
    }

    pub fn set_instruction_limit(&mut self, limit: impl Into<Option<u64>>) {
        self.vm.instruction_limit = limit.into();
    }

    pub fn interrupt_flag(&self) -> Arc<AtomicBool> {
        self.vm.interrupt.clone()
    }

    /// Sends `print` and the runtime's own error output to `sink` instead of stdout.
    ///
    /// The sink receives one whole line at a time, without the newline. The runtime never parses
    /// what scripts print.
    pub fn set_output(&mut self, sink: Box<dyn FnMut(&str) + Send>) {
        self.vm.output = Output::Sink(sink);
    }

    /// Writes one line to the state's output, as `print` does.
    pub fn write_output(&mut self, text: &str) {
        self.vm.output.write_line(text);
    }

    pub fn gc_collect(&mut self) {
        self.vm.collect();
    }

    pub fn gc_stress(&mut self, enabled: bool) {
        self.vm.stress = enabled;
    }
}
