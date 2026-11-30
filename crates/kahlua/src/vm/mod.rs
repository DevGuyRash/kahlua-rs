mod context;
mod execute;
mod meta;
mod numeric;
mod validate;

use std::{
    mem::size_of,
    sync::{Arc, atomic::AtomicBool},
};

use crate::{
    Clock, Error, ErrorKind, FnRef, Heap, TableRef, Value,
    output::Output,
    value::{CoRef, ProtoRef, UpRef},
};

pub use context::Ctx;
pub(crate) use meta::Name;

pub type NativeFn = fn(&mut Ctx<'_>) -> Result<Ret, Error>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ret {
    Values(usize),
    Yield(usize),
}

#[derive(Clone, Copy)]
pub(crate) enum NativeCode {
    Host(NativeFn),
    Select,
    UnaryMath { name: &'static str, eval: fn(f64) -> f64 },
    ProtectedCall,
    Resume,
}

pub(crate) struct NativeClosure {
    pub code: NativeCode,
    pub name: Box<str>,
    pub upvalues: Box<[Value]>,
}

impl NativeClosure {
    pub fn allocation_size(&self) -> usize {
        self.name.len() + size_of_val(self.upvalues.as_ref())
    }
}

pub(crate) struct LoadedProto {
    pub source: Arc<str>,
    pub code: Box<[u32]>,
    pub constants: Box<[Value]>,
    numeric_plans: Box<[numeric::NumericPlan]>,
    pub children: Box<[ProtoRef]>,
    pub lines: Box<[u32]>,
    pub params: usize,
    pub vararg: bool,
    pub registers: usize,
    pub upvalues: usize,
}

impl LoadedProto {
    pub fn allocation_size(&self) -> usize {
        self.source.len()
            + size_of_val(&*self.code)
            + size_of_val(&*self.constants)
            + size_of_val(&*self.numeric_plans)
            + self
                .numeric_plans
                .iter()
                .map(numeric::NumericPlan::bytes)
                .sum::<usize>()
            + size_of_val(&*self.children)
            + size_of_val(&*self.lines)
    }
}

pub(crate) struct LuaClosure {
    pub proto: ProtoRef,
    pub env: TableRef,
    pub upvalues: Box<[UpRef]>,
}

impl LuaClosure {
    pub fn allocation_size(&self) -> usize {
        size_of_val(&*self.upvalues)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum UpValue {
    Open(CoRef, usize),
    Closed(Value),
}

#[derive(Clone, Copy)]
enum ReturnTo {
    Boundary,
    Registers { dest: usize, count: Option<usize> },
    One(usize),
    Discard,
    Compare { invert: bool, skip_if: bool },
    GenericFor { base: usize, count: usize },
    Concat { dest: usize, first: usize, next: usize },
    Tail,
    Protected,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameKind {
    Lua,
    Native,
    Protected,
    Resume,
}

#[derive(Clone, Copy)]
pub(crate) struct Frame {
    pub function: FnRef,
    start: usize,
    base: usize,
    top: usize,
    pub pc: usize,
    /// How many registers this frame holds: its prototype's `max_stack_size`, or a native's
    /// argument count. Kept here so a return need not reach the closure and its prototype in the
    /// heap for the one number it wants.
    registers: usize,
    kind: FrameKind,
    can_yield: bool,
    return_to: ReturnTo,
    /// How many slots Kahlua's `Coroutine.objectStack` holds below this frame's registers that this
    /// port's stack does not, so that `Coroutine.getTop()` is this stack's length plus `slack`.
    /// Kahlua keeps every frame's own function value on the stack, at `returnBase`, where this port
    /// keeps it in the frame; and a vararg frame keeps all of its arguments below `localBase`
    /// (`LuaCallFrame.init`) where this port keeps only the ones past the parameters. The stack
    /// limit `Coroutine.ensureStacksize` enforces counts those slots, so every check adds them.
    slack: usize,
    /// The same count for the slot the frame's arguments start at, which is where a callee of this
    /// frame begins counting: a tail call hands its callee this frame's own `returnBase`.
    shift: usize,
}

pub(crate) struct Coroutine {
    pub env: TableRef,
    pub parent: Option<CoRef>,
    pub entry: Option<FnRef>,
    pub stack: Vec<Value>,
    pub frames: Vec<Frame>,
    /// The upvalues still pointing into this coroutine's stack, by ascending stack index, as
    /// Kahlua's `Coroutine.liveUpvalues` vector is. Captures arrive in ascending order and
    /// closes pop from the end, so both ends are the cheap end.
    pub open: Vec<(usize, UpRef)>,
    suspended: Option<ReturnTo>,
}

impl Coroutine {
    pub fn new(env: TableRef, entry: Option<FnRef>) -> Self {
        Self {
            env,
            entry,
            parent: None,
            stack: Vec::new(),
            frames: Vec::new(),
            open: Vec::new(),
            suspended: None,
        }
    }

    pub fn allocation_size(&self) -> usize {
        self.stack.len() * size_of::<Value>()
            + self.frames.len() * size_of::<Frame>()
            + self.open.len() * OPEN_UPVALUE_BYTES
    }

    pub fn status(&self) -> &'static str {
        if self.parent.is_some() {
            "normal"
        } else if self.entry.is_some() || self.suspended.is_some() {
            "suspended"
        } else {
            "dead"
        }
    }
}

const OPEN_UPVALUE_BYTES: usize = size_of::<(usize, UpRef)>();
/// `KahluaThread.MAX_STACK` and the 100 frames `Coroutine.java` grows its call frame array to: the defaults a
/// state starts with. A host that embeds a Kahlua with other limits raises them with `Lua::set_call_limits`.
pub(crate) const MAX_STACK: usize = 1000;
pub(crate) const MAX_FRAMES: usize = 100;
const MAX_NATIVE_DEPTH: usize = 200;

pub(crate) struct Vm {
    pub heap: Heap,
    pub field_slots: Box<[usize; 1024]>,
    pub globals: TableRef,
    pub registry: TableRef,
    pub metatables: [Option<TableRef>; 8],
    /// The keys the VM looks up, interned once. Indexed by [`Name`].
    pub names: Box<[crate::StrRef]>,
    pub main: CoRef,
    pub current: CoRef,
    /// The running coroutine's value stack, held here rather than in its arena slot while it runs, so
    /// a register is one field away. `switch_to` swaps it with the heap's copy.
    pub(crate) stack: Vec<Value>,
    pub pins: std::collections::HashMap<u64, Value>,
    pub oom: Value,
    pub empty: Value,
    pub stress: bool,
    pub collect_requested: bool,
    pub bytecode_loader: Option<crate::BytecodeLoader>,
    pub interrupt: Arc<AtomicBool>,
    pub instruction_limit: Option<u64>,
    /// How deep the Lua call frames may go and how many registers one coroutine's stack may hold.
    pub max_frames: usize,
    pub max_stack: usize,
    pub(crate) remaining: u64,
    /// Every VM instruction this state has run, across calls.
    pub(crate) instructions: u64,
    pub(crate) native_depth: usize,
    /// The arguments of the native-to-Lua calls now in flight. `push_call` keeps only the parameters
    /// the callee declares and truncates the rest, so without this root an argument a callee does
    /// not declare would be reachable only from a Rust local while the call runs.
    pub(crate) pending_args: Vec<Value>,
    pub clock: Clock,
    pub dialect: crate::Dialect,
    pub output: Output,
}

impl Vm {
    fn co(&self, co: CoRef) -> &Coroutine {
        self.heap.coroutines.get(co.into())
    }

    fn active(&self) -> &Coroutine {
        self.co(self.current)
    }

    fn active_mut(&mut self) -> &mut Coroutine {
        self.heap.coroutines.get_mut(self.current.into())
    }

    /// Makes `co` the running coroutine: the running one's value stack goes back to its arena slot and
    /// `co`'s comes out into `self.stack`.
    pub(crate) fn switch_to(&mut self, co: CoRef) {
        if co == self.current {
            return;
        }
        let running = std::mem::take(&mut self.stack);
        self.heap.coroutines.get_mut(self.current.into()).stack = running;
        self.stack = std::mem::take(&mut self.heap.coroutines.get_mut(co.into()).stack);
        self.current = co;
    }

    /// The value at `index` of `co`'s stack, wherever that stack is held.
    pub(crate) fn stack_value(&self, co: CoRef, index: usize) -> Value {
        if co == self.current {
            self.stack[index]
        } else {
            self.co(co).stack[index]
        }
    }

    /// Writes the value at `index` of `co`'s stack, wherever that stack is held.
    pub(crate) fn set_stack_value(&mut self, co: CoRef, index: usize, value: Value) {
        if co == self.current {
            self.stack[index] = value;
        } else {
            self.heap.coroutines.get_mut(co.into()).stack[index] = value;
        }
    }

    fn frame(&self) -> Frame {
        *self.active().frames.last().expect("executing coroutine has a frame")
    }

    fn frame_kind(&self) -> FrameKind {
        self.active()
            .frames
            .last()
            .expect("executing coroutine has a frame")
            .kind
    }

    fn stack_resize(&mut self, len: usize) -> Result<(), Error> {
        // What `Coroutine.getTop()` would read beyond this stack's length is the running frame's
        // `slack`, or nothing between frames, where Kahlua's stack is empty too. The limit and the
        // current length both come from the active coroutine, so read them
        // together: resolving it in the arena is the dear part of a resize this small.
        let (slack, old_len) = {
            let co = self.heap.coroutines.get(self.current.into());
            (co.frames.last().map_or(0, |frame| frame.slack), self.stack.len())
        };
        if len + slack > self.max_stack {
            return Err(Error::of(ErrorKind::StackOverflow, "Stack overflow"));
        }
        self.heap
            .charge_stack(len.saturating_sub(old_len) * size_of::<Value>())?;
        self.heap.bytes -= old_len.saturating_sub(len) * size_of::<Value>();
        self.stack.resize(len, Value::Nil);
        Ok(())
    }

    fn stack_truncate(&mut self, len: usize) {
        let old_len = self.stack.len();
        self.stack.truncate(len);
        self.heap.bytes -= old_len.saturating_sub(len) * size_of::<Value>();
    }

    fn pop_frame(&mut self) -> Frame {
        let co = self.heap.coroutines.get_mut(self.current.into());
        let frame = co.frames.pop().expect("executing coroutine has a frame");
        self.heap.bytes -= size_of::<Frame>();
        self.close_upvalues(frame.base);
        frame
    }

    fn close_upvalues(&mut self, base: usize) {
        while let Some(&(index, reference)) = self.active().open.last() {
            if index < base {
                break;
            }
            let value = self.stack[index];
            *self.heap.upvalues.get_mut(reference.into()) = UpValue::Closed(value);
            self.active_mut().open.pop();
            self.heap.bytes -= OPEN_UPVALUE_BYTES;
        }
    }

    fn capture(&mut self, index: usize) -> Result<UpRef, Error> {
        let at = match self.active().open.binary_search_by_key(&index, |&(at, _)| at) {
            Ok(found) => return Ok(self.active().open[found].1),
            Err(at) => at,
        };
        self.heap.charge(OPEN_UPVALUE_BYTES)?;
        match self.heap.new_upvalue(UpValue::Open(self.current, index), 0) {
            Ok(reference) => {
                self.active_mut().open.insert(at, (index, reference));
                Ok(reference)
            }
            Err(error) => {
                self.heap.bytes -= OPEN_UPVALUE_BYTES;
                Err(error)
            }
        }
    }

    pub(crate) fn trace(&self, co: CoRef, level: usize, count: usize, halt_at: usize) -> String {
        let frames = &self.co(co).frames;
        let mut trace = String::new();
        for frame in frames
            .iter()
            .enumerate()
            .rev()
            .skip(level)
            .take(count)
            .take_while(|(index, _)| *index >= halt_at)
            .map(|(_, frame)| frame)
        {
            self.append_trace(&mut trace, *frame);
        }
        trace
    }

    fn append_trace(&self, trace: &mut String, frame: Frame) {
        use std::fmt::Write;
        if frame.function.is_native() {
            let _ = writeln!(trace, "at {}", self.heap.native(frame.function).name);
        } else {
            let proto = self.heap.protos.get(self.heap.closure(frame.function).proto.into());
            if let Some(line) = frame.pc.checked_sub(1).and_then(|pc| proto.lines.get(pc)) {
                let _ = writeln!(trace, "at {}:{line}", proto.source);
            }
        }
    }

    pub fn environment(&self) -> TableRef {
        self.active().env
    }

    pub fn set_environment(&mut self, env: TableRef) {
        self.active_mut().env = env;
    }

    pub fn frame_at(&self, level: usize) -> Result<FnRef, Error> {
        self.active()
            .frames
            .iter()
            .rev()
            .nth(level)
            .map(|frame| frame.function)
            .ok_or_else(|| Error::runtime("Level too high"))
    }
}
