use std::{mem::size_of, sync::atomic::Ordering};

use kahlua_compiler::opcode::*;

const STACK_DEPTH_CHANGED: &str = "error - call stack depth changed.";
const NULL_CLOSURE: &str = "Cannot read field \"prototype\" because \"closure\" is null";
const NULL_RESTORE_FRAME: &str = "Cannot read field \"restoreTop\" because \"callFrame\" is null";
/// `KahluaUtil.luaAssert(coroutine == currentCoroutine, ..)` in `KahluaThread.pcall`.
const COROUTINE_CHANGED: &str = "Internal Kahlua error - coroutine changed in pcall";

use super::{
    Ctx, Frame, FrameKind, MAX_NATIVE_DEPTH, NativeCode, Ret, ReturnTo, UpValue, Vm, Window,
    meta::{Lookup, Name},
};
use crate::{CoRef, Error, ErrorKind, FnRef, TableRef, Value, error::JavaException, heap::OUT_OF_MEMORY};

#[derive(Clone, Copy)]
pub(super) enum Args<'a> {
    Slice(&'a [Value]),
    Stack(usize, usize),
}

/// Whether an operation left the frame stack as it found it. The loop reloads its window when it
/// did not.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Flow {
    Same,
    Frame,
}

#[derive(Clone, Copy)]
pub(super) enum CallStyle {
    Direct,
    Callable,
    Bytecode,
}

impl Args<'_> {
    fn len(self) -> usize {
        match self {
            Self::Slice(values) => values.len(),
            Self::Stack(_, len) => len,
        }
    }
}

pub(super) fn checkpoint(
    interrupt: &std::sync::atomic::AtomicBool,
    limit: Option<u64>,
    remaining: u64,
) -> Result<(), Error> {
    if interrupt.load(Ordering::Relaxed) {
        return Err(Error::of(ErrorKind::Interrupt, "interrupted"));
    }
    if limit.is_some() && remaining == 0 {
        return Err(Error::of(ErrorKind::InstructionLimit, "instruction limit exceeded"));
    }
    Ok(())
}

impl Vm {
    pub(crate) fn call(&mut self, fun: Value, args: &[Value]) -> Result<Vec<Value>, Error> {
        // The budget is what the interpreter loop counts down, so what it spent is the difference.
        // Keeping the running total out of the loop costs the count nothing per instruction.
        let budget = self.instruction_limit.unwrap_or(u64::MAX);
        self.remaining = budget;
        let result = self.call_boundary(fun, args);
        self.instructions = self.instructions.saturating_add(budget - self.remaining);
        result
    }

    pub(super) fn call_boundary(&mut self, fun: Value, args: &[Value]) -> Result<Vec<Value>, Error> {
        self.call_boundary_with_style(fun, args, CallStyle::Callable)
    }

    pub(super) fn call_boundary_with_style(
        &mut self,
        fun: Value,
        args: &[Value],
        style: CallStyle,
    ) -> Result<Vec<Value>, Error> {
        if self.native_depth == MAX_NATIVE_DEPTH {
            return Err(Error::of(ErrorKind::StackOverflow, "stack overflow"));
        }
        let co = self.current;
        let depth = self.active().frames.len();
        let start = self.stack.len();
        self.native_depth += 1;
        // The callee keeps only the parameters it declares, so root the whole slice: a caller may
        // hold a value it passed, and the callee may reach a safe point.
        let anchor = self.pending_args.len();
        self.pending_args.extend_from_slice(args);
        let result = self
            .start_call(fun, Args::Slice(args), ReturnTo::Boundary, style)
            .and_then(|()| self.run(co, depth));
        let result = result.map(|()| {
            if self.collect_requested {
                self.collect();
            }
            self.stack[start..].to_vec()
        });
        self.pending_args.truncate(anchor);
        self.native_depth -= 1;
        self.stack_truncate(start);
        result
    }

    fn checkpoint(&self) -> Result<(), Error> {
        checkpoint(&self.interrupt, self.instruction_limit, self.remaining)
    }

    pub(super) fn start_call(
        &mut self,
        fun: Value,
        args: Args<'_>,
        to: ReturnTo,
        style: CallStyle,
    ) -> Result<(), Error> {
        self.checkpoint()?;
        let (function, receiver) = match fun {
            Value::Function(function) => (function, None),
            Value::Nil if matches!(style, CallStyle::Bytecode) => return Err(self.bytecode_nil_call(to)),
            Value::Nil => return Err(Error::runtime("tried to call nil")),
            _ if matches!(style, CallStyle::Direct) => return Err(Error::runtime("tried to call a non-function")),
            _ => match self.meta(fun, Name::Call)? {
                Value::Function(function) => (function, Some(fun)),
                Value::Nil => {
                    if self.dialect.java_error_messages && matches!(to, ReturnTo::Tail) {
                        return Err(Error::runtime("Object did not have __call metatable set"));
                    }
                    let mut message: Vec<u16> = "Object ".encode_utf16().collect();
                    self.heap.append_java_units(&mut message, fun, false);
                    message.extend(" did not have __call metatable set".encode_utf16());
                    return Err(Error::runtime_units(message));
                }
                meta => {
                    let mut message: Vec<u16> = "Tried to call a non-function: ".encode_utf16().collect();
                    self.heap.append_java_units(&mut message, meta, false);
                    return Err(Error::runtime_units(message));
                }
            },
        };
        self.push_call(function, args, receiver, to)
    }

    #[cold]
    fn bytecode_nil_call(&self, to: ReturnTo) -> Error {
        if self.dialect.java_error_messages {
            // luaMainloop's OP_TAILCALL catches its failed nil assertion and raises an empty message.
            if matches!(to, ReturnTo::Tail) {
                return Error::runtime("");
            }
            return self.named_lua_error("Object tried to call nil in ");
        }
        Error::runtime("Tried to call nil")
    }

    pub(super) fn named_lua_error(&self, prefix: &str) -> Error {
        let closure = self.heap.closure(self.frame().function);
        let mut message: Vec<u16> = prefix.encode_utf16().collect();
        if let Some(name) = closure.debug_name {
            message.extend(self.heap.string(name).units());
        } else {
            self.heap
                .protos
                .get(closure.proto.into())
                .append_name(&mut message, "unknown");
        }
        Error::runtime_units(message)
    }

    fn push_call(
        &mut self,
        function: FnRef,
        args: Args<'_>,
        receiver: Option<Value>,
        mut to: ReturnTo,
    ) -> Result<(), Error> {
        let nargs = args.len() + usize::from(receiver.is_some());
        // A tail call hands the callee the caller's own area, whether the callee is Lua or native:
        // `OP_TAILCALL` moves the function and its arguments down to `returnBase` and sets the top
        // from there (KahluaThread.java:666–668). A Lua callee then goes on in the caller's frame; a
        // native one gets a frame of its own, which `callJava` pushes and the tail call pops after.
        let tail = matches!(to, ReturnTo::Tail);
        let replacing = tail && !function.is_native();
        let reuse = match to {
            ReturnTo::Registers { dest, .. } => Some(dest as usize),
            ReturnTo::GenericFor { base, .. } => Some(base as usize + 3),
            _ => None,
        };
        // A tail call hands its register area to the callee. A Lua callee also
        // inherits the caller's return continuation.
        let (caller_slack, caller_base, previous, taking_over, highest_open, old_len, frames) = {
            let co = &self.running;
            let caller = co.frames.last();
            let of_caller = || caller.expect("a tail call has a frame");
            (
                caller.map_or(0, |frame| frame.slack),
                caller.map_or(0, |frame| frame.base),
                tail.then(|| {
                    let frame = of_caller();
                    (frame.start, frame.shift, frame.base)
                }),
                replacing.then(|| of_caller().return_to),
                co.open.last().map(|&(index, _)| index),
                self.stack.len(),
                co.frames.len(),
            )
        };
        let start = if let Some((previous_start, ..)) = previous {
            previous_start
        } else if let Some(base) = reuse
            .map(|reg| caller_base + reg)
            .filter(|&base| highest_open.is_none_or(|index| index < base))
        {
            base
        } else {
            old_len
        };
        let (kind, params, registers, extras, below) = if function.is_native() {
            (FrameKind::Native, nargs, nargs, 0, 0)
        } else {
            let proto = self.heap.protos.get(self.heap.closure(function).proto.into());
            let (extras, below) = if proto.vararg {
                // Kahlua leaves every argument below `localBase` and copies the parameters up
                // (`LuaCallFrame.init`), so those copies are slots this port's stack does not hold.
                let extras = nargs.saturating_sub(proto.params);
                (extras, nargs - extras)
            } else {
                (0, 0)
            };
            (FrameKind::Lua, proto.params, proto.registers, extras, below)
        };
        // Where Kahlua's stack holds this frame's arguments: one slot per frame above this port's,
        // for the function value `returnBase` keeps. `pcall` is the one caller that spends no slot
        // on it, since the function it calls is already its own first argument
        // (`KahluaThread.pcall`: `oldBase = getTop() - nArguments - 1`).
        let shift = match to {
            ReturnTo::Tail => previous.map_or(1, |(_, shift, _)| shift),
            ReturnTo::Protected => (caller_slack + 1 + caller_base).saturating_sub(start),
            _ => caller_slack + 1,
        };
        let slack = shift + below;
        let base = start + extras;
        let end = base + registers;
        if end + slack > self.max_stack || (!replacing && frames >= self.max_frames) {
            return Err(Error::of(ErrorKind::StackOverflow, "Stack overflow"));
        }

        let growth = end.saturating_sub(old_len);
        self.heap
            .charge_stack(growth * size_of::<Value>() + if replacing { 0 } else { size_of::<Frame>() })?;
        if let Some((_, _, previous_base)) = previous.filter(|_| highest_open.is_some()) {
            self.close_upvalues(previous_base);
        }
        // Only a Lua callee takes over the frame, and with it where the caller was returning to; a
        // native keeps `Tail`, so its return pops the caller's frame as well.
        if let Some(return_to) = taking_over {
            to = return_to;
        }
        let co = &mut self.running;
        if end > old_len {
            self.stack.resize(end, Value::Nil);
        }

        // Tail calls reuse the caller's area. Move the arguments before clearing any registers.
        let kept = nargs.min(params + extras);
        let real_count = kept.saturating_sub(usize::from(receiver.is_some()));
        let dst = start + usize::from(receiver.is_some() && kept > 0);
        if real_count != 0 {
            match args {
                Args::Slice(values) => self.stack[dst..dst + real_count].copy_from_slice(&values[..real_count]),
                Args::Stack(src, _) => self.stack.copy_within(src..src + real_count, dst),
            }
        }
        if let Some(receiver) = receiver.filter(|_| kept > 0) {
            self.stack[start] = receiver;
        }
        if extras > 0 {
            self.stack[start..start + kept].rotate_left(params);
        }
        // The resize above already nils everything past the old length, so clear only the registers
        // that still hold what an earlier frame left in them.
        let stale = end.min(old_len);
        if stale > start + kept {
            self.stack[start + kept..stale].fill(Value::Nil);
        }
        self.stack.truncate(end);

        // Kahlua's synchronous metamethod and iterator calls establish a yield boundary, and so does
        // `pcall`: `KahluaThread.pcall(int)` runs `call(nArguments)`, which pushes the callee with
        // `canYield` false (KahluaThread.java:130–131, :1209), so `testsuite/lua/coroutine.lua`
        // asserts the "Can not yield" error from `pcall(coroutine.yield)`.
        let can_yield = co.parent.is_some()
            && co.frames.last().is_none_or(|frame| frame.can_yield)
            && !matches!(
                to,
                ReturnTo::One(_)
                    | ReturnTo::Discard
                    | ReturnTo::Compare { .. }
                    | ReturnTo::GenericFor { .. }
                    | ReturnTo::Concat { .. }
                    | ReturnTo::Protected
            );
        let frame = Frame {
            function,
            start,
            base,
            top: end,
            pc: 0,
            registers,
            kind,
            can_yield,
            return_to: to,
            slack,
            shift,
        };
        if replacing {
            *co.frames.last_mut().unwrap() = frame;
        } else {
            co.frames.push(frame);
        }
        self.heap.bytes -= old_len.saturating_sub(end) * size_of::<Value>();
        Ok(())
    }

    /// Fixed-parameter Lua calls can install the new window while the caller,
    /// closure and prototype are already in hand. An open register in the
    /// argument area needs the separate frame storage provided by push_call.
    fn enter_fixed(
        &mut self,
        window: &mut Window,
        function: FnRef,
        dest: u8,
        nargs: usize,
        count: Option<u8>,
    ) -> Result<bool, Error> {
        let closure = self.heap.closures.get(function.arena_handle());
        let proto = self.heap.protos.get(closure.proto.into());
        let (vararg, registers, params, proto_ref, env) =
            (proto.vararg, proto.registers, proto.params, closure.proto, closure.env);
        let co = &self.running;
        let start = window.base + usize::from(dest);
        if vararg || co.open.last().is_some_and(|&(at, _)| at >= start) {
            return Ok(false);
        }
        checkpoint(&self.interrupt, self.instruction_limit, self.remaining)?;
        let caller = co.frames.last().unwrap();
        let slack = caller.slack + 1;
        let end = start + registers;
        if end + slack > self.max_stack || window.frames >= self.max_frames {
            return Err(Error::of(ErrorKind::StackOverflow, "Stack overflow"));
        }
        let old_len = self.stack.len();
        let growth = end.saturating_sub(old_len) * size_of::<Value>();
        self.heap.charge_stack(growth + size_of::<Frame>())?;
        // The VM keeps arguments adjacent to their destination. Copy them
        // before truncating: a call may supply more arguments than parameters.
        let kept = nargs.min(params);
        self.stack.copy_within(start + 1..start + 1 + kept, start);
        self.stack.truncate(start + kept);
        self.stack.resize(end, Value::Nil);
        self.heap.bytes -= old_len.saturating_sub(end) * size_of::<Value>();
        let co = &mut self.running;
        let caller = co.frames.last_mut().unwrap();
        caller.pc = window.pc;
        let frame = Frame {
            function,
            start,
            base: start,
            top: end,
            pc: 0,
            registers,
            kind: FrameKind::Lua,
            can_yield: co.parent.is_some() && caller.can_yield,
            return_to: ReturnTo::Registers { dest, count },
            slack,
            shift: slack,
        };
        co.frames.push(frame);
        *window = Window {
            co: window.co,
            frames: window.frames + 1,
            start,
            base: start,
            top: end,
            pc: 0,
            function,
            proto: proto_ref,
            env,
        };
        Ok(true)
    }

    fn run(&mut self, boundary: CoRef, depth: usize) -> Result<(), Error> {
        loop {
            if self.current == boundary && self.active().frames.len() == depth {
                return Ok(());
            }
            let result = if self.active().frames.is_empty() {
                self.safe_point();
                let len = self.stack.len();
                self.complete_resume(0, len, 0)
            } else if self.frame_kind() == FrameKind::Lua {
                self.run_lua_frames()
            } else {
                self.safe_point();
                self.invoke_native(boundary)
            };
            if let Err(error) = result {
                self.unwind(boundary, depth, error)?;
            }
        }
    }

    #[cold]
    fn unwind(&mut self, boundary: CoRef, depth: usize, mut error: Error) -> Result<(), Error> {
        error.accept_host_fields();
        let mut checked_names = false;
        let mut logger_escaped = false;
        loop {
            if self.current == boundary && self.active().frames.len() == depth {
                return Err(error);
            }
            if self.active().frames.is_empty() {
                if error.kind == ErrorKind::Halted {
                    let Some(parent) = self.active().parent else {
                        return Err(error);
                    };
                    self.active_mut().parent = None;
                    self.stack_truncate(0);
                    self.switch_to(parent);
                    continue;
                }

                let parent = self.active().parent.expect("active coroutine has a resumer");
                let parent_frames = self.co(parent).frames.as_slice();
                let direct_protected_call = matches!(parent_frames,
                    [.., protected, caller, resume]
                        if protected.kind == FrameKind::Protected
                            && caller.kind == FrameKind::Lua
                            && matches!(caller.return_to, ReturnTo::Protected)
                            && resume.kind == FrameKind::Resume
                );
                let interrupted = logger_escaped || (self.dialect.coroutine_error_halts && error.by_error);
                let interrupted_protection = if interrupted && parent == boundary && !(logger_escaped && error.by_error)
                {
                    self.interrupted_protected_call(parent_frames)
                } else {
                    None
                };
                if interrupted && interrupted_protection.is_none() {
                    error = Error::of(ErrorKind::Halted, COROUTINE_CHANGED);
                    continue;
                }

                let value = if interrupted {
                    self.heap.intern(COROUTINE_CHANGED).map_or(self.oom, Value::Str)
                } else {
                    self.coroutine_error(&error)
                };
                let trace = self.trace_value(&error);
                self.active_mut().parent = None;
                self.stack_truncate(0);
                self.switch_to(parent);
                if let Some(protected) = interrupted_protection {
                    if direct_protected_call && matches!(self.frame().return_to, ReturnTo::Tail) {
                        self.pop_frame();
                        let caller = self.pop_frame();
                        self.stack_truncate(caller.start);
                        error = Error::java(JavaException::NullPointer, NULL_CLOSURE);
                        while self
                            .active()
                            .frames
                            .last()
                            .is_some_and(|frame| frame.kind == FrameKind::Protected)
                        {
                            let frame = self.pop_frame();
                            self.unwound(&mut error, frame);
                            self.stack_truncate(frame.start);
                        }
                        logger_escaped = false;
                        checked_names = true;
                        continue;
                    }
                    // The outer Lua mainloop can finish the handback after the protected Java
                    // invocation has thrown. Its resumer can rethrow the assertion and its trace.
                    // If it returns normally, the saved protected depth no longer matches.
                    for frame in self.active_mut().frames[..=protected].iter_mut().rev() {
                        if frame.kind != FrameKind::Protected {
                            break;
                        }
                        frame.kind = FrameKind::EscapedProtected;
                    }
                }
                if self.root_tail_protection_in_child() && direct_protected_call {
                    // The protected continuation belongs to a coroutine that tail-called
                    // pcall. Returning through it exposes a null restoreTop frame.
                    self.discard_frames();
                    let message = if self.dialect.java_error_messages {
                        NULL_RESTORE_FRAME
                    } else {
                        "Cannot read field \"restoreTop\" because \"<local1>\" is null"
                    };
                    error = Error::java(JavaException::NullPointer, message);
                    checked_names = true;
                    continue;
                }
                if self.active().parent.is_some() {
                    if let [caller, resume] = self.active().frames.as_slice() {
                        if matches!(caller.return_to, ReturnTo::Boundary)
                            && resume.kind == FrameKind::Resume
                            && matches!(resume.return_to, ReturnTo::Tail)
                        {
                            let grandparent = self.active().parent.unwrap();
                            if Self::tail_resume_frames(&self.co(grandparent).frames) != 0 {
                                self.discard_frames();
                                self.active_mut().parent = None;
                                self.switch_to(grandparent);
                            }
                        }
                    }
                }
                if self.current == boundary && depth == 0 && self.tail_resumed_through_index() {
                    self.discard_frames();
                    return Err(Error::runtime("Stack underflow"));
                }
                let dead = Self::tail_resume_frames(&self.active().frames);
                if dead != 0 {
                    // The catch handler switches back before reading the surviving frame's closure.
                    for _ in 0..dead {
                        let frame = self.pop_frame();
                        self.stack_truncate(frame.start);
                    }
                    let message = if self.dialect.java_error_messages {
                        NULL_CLOSURE
                    } else {
                        "Cannot read field \"prototype\" because \"<local2>\" is null"
                    };
                    error = Error::java(JavaException::NullPointer, message);
                    checked_names = false;
                    continue;
                }
                match self.finish_slice(&[Value::Bool(false), value, trace]) {
                    Ok(()) => return Ok(()),
                    Err(next) => {
                        error = next;
                        checked_names = false;
                        continue;
                    }
                }
            }
            let frame = self.frame();
            if frame.kind == FrameKind::Protected && !logger_escaped && error.kind != ErrorKind::Halted {
                let value = self.protected_error_value(&error);
                let trace = self.trace_value(&error);
                Self::render_trace_prefix(&mut error);
                error.project_message();
                let bytes =
                    Error::USERDATA_BYTES + error.traceback.len() + error.message.as_ref().map_or(0, String::len);
                let exception = self
                    .heap
                    .new_boxed_userdata(Box::new(error), bytes, None)
                    .and_then(|exception| {
                        self.heap.set_userdata_slots(exception, vec![value])?;
                        Ok(exception)
                    })
                    .map_or(Value::Nil, Value::Userdata);
                match self.finish_slice(&[Value::Bool(false), value, trace, exception]) {
                    Ok(()) => return Ok(()),
                    Err(next) => {
                        error = next;
                        checked_names = false;
                        continue;
                    }
                }
            }
            if self.dialect.java_error_messages
                && frame.kind != FrameKind::EscapedProtected
                && self.java_unwind(&mut error, frame, &mut checked_names)
            {
                if self.root_tail_protection_in_child() {
                    self.discard_frames();
                    error = Error::java(JavaException::NullPointer, NULL_RESTORE_FRAME);
                    continue;
                }
                logger_escaped = self.current != boundary
                    && !self
                        .active()
                        .frames
                        .iter()
                        .any(|frame| frame.kind == FrameKind::Protected);
            }
            self.unwound(&mut error, frame);
            self.pop_frame();
            self.stack_truncate(frame.start);
        }
    }

    fn discard_frames(&mut self) {
        while let Some(frame) = self.active().frames.last().copied() {
            self.pop_frame();
            self.stack_truncate(frame.start);
        }
    }

    fn interrupted_protected_call(&self, frames: &[Frame]) -> Option<usize> {
        let protected = frames.iter().rposition(|frame| frame.kind == FrameKind::Protected)?;
        let [caller, .., resume] = frames.get(protected + 1..)? else {
            return None;
        };
        if !matches!(caller.return_to, ReturnTo::Protected) || resume.kind != FrameKind::Resume {
            return None;
        }
        frames[protected + 1..frames.len() - 1]
            .iter()
            .all(|&frame| frame.kind == FrameKind::Lua && !self.logger_has_null_method(frame))
            .then_some(protected)
    }

    fn root_tail_protection_in_child(&self) -> bool {
        self.active().parent.is_some()
            && matches!(self.active().frames.as_slice(), [root, protected, ..]
                if matches!(root.return_to, ReturnTo::Boundary)
                    && protected.kind == FrameKind::Protected
                    && matches!(protected.return_to, ReturnTo::Tail))
    }

    fn tail_resume_frames(frames: &[Frame]) -> usize {
        match frames {
            [.., surviving, caller, resume]
                if surviving.function.is_native()
                    && caller.kind == FrameKind::Lua
                    && resume.kind == FrameKind::Resume
                    && matches!(resume.return_to, ReturnTo::Tail) =>
            {
                2
            }
            [.., surviving, caller, protected, resume]
                if surviving.function.is_native()
                    && caller.kind == FrameKind::Lua
                    && protected.kind == FrameKind::Protected
                    && matches!(protected.return_to, ReturnTo::Tail)
                    && resume.kind == FrameKind::Resume
                    && matches!(resume.return_to, ReturnTo::Protected) =>
            {
                3
            }
            _ => 0,
        }
    }

    fn tail_resumed_through_index(&self) -> bool {
        let [.., caller, index, resume] = self.active().frames.as_slice() else {
            return false;
        };
        if caller.function.is_native()
            || !matches!(index.return_to, ReturnTo::One(_))
            || resume.kind != FrameKind::Resume
            || !matches!(resume.return_to, ReturnTo::Tail)
        {
            return false;
        }
        let proto = self.heap.closure(caller.function).proto;
        caller
            .pc
            .checked_sub(1)
            .and_then(|pc| self.heap.protos.get(proto.into()).code.word(pc))
            .is_some_and(|instruction| matches!(op(instruction), OP_GETTABLE | OP_GETGLOBAL | OP_SELF))
    }

    fn invoke_native(&mut self, boundary: CoRef) -> Result<(), Error> {
        let frame = self.frame();
        let code = self.heap.native(frame.function).code;
        match code {
            NativeCode::Host(_)
            | NativeCode::Select
            | NativeCode::ToString
            | NativeCode::IPairs
            | NativeCode::IPairsStep
            | NativeCode::PairsStep
            | NativeCode::UnaryMath { .. } => {
                let mut ctx = Ctx {
                    vm: self,
                    base: frame.base,
                    top: frame.top,
                    function: frame.function,
                };
                let result = match code {
                    NativeCode::Host(function) => function(&mut ctx),
                    NativeCode::ToString => crate::stdlib::base::tostring(&mut ctx),
                    NativeCode::IPairs => crate::stdlib::table::raw_ipairs(&mut ctx),
                    NativeCode::Select => crate::stdlib::base::select(&mut ctx),
                    NativeCode::PairsStep => crate::stdlib::table::iterate(&mut ctx),
                    NativeCode::IPairsStep => crate::stdlib::table::ipairs_step(&mut ctx),
                    NativeCode::UnaryMath { name, eval } => crate::stdlib::math::unary(&mut ctx, name, eval),
                    _ => unreachable!(),
                }?;
                let count = match result {
                    Ret::Values(count) | Ret::Yield(count) => count,
                };
                let start = self
                    .stack
                    .len()
                    .checked_sub(count)
                    .filter(|&start| start >= frame.base)
                    .ok_or_else(|| Error::runtime("invalid native result count"))?;
                if matches!(result, Ret::Yield(_)) {
                    if self.current == boundary || !frame.can_yield {
                        return Err(Error::runtime("Can not yield outside of a coroutine"));
                    }
                    self.pop_frame();
                    self.active_mut().suspended = Some(frame.return_to);
                    self.complete_resume(start, count, frame.start)
                } else {
                    self.finish(start, count)
                }
            }
            NativeCode::ProtectedCall => {
                self.active_mut().frames.last_mut().unwrap().kind = FrameKind::Protected;
                let fun = self.stack.get(frame.base).copied().unwrap_or(Value::Nil);
                self.start_call(
                    fun,
                    Args::Stack(
                        (frame.base + 1).min(frame.top),
                        frame.top.saturating_sub(frame.base + 1),
                    ),
                    ReturnTo::Protected,
                    CallStyle::Direct,
                )
            }
            NativeCode::Resume => self.resume(frame),
        }
    }

    fn resume(&mut self, frame: Frame) -> Result<(), Error> {
        let target = self.stack.get(frame.base).copied().unwrap_or(Value::Nil);
        let co = match target {
            Value::Thread(co) => co,
            Value::Nil => return Err(self.missing_argument(1, "resume")),
            _ => return Err(Error::runtime("argument must be a coroutine")),
        };
        let status = self.co(co).status();
        if status != "suspended" {
            return Err(Error::runtime(format!(
                "Can not resume coroutine that is in status: {status}"
            )));
        }
        let args = self.stack[frame.base + 1..frame.top].to_vec();
        let parent = self.current;
        self.active_mut().frames.last_mut().unwrap().kind = FrameKind::Resume;
        self.switch_to(co);
        self.active_mut().parent = Some(parent);
        // CoroutineLib.java:118–121 makes room for the arguments in the resumer's own frame, so a
        // failure to make room is raised in the resumer and the coroutine stays suspended. Making
        // room is the only step that can fail, and nothing the target holds is consumed before it
        // has. `Some` carries the continuation of a coroutine that yielded from a native; `None`
        // means its entry frame is already pushed.
        let made_room = if let Some(entry) = self.active().entry {
            match self.start_call(
                Value::Function(entry),
                Args::Slice(&args),
                ReturnTo::Boundary,
                CallStyle::Direct,
            ) {
                Ok(()) => {
                    self.active_mut().entry = None;
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        } else {
            let to = self.active().suspended.expect("suspended coroutine has a continuation");
            // The suspended native's result area was removed when it yielded.
            let start = self.stack.len();
            match self.stack_resize(start + args.len()) {
                Ok(()) => {
                    self.active_mut().suspended = None;
                    self.stack[start..].copy_from_slice(&args);
                    Ok(Some((to, start)))
                }
                Err(error) => Err(error),
            }
        };
        match made_room {
            Ok(None) => Ok(()),
            Ok(Some((to, start))) => self.deliver(to, start, args.len(), start),
            Err(error) => {
                self.active_mut().parent = None;
                self.switch_to(parent);
                self.active_mut().frames.last_mut().unwrap().kind = FrameKind::Native;
                Err(error)
            }
        }
    }

    fn complete_resume(&mut self, start: usize, count: usize, keep: usize) -> Result<(), Error> {
        let mut values = Vec::with_capacity(count + 1);
        values.push(Value::Bool(true));
        values.extend_from_slice(&self.stack[start..start + count]);
        let parent = self.active().parent.expect("active coroutine has a resumer");
        self.active_mut().parent = None;
        self.stack_truncate(keep);
        self.switch_to(parent);
        self.finish_slice(&values)
    }

    fn finish_slice(&mut self, values: &[Value]) -> Result<(), Error> {
        let frame = self.pop_frame();
        let start = frame.start;
        let end = start + values.len();
        self.stack_resize(end)?;
        self.stack[start..end].copy_from_slice(values);
        self.deliver(frame.return_to, start, values.len(), start)
    }

    fn finish(&mut self, mut start: usize, mut count: usize) -> Result<(), Error> {
        loop {
            let frame = self.pop_frame();
            match frame.return_to {
                ReturnTo::Tail => continue,
                ReturnTo::Protected => {
                    if self.frame().kind == FrameKind::EscapedProtected {
                        return Err(Error::runtime(STACK_DEPTH_CHANGED));
                    }
                    let dest = self.frame().base;
                    self.stack.copy_within(start..start + count, dest + 1);
                    self.stack[dest] = Value::Bool(true);
                    start = dest;
                    count += 1;
                }
                to => return self.deliver(to, start, count, frame.start),
            }
        }
    }

    fn deliver(&mut self, to: ReturnTo, start: usize, count: usize, clear_from: usize) -> Result<(), Error> {
        // Only the single-value destinations want the first result, and the one a Lua call returns
        // to (`Registers`) is the hot one, so reading it is left to the arms that use it.
        let first = |vm: &Self| {
            if count == 0 { Value::Nil } else { vm.stack[start] }
        };
        match to {
            ReturnTo::Boundary => {
                self.stack.copy_within(start..start + count, clear_from);
                self.stack_truncate(clear_from + count);
            }
            ReturnTo::Tail => self.finish(start, count)?,
            ReturnTo::Protected => {
                if self.frame().kind == FrameKind::EscapedProtected {
                    return Err(Error::runtime(STACK_DEPTH_CHANGED));
                }
                let dest = self.frame().base;
                self.stack.copy_within(start..start + count, dest + 1);
                self.stack[dest] = Value::Bool(true);
                self.finish(dest, count + 1)?;
            }
            ReturnTo::Registers { dest, count: wanted } => {
                self.store_results(self.frame().base + dest as usize, wanted.map(usize::from), start, count)?;
            }
            // Each of these reads the result before it moves the stack from under it: `clear_from`
            // is at or below `start`, and the results go down to `base + 3`.
            ReturnTo::One(dest) => {
                let first = first(self);
                self.stack_truncate(clear_from);
                self.set(self.frame().base + dest as usize, first);
            }
            ReturnTo::Discard => self.stack_truncate(clear_from),
            ReturnTo::Compare { invert, skip_if } => {
                let first = first(self);
                self.stack_truncate(clear_from);
                if (first.truthy() ^ invert) == skip_if {
                    self.advance(1);
                }
            }
            ReturnTo::GenericFor { base, count: wanted } => {
                let first = first(self);
                let base = self.frame().base + base as usize;
                self.store_results(base + 3, Some(wanted as usize), start, count)?;
                if first.is_nil() {
                    self.advance(1);
                } else {
                    self.set(base + 2, first);
                }
            }
            ReturnTo::Concat {
                dest,
                first: left,
                next,
            } => {
                let result = first(self);
                self.stack_truncate(clear_from);
                let base = self.frame().base;
                self.concat(base + dest as usize, base + left as usize, base + next as usize, result)?;
            }
        }
        Ok(())
    }

    fn store_results(&mut self, dest: usize, wanted: Option<usize>, start: usize, count: usize) -> Result<(), Error> {
        let (base, registers, slack, old_len) = {
            let co = &self.running;
            let frame = co.frames.last().expect("a call returns into a frame");
            (frame.base, frame.registers, frame.slack, self.stack.len())
        };
        let fixed = base + registers;
        let n = wanted.unwrap_or(count);
        let end = dest + n;
        let len = fixed.max(end);
        if len + slack > self.max_stack {
            return Err(Error::of(ErrorKind::StackOverflow, "Stack overflow"));
        }
        self.heap
            .charge_stack(len.saturating_sub(old_len) * size_of::<Value>())?;
        self.heap.bytes -= old_len.saturating_sub(len) * size_of::<Value>();
        self.stack.store_results(dest, start, count.min(n), len);
        let co = &mut self.running;
        co.frames.last_mut().unwrap().top = if wanted.is_some() { fixed } else { end };
        Ok(())
    }

    /// KahluaThread.call(int) wraps a JavaFunction exception. Bytecode CALL and TAILCALL instead
    /// invoke callJava directly. Wrap while the native's arguments and exception value are live.
    #[cold]
    fn java_unwind(&self, error: &mut Error, frame: Frame, checked_names: &mut bool) -> bool {
        if !matches!(error.kind, ErrorKind::Runtime | ErrorKind::StackOverflow) {
            return false;
        }
        if frame.function.is_native() {
            if !matches!(frame.return_to, ReturnTo::Registers { .. } | ReturnTo::Tail) {
                let name = self.heap.java_native_name(frame.function);
                let mut message: Vec<u16> = error.exception.name().encode_utf16().collect();
                message.push(u16::from(b' '));
                self.heap.append_error_message(&mut message, error);
                message.extend(" in ".encode_utf16());
                message.extend(name.encode_utf16());
                error.set_message_units(message);
                error.exception = JavaException::Runtime;
                error.value = Value::Nil;
            }
        } else if !*checked_names {
            *checked_names = true;
            if self
                .active()
                .frames
                .iter()
                .any(|&frame| self.logger_has_null_method(frame))
            {
                if let Some(text) = &mut error.text {
                    text.message = None;
                }
                error.message = Some("Method name is null".to_owned());
                error.exception = JavaException::NullPointer;
                error.value = Value::Nil;
                return true;
            }
        }
        false
    }

    fn logger_has_null_method(&self, frame: Frame) -> bool {
        if frame.function.is_native() {
            return false;
        }
        let proto = self.heap.protos.get(self.heap.closure(frame.function).proto.into());
        // The port's source loads correspond to the game's null-filename path. With no lines
        // DebugInfo generates a fallback name, even when the display name itself is null.
        !proto.lines.is_empty() && matches!(proto.display, Some(None))
    }

    fn protected_error_message(&self, error: &Error) -> Option<Vec<u16>> {
        if self.dialect.java_error_messages
            && matches!(error.kind, ErrorKind::Runtime | ErrorKind::StackOverflow)
            && (error.message.is_some() || error.message_units().is_some())
        {
            let mut message = Vec::new();
            self.heap.append_error_message(&mut message, error);
            message.push(u16::from(b' '));
            message.extend(error.exception.name().encode_utf16());
            Some(message)
        } else {
            None
        }
    }

    fn protected_error_value(&mut self, error: &Error) -> Value {
        if let Some(message) = self.protected_error_message(error) {
            return self.heap.intern_units(&message).map_or(self.oom, Value::Str);
        }
        self.error_value(error)
    }

    pub(super) fn missing_argument(&self, n: usize, function: &str) -> Error {
        let space = if self.dialect.java_error_messages { " " } else { "" };
        Error::runtime(format!("missing argument #{n}{space}to '{function}'"))
    }

    fn error_value(&mut self, error: &Error) -> Value {
        match (error.message_units(), &error.message) {
            (Some(units), _) => self.heap.intern_units(units).map_or(self.oom, Value::Str),
            (_, Some(message)) => self.heap.intern(message).map_or(self.oom, Value::Str),
            _ => error.value,
        }
    }

    fn coroutine_error(&mut self, error: &Error) -> Value {
        if error.message.is_some() || error.message_units().is_some() || matches!(error.value, Value::Str(_)) {
            return self.error_value(error);
        }
        let message = self.heap.java_units(error.value, true);
        self.heap.intern_units(&message).map_or(self.oom, Value::Str)
    }

    /// Records a frame the error is unwinding through: the trace line, and the chunk and line of
    /// the innermost Lua frame, which is the position a host reports.
    fn unwound(&self, error: &mut Error, frame: Frame) {
        // A halt carries no trace: the assertion that raises it fires in `pcall` once the call has
        // returned, where the coroutine's own trace has already been cleared.
        if error.kind == ErrorKind::Halted {
            return;
        }
        self.append_trace(&mut error.text_mut().trace, frame);
        if error.chunk.is_some() || frame.function.is_native() {
            return;
        }
        let proto = self.heap.protos.get(self.heap.closure(frame.function).proto.into());
        if let Some(&line) = frame.pc.checked_sub(1).and_then(|pc| proto.lines.get(pc)) {
            error.chunk = Some(proto.source.to_string());
            error.line = Some(line);
        }
    }

    fn trace_value(&mut self, error: &Error) -> Value {
        let Some(prefix) = error.text.as_ref().and_then(|text| text.prefix.as_deref()) else {
            return self
                .heap
                .intern_units(error.traceback_units())
                .map_or(self.empty, Value::Str);
        };
        // The prefix comes from Lua, so charge the buffer before building it. Rendering a trace must
        // not fail, so a limit reached here gives the empty trace Kahlua gives for a missing one.
        let bytes = (prefix.len() + error.traceback_units().len()) * size_of::<u16>();
        if self.heap.charge(bytes).is_err() {
            return self.empty;
        }
        let units: Vec<_> = prefix
            .iter()
            .copied()
            .chain(error.traceback_units().iter().copied())
            .collect();
        let value = self.heap.intern_units(&units).map_or(self.empty, Value::Str);
        self.heap.release(bytes);
        value
    }

    /// Renders the prefix into the trace, as Kahlua's `Coroutine.stackTrace` already holds it.
    fn render_trace_prefix(error: &mut Error) {
        if error.text.is_some() {
            error.traceback = error.display_trace();
            let text = error.text_mut();
            text.prefix = None;
            text.trace = Vec::new();
        }
    }

    pub(super) fn advance(&mut self, offset: isize) {
        let frame = self.active_mut().frames.last_mut().unwrap();
        frame.pc = frame.pc.wrapping_add_signed(offset);
    }

    pub(super) fn get(&self, index: usize) -> Value {
        self.stack[index]
    }

    pub(super) fn set(&mut self, index: usize, value: Value) {
        self.stack[index] = value;
    }

    /// Everything the loop reads for every instruction of one Lua frame, taken from the heap once
    /// when the frame is entered.
    fn load_window(&self) -> Window {
        let frame = self.frame();
        let closure = self.heap.closure(frame.function);
        Window {
            co: self.current,
            frames: self.active().frames.len(),
            start: frame.start,
            base: frame.base,
            top: frame.top,
            pc: frame.pc,
            function: frame.function,
            proto: closure.proto,
            env: closure.env,
        }
    }

    /// Writes the window's program counter back into its frame. Every operation that pushes or pops
    /// a frame does this first, so the frame it leaves behind reports the right line.
    fn store_pc(&mut self, window: &Window) {
        self.active_mut()
            .frames
            .last_mut()
            .expect("executing coroutine has a frame")
            .pc = window.pc;
    }

    /// Deliver a fixed Lua return directly into the calling Lua frame.
    fn return_to_lua(&mut self, window: &mut Window, start: usize, count: usize) -> bool {
        let co = &mut self.running;
        let Some([caller, callee]) = co.frames.last_chunk::<2>() else {
            return false;
        };
        let ReturnTo::Registers {
            dest,
            count: Some(wanted),
        } = callee.return_to
        else {
            return false;
        };
        if self.heap.limit.is_some() || co.open.last().is_some_and(|&(i, _)| i >= callee.base) {
            return false;
        }
        let dest = caller.base + usize::from(dest);
        let wanted = usize::from(wanted);
        let fixed = caller.base + caller.registers;
        let len = fixed.max(dest + wanted);
        if len + caller.slack > self.max_stack {
            return false;
        }
        let old = self.stack.len();
        let bytes = self.heap.bytes - size_of::<Frame>();
        let Some(bytes) = bytes.checked_add(len.saturating_sub(old) * size_of::<Value>()) else {
            return false;
        };
        self.heap.bytes = bytes - old.saturating_sub(len) * size_of::<Value>();
        co.frames.pop();
        co.frames.last_mut().unwrap().top = fixed;
        self.stack.store_results(dest, start, count.min(wanted), len);
        *window = self.load_window();
        true
    }

    /// Run Lua frames until the outer loop must handle a continuation, native call or error.
    fn run_lua_frames(&mut self) -> Result<(), Error> {
        let mut window = self.load_window();
        let result = self.execute(&mut window);
        // An operation that changed frames stored the counter itself; otherwise the frame is still
        // the window's, and a trace built from here needs the instruction that failed.
        if result.is_err() && self.current == window.co && self.active().frames.len() == window.frames {
            self.store_pc(&window);
        }
        result
    }

    /// Direct Lua calls and returns replace the active window. Slow operations
    /// publish its program counter before transferring control to another frame.
    fn execute(&mut self, window: &mut Window) -> Result<(), Error> {
        macro_rules! rk {
            ($stack:expr, $constants:expr, $operand:expr) => {{
                let operand = $operand;
                if is_k(operand) {
                    $constants[index_k(operand) as usize]
                } else {
                    $stack[operand as u8 as usize]
                }
            }};
        }
        macro_rules! rb {
            ($i:expr) => {
                window.base + b($i) as usize
            };
        }
        macro_rules! rc {
            ($i:expr) => {
                window.base + c($i) as usize
            };
        }

        loop {
            self.safe_point();
            let Some(i) = super::threaded::batch(self, window)? else {
                continue;
            };
            let proto = self.heap.protos.get(window.proto.into());
            let constants = &proto.constants;
            let stack = &mut self.stack;
            let opcode = op(i);
            let ra = window.base + a(i) as usize;
            match opcode {
                OP_GETUPVAL | OP_SETUPVAL => {
                    let reference = self.heap.closure(window.function).upvalues[b(i) as usize];
                    let upvalue = *self.heap.upvalues.get(reference.into());
                    if opcode == OP_GETUPVAL {
                        let value = match upvalue {
                            UpValue::Open(co, index) => self.stack_value(co, index),
                            UpValue::Closed(value) => value,
                        };
                        self.stack[ra] = value;
                    } else {
                        let value = self.get(ra);
                        match upvalue {
                            UpValue::Open(co, index) => self.set_stack_value(co, index, value),
                            UpValue::Closed(_) => {
                                *self.heap.upvalues.get_mut(reference.into()) = UpValue::Closed(value);
                            }
                        }
                    }
                }
                OP_GETGLOBAL | OP_GETTABLE | OP_SELF => {
                    let (object, key) = if opcode == OP_GETGLOBAL {
                        (Value::Table(window.env), constants[bx(i) as usize])
                    } else {
                        (stack[rb!(i)], rk!(stack[window.base..], constants, c(i)))
                    };
                    if opcode == OP_SELF {
                        self.stack[ra + 1] = object;
                    }
                    match self.find_index(object, key)? {
                        Lookup::Value(value) => self.stack[ra] = value,
                        Lookup::Call(fun) => {
                            self.store_pc(window);
                            self.meta_call(fun, [object, key, Value::Nil], ReturnTo::One(a(i) as u8))?;
                            return Ok(());
                        }
                    }
                }
                OP_SETGLOBAL | OP_SETTABLE => {
                    let (object, key, value, metamethod) = if opcode == OP_SETGLOBAL {
                        let value = stack[ra];
                        let key = constants[bx(i) as usize];
                        let env = window.env;
                        (Value::Table(env), key, value, self.global_newindex(env, key, value)?)
                    } else {
                        let object = stack[ra];
                        let key = rk!(stack[window.base..], constants, b(i));
                        let value = rk!(stack[window.base..], constants, c(i));
                        (object, key, value, self.find_newindex(object, key, value)?)
                    };
                    if let Some(fun) = metamethod {
                        self.store_pc(window);
                        self.meta_call(fun, [object, key, value], ReturnTo::Discard)?;
                        return Ok(());
                    }
                }
                OP_NEWTABLE => {
                    let table = self.heap.new_table()?;
                    self.stack[ra] = Value::Table(table);
                }
                OP_ADD..=OP_POW => {
                    let (lhs, rhs) = (
                        rk!(stack[window.base..], constants, b(i)),
                        rk!(stack[window.base..], constants, c(i)),
                    );
                    self.store_pc(window);
                    if self.arithmetic(opcode, lhs, rhs, ra)? == Flow::Frame {
                        return Ok(());
                    }
                }
                OP_UNM => {
                    // B may be constant-addressed here, and KahluaThread reads it as a register
                    // anyway (KahluaThread.java:339), landing past the frame in Java's object stack
                    // where the slot reads as null. So a slot this frame does not have reads as nil,
                    // and the missing `__unm` then raises "tried to call nil" as Kahlua does.
                    let value = self.stack.get(rb!(i)).copied().unwrap_or(Value::Nil);
                    if let Some(number) = self.raw_number(value) {
                        self.stack[ra] = Value::Number(self.dialect.negate(number));
                    } else {
                        self.store_pc(window);
                        let fun = self.meta(value, Name::Unm)?;
                        self.meta_call(fun, [value, Value::Nil, Value::Nil], ReturnTo::One(a(i) as u8))?;
                        return Ok(());
                    }
                }
                OP_LEN => {
                    let value = self.get(rb!(i));
                    if let Value::Table(table) = value {
                        // A table reaches here only when its length reads through its metatable
                        // (`Dialect::metatable_reads`); the threaded handler measures every other one.
                        self.stack[ra] = Value::Number(self.heap.length(table)? as f64);
                    } else {
                        let fun = self.meta(value, Name::Len)?;
                        if fun.is_nil() {
                            return Err(Error::runtime("__len not defined for operand"));
                        }
                        self.store_pc(window);
                        self.meta_call(fun, [value, Value::Nil, Value::Nil], ReturnTo::One(a(i) as u8))?;
                        return Ok(());
                    }
                }
                OP_CONCAT => {
                    let (rb, rc) = (rb!(i), rc!(i));
                    self.store_pc(window);
                    if self.concat(ra, rb, rc, self.get(rc))? == Flow::Frame {
                        return Ok(());
                    }
                }
                OP_EQ | OP_LT | OP_LE => {
                    let (lhs, rhs) = (
                        rk!(stack[window.base..], constants, b(i)),
                        rk!(stack[window.base..], constants, c(i)),
                    );
                    let skip_if = a(i) == 0;
                    let decided = match self.raw_compare(opcode, lhs, rhs) {
                        Some(result) => result,
                        None => {
                            self.store_pc(window);
                            match self.compare_meta(opcode, lhs, rhs, skip_if)? {
                                Some(result) => result,
                                None => return Ok(()),
                            }
                        }
                    };
                    if decided == skip_if {
                        window.pc += 1;
                    }
                }
                OP_CALL | OP_TAILCALL => {
                    let nargs = if b(i) == 0 {
                        window.top.saturating_sub(ra + 1)
                    } else {
                        b(i) as usize - 1
                    };
                    let to = if opcode == OP_TAILCALL {
                        ReturnTo::Tail
                    } else {
                        ReturnTo::Registers {
                            dest: a(i) as u8,
                            count: c(i).checked_sub(1).map(|n| n as u8),
                        }
                    };
                    let fun = self.get(ra);
                    if let (Value::Function(function), ReturnTo::Registers { dest, count }) = (fun, to) {
                        if !function.is_native() && self.enter_fixed(window, function, dest, nargs, count)? {
                            continue;
                        }
                    }
                    self.store_pc(window);
                    self.start_call(fun, Args::Stack(ra + 1, nargs), to, CallStyle::Bytecode)?;
                    if let Value::Function(function) = fun {
                        if !function.is_native() {
                            *window = self.load_window();
                            continue;
                        }
                    }
                    return Ok(());
                }
                OP_RETURN => {
                    let count = if b(i) == 0 {
                        window.top.saturating_sub(ra)
                    } else {
                        b(i) as usize - 1
                    };
                    if b(i) != 0 && self.return_to_lua(window, ra, count) {
                        continue;
                    }
                    self.store_pc(window);
                    let to = self.active().frames.last().unwrap().return_to;
                    self.finish(ra, count)?;
                    if matches!(to, ReturnTo::Registers { .. }) {
                        *window = self.load_window();
                        continue;
                    }
                    return Ok(());
                }
                OP_TFORLOOP => {
                    self.store_pc(window);
                    self.start_call(
                        self.get(ra),
                        Args::Stack(ra + 1, 2),
                        ReturnTo::GenericFor {
                            base: a(i) as u8,
                            count: c(i) as u8,
                        },
                        CallStyle::Direct,
                    )?;
                    return Ok(());
                }
                OP_SETLIST => {
                    let count = if b(i) == 0 {
                        window.top.saturating_sub(ra + 1)
                    } else {
                        b(i) as usize
                    };
                    let block = if c(i) == 0 {
                        let Some(block) = self.heap.protos.get(window.proto.into()).code.word(window.pc) else {
                            return Err(Error::runtime("invalid bytecode program counter"));
                        };
                        window.pc += 1;
                        block
                    } else {
                        c(i)
                    };
                    let offset = (block as i32).wrapping_sub(1).wrapping_mul(FIELDS_PER_FLUSH as i32);
                    let Value::Table(table) = self.get(ra) else {
                        return Err(Error::runtime("expected a table"));
                    };
                    for index in 1..=count {
                        self.heap.rawset(
                            table,
                            Value::Number(f64::from(offset.wrapping_add(index as i32))),
                            self.get(ra + index),
                        )?;
                    }
                }
                OP_CLOSE => self.close_upvalues(ra),
                OP_CLOSURE => {
                    let child = self.heap.protos.get(window.proto.into()).children[bx(i) as usize];
                    let count = self.heap.protos.get(child.into()).upvalues;
                    let mut upvalues = Vec::with_capacity(count);
                    for _ in 0..count {
                        let Some(binding) = self.heap.protos.get(window.proto.into()).code.word(window.pc) else {
                            return Err(Error::runtime("invalid bytecode program counter"));
                        };
                        window.pc += 1;
                        let operand = b(binding) as usize;
                        upvalues.push(if op(binding) == OP_MOVE {
                            self.capture(window.base + operand)?
                        } else {
                            self.heap.closure(window.function).upvalues[operand]
                        });
                    }
                    let closure = self.allocate_closure(child, window.env, upvalues.into_boxed_slice())?;
                    self.stack[ra] = Value::Function(closure);
                }
                OP_VARARG => {
                    let available = window.base - window.start;
                    let variable = b(i) == 0;
                    let count = if variable { available } else { b(i) as usize - 1 };
                    let end = ra + count;
                    if end > self.stack.len() {
                        self.stack_resize(end)?;
                    }
                    let start = window.start;
                    let copied = count.min(available);
                    let co = &mut self.running;
                    self.stack.copy_within(start..start + copied, ra);
                    self.stack[ra + copied..end].fill(Value::Nil);
                    if variable {
                        co.frames.last_mut().unwrap().top = end;
                        window.top = end;
                    }
                }
                _ => return Err(Error::runtime("invalid bytecode opcode")),
            }
        }
    }

    #[inline(never)]
    fn global_newindex(&mut self, env: TableRef, key: Value, value: Value) -> Result<Option<Value>, Error> {
        let mut alias = None;
        if self.dialect.java_error_messages {
            if let (Value::Function(function), Value::Str(name)) = (value, key) {
                if !function.is_native() {
                    self.heap.closures.get_mut(function.arena_handle()).debug_name = Some(name);
                    alias = Some(name);
                }
            }
        }
        if self.heap.table(env).metatable().is_none() {
            if let Some(name) = alias {
                let hint = &mut self.field_slots[name.index as usize % 1024];
                let table = self.heap.tables.get_mut(env.into());
                if table.replace_at(*hint, key, value) {
                    return Ok(None);
                }
                *hint = table.place(key).slot().unwrap_or_else(|| table.next_slot());
            }
            self.heap.rawset(env, key, value)?;
            Ok(None)
        } else {
            self.find_newindex(Value::Table(env), key, value)
        }
    }

    /// What `OP_FORPREP` and `OP_FORLOOP` raise for a loop value that is not a number: `KahluaUtil.fromDouble`
    /// casts it to `Double` and reads it, so a nil is a null dereference and anything else a failed cast.
    pub(super) fn for_number_error(&self, value: Value) -> Error {
        if value.is_nil() {
            crate::java::from_double_null(self.dialect)
        } else {
            self.cast_error(value, crate::java::class::DOUBLE)
        }
    }

    pub(crate) fn finalize_error(&mut self, error: &mut Error) {
        Self::render_trace_prefix(error);
        if let Some(message) = self.protected_error_message(error) {
            error.set_message_units(message);
        }
        error.value = self.error_value(error);
        if let Some(message) = error.text.take().and_then(|text| text.message) {
            error.message = Some(String::from_utf16_lossy(&message));
        }
        if error.message.is_none() {
            // KahluaException.getMessage() is `errorMessage.toString()` (KahluaException.java:35–40):
            // a string as itself, a number as Java's `Double.toString`, anything else as Kahlua
            // renders it. `value` still holds what the script raised.
            error.message = Some(match error.value {
                Value::Str(string) => self.heap.string(string).to_utf8_lossy(),
                value => self.heap.java_string(value, true),
            });
        } else if error.value == self.oom {
            error.message = Some(OUT_OF_MEMORY.to_owned());
        }
    }
}
