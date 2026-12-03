use std::{
    any::Any,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use crate::{
    Clock, CoRef, Error, ErrorKind, FnRef, Heap, NativeFn, Proto, TableRef, UdRef, Value, ValueType,
    heap::OUT_OF_MEMORY,
    output::Output,
    vm::{Coroutine, Name, NativeClosure, NativeCode, Vm},
};

/// A value the host keeps alive, held by the one state that handed it out.
///
/// The state is part of the pin because a heap reference belongs to its own state: a pin another
/// `Lua` made names a slot in that state's own table, and unpinning it here must not reach a
/// value of this one's.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pin {
    state: u64,
    slot: u64,
}

impl Default for Lua {
    fn default() -> Self {
        Self::new()
    }
}

/// Resolves the Java classpath resource names requested by `bytecodeloader`.
pub type BytecodeLoader = fn(&str) -> Result<Option<Proto>, Error>;

/// One embeddable Kahlua state. Heap references belong to their originating state.
pub struct Lua {
    pub(crate) vm: Vm,
    /// Tells this state's pins from every other state's, in this process.
    state: u64,
    next_pin: u64,
}

/// A fresh identity for one state's pins. Wrapping would take 2^64 states.
fn next_state_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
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
                field_slots: Box::new([0; 1024]),
                heap,
                globals,
                registry,
                main,
                current: main,
                running: Coroutine::new(globals, None),
                stack: Default::default(),
                oom,
                empty,
                metatables: [None; 8],
                names,
                pins: Default::default(),
                stress: false,
                collect_requested: false,
                interrupt: Arc::new(AtomicBool::new(false)),
                instruction_limit: None,
                max_frames: crate::vm::MAX_FRAMES,
                max_stack: crate::vm::MAX_STACK,
                remaining: u64::MAX,
                instructions: 0,
                native_depth: 0,
                pending_args: Vec::new(),
                bytecode_loader: None,
                clock: Clock::Real,
                dialect: crate::Dialect::default(),
                output: Output::default(),
            },
            state: next_state_id(),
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
        // J2SEPlatform.setupEnvironment registers them in this order. UserdataArray comes between
        // RandomLib and StringLib there, and is left out here: it is a class from Kahlua2's own test tree
        // (se.krka.kahlua.test.UserdataArray), not part of the language.
        crate::stdlib::math::register(&mut lua).expect("new heap has no memory limit");
        crate::stdlib::base::register(&mut lua).expect("new heap has no memory limit");
        crate::stdlib::random::register(&mut lua).expect("new heap has no memory limit");
        crate::stdlib::string::register(&mut lua).expect("new heap has no memory limit");
        crate::stdlib::coroutine::register(&mut lua).expect("new heap has no memory limit");
        crate::stdlib::os::register(&mut lua).expect("new heap has no memory limit");
        crate::stdlib::table::register(&mut lua).expect("new heap has no memory limit");
        crate::stdlib::compiler::register(&mut lua).expect("new heap has no memory limit");
        // `KahluaUtil.getClassMetatables(env)` runs during setup, so the table is in the environment from
        // the start whether or not a class has registered a metatable in it
        // (`tests/parity/expected/globals.kahlua2.txt`: `_G __classmetatables table`).
        lua.vm.class_metatables().expect("new heap has no memory limit");
        lua.vm.collect();
        lua
    }

    /// The whole upstream environment: every library `new_bare` registers, and then Kahlua's two Lua sources,
    /// which is what `J2SEPlatform.setupEnvironment` finishes with. `stdlib.lua` defines `assert`, `ipairs`,
    /// `pairs`, `table.sort`, `string.len`, `string.rep`, `string.gmatch`, `math.max`, `math.min`,
    /// `math.random`, `math.randomseed` and `coroutine.wrap`; `serialize.lua` defines the serializer.
    pub fn new() -> Self {
        let mut lua = Self::new_bare();
        let sources = [
            ("stdlib.lua", include_str!("stdlib.lua")),
            ("serialize.lua", include_str!("serialize.lua")),
        ];
        for (name, source) in sources {
            let chunk = lua
                .load(source, name)
                .unwrap_or_else(|error| panic!("the embedded {name} compiles: {error}"));
            lua.call(chunk, &[])
                .unwrap_or_else(|error| panic!("the embedded {name} runs: {error}"));
        }
        lua.vm.collect();
        lua
    }

    /// Compile `source` as Kahlua's `LuaCompiler.loadstring(source, chunk_name, globals)` does, into a function whose
    /// environment is the globals table.
    pub fn load(&mut self, source: &str, chunk_name: &str) -> Result<Value, Error> {
        match self.dialect().compile_source(source, Some(chunk_name)) {
            Ok(proto) => self.load_proto(proto, chunk_name),
            Err(compile) => Err(self.syntax_error(compile)),
        }
    }

    /// Compile `source` as `LuaCompiler.loadstring(source, globals)` does, with no name of its own:
    /// the chunk is named `stdin`, and a compile error is positioned by the source's own text.
    pub fn load_anonymous(&mut self, source: &str) -> Result<Value, Error> {
        match self.dialect().compile_source(source, None) {
            Ok(proto) => self.load_proto(proto, "stdin"),
            Err(compile) => Err(self.syntax_error(compile)),
        }
    }

    /// The compiler's own failure as an [`Error`], keeping the position it already found so a host
    /// has it without parsing the message.
    fn syntax_error(&mut self, compile: kahlua_compiler::CompileError) -> Error {
        let mut error = Error::of(ErrorKind::Syntax, compile.message());
        error.chunk = compile.chunk().map(str::to_owned);
        error.line = compile.line();
        self.vm.finalize_error(&mut error);
        error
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

    pub fn remove_global(&mut self, name: &str) -> Result<(), Error> {
        let env = self.globals();
        // A name that was never interned was never a key.
        match self.heap().find_string(name) {
            Some(key) => self.heap_mut().rawset(env, Value::Str(key), Value::Nil),
            None => Ok(()),
        }
    }

    pub fn create_table(&mut self) -> Result<TableRef, Error> {
        self.heap_mut().new_table()
    }

    pub fn create_function(&mut self, name: &str, function: NativeFn) -> Result<FnRef, Error> {
        self.create_closure(name, function, &[])
    }

    /// A native function with upvalues, for state such as an iterator's cursor. The collector traces
    /// the upvalues, so they need no pin.
    pub fn create_closure(&mut self, name: &str, function: NativeFn, upvalues: &[Value]) -> Result<FnRef, Error> {
        self.vm
            .heap
            .new_native(NativeClosure::named(name, NativeCode::Host(function), upvalues))
    }

    /// A metatable for host objects of one class, keyed by `name` in the environment's
    /// `__classmetatables` as Kahlua keys it by Java class. `__index` points at the metatable, so
    /// the methods are reached as `object:method()`.
    pub fn register_class(&mut self, name: &str, methods: &[(&str, NativeFn)]) -> Result<TableRef, Error> {
        let metatable = self.create_table()?;
        let index = Value::Str(self.vm.name(Name::Index));
        self.heap_mut().rawset(metatable, index, Value::Table(metatable))?;
        for &(key, function) in methods {
            let qualified = format!("{name}:{key}");
            self.register_in(metatable, key, &qualified, function)?;
        }
        let classes = self.vm.class_metatables()?;
        let key = Value::Str(self.heap_mut().intern(name)?);
        self.heap_mut().rawset(classes, key, Value::Table(metatable))?;
        Ok(metatable)
    }

    /// A host object carrying the metatable `register_class(class, ..)` registered, which is how
    /// every userdata of a class gets its metatable.
    ///
    /// Only the box itself is charged against the memory limit. A host that wants its payload
    /// counted reports the size through [`Heap::new_userdata_with_metatable`] instead.
    pub fn create_userdata(&mut self, class: &str, value: Box<dyn Any + Send>) -> Result<UdRef, Error> {
        let classes = self.vm.class_metatables()?;
        let key = Value::Str(self.heap_mut().intern(class)?);
        let metatable = match self.heap().rawget(classes, key) {
            Value::Table(metatable) => Some(metatable),
            _ => None,
        };
        self.vm
            .heap
            .new_boxed_userdata(value, size_of::<Box<dyn Any + Send>>(), metatable)
    }

    pub fn register(&mut self, name: &str, function: NativeFn) -> Result<FnRef, Error> {
        self.register_in(self.globals(), name, name, function)
    }

    pub fn register_in(&mut self, table: TableRef, key: &str, name: &str, function: NativeFn) -> Result<FnRef, Error> {
        self.register_code(table, key, name, NativeCode::Host(function))
    }

    pub(crate) fn register_java_native(
        &mut self,
        table: TableRef,
        key: &str,
        name: &str,
        function: NativeFn,
        identity: crate::vm::JavaNativeIdentity,
    ) -> Result<FnRef, Error> {
        self.register_java_code(table, key, name, NativeCode::Host(function), identity)
    }

    pub(crate) fn register_java_code(
        &mut self,
        table: TableRef,
        key: &str,
        name: &str,
        code: NativeCode,
        identity: crate::vm::JavaNativeIdentity,
    ) -> Result<FnRef, Error> {
        let native = self.register_code(table, key, name, code)?;
        self.vm.heap.natives.get_mut(native.arena_handle()).java_identity = Some(identity);
        Ok(native)
    }

    pub(crate) fn register_code(
        &mut self,
        table: TableRef,
        key: &str,
        name: &str,
        code: NativeCode,
    ) -> Result<FnRef, Error> {
        self.register_code_capturing(table, key, name, code, &[])
    }

    /// `register_code` for a native that keeps values of its own, which the collector traces through it.
    pub(crate) fn register_code_capturing(
        &mut self,
        table: TableRef,
        key: &str,
        name: &str,
        code: NativeCode,
        upvalues: &[Value],
    ) -> Result<FnRef, Error> {
        let native = self.vm.heap.new_native(NativeClosure::named(name, code, upvalues))?;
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
        let slot = self.next_pin;
        self.next_pin += 1;
        self.vm.pins.insert(slot, value);
        Pin {
            state: self.state,
            slot,
        }
    }

    /// Releases a pin this state handed out and gives back the value it held. A pin from another
    /// `Lua`, or one already released, releases nothing and answers `None`.
    pub fn unpin(&mut self, pin: Pin) -> Option<Value> {
        if pin.state != self.state {
            return None;
        }
        self.vm.pins.remove(&pin.slot)
    }

    /// Limits accounted live VM storage in bytes. Pass `None` to remove the limit.
    pub fn set_memory_limit(&mut self, bytes: impl Into<Option<usize>>) {
        self.vm.heap.limit = bytes.into();
        // A limited state collects more often, so that the bytes a collection has not yet reclaimed
        // do not decide where the limit falls.
        self.vm.pause();
    }

    pub fn set_instruction_limit(&mut self, limit: impl Into<Option<u64>>) {
        self.vm.instruction_limit = limit.into();
    }

    /// How deep Lua calls may nest and how many registers one coroutine's stack may hold before a
    /// program stops with a stack overflow. A state starts with upstream Kahlua's own limits (100
    /// frames, 1000 registers); a Kahlua that grows its frame array further, as Project Zomboid's
    /// does, is embedded by raising them.
    pub fn set_call_limits(&mut self, frames: usize, stack: usize) {
        self.vm.max_frames = frames.max(1);
        self.vm.max_stack = stack.max(1);
    }

    /// The limits [`Lua::set_call_limits`] sets, as (frames, registers).
    pub fn call_limits(&self) -> (usize, usize) {
        (self.vm.max_frames, self.vm.max_stack)
    }

    /// The flag the VM checks at backward jumps and calls. Raising it stops the program with an
    /// [`ErrorKind::Interrupt`] error; the host may raise it from another thread.
    pub fn interrupt_handle(&self) -> Arc<AtomicBool> {
        self.vm.interrupt.clone()
    }

    /// Every VM instruction this state has run so far, over every call into it.
    ///
    /// A host measures one run by the difference across it. Native functions are not instructions,
    /// so a script that spends its time in `string.gsub` counts few of them.
    pub fn instructions(&self) -> u64 {
        self.vm.instructions
    }

    pub fn memory_used(&self) -> usize {
        self.vm.heap.memory_used()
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
        self.vm.pause();
    }
}
