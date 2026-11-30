use std::{mem::size_of, sync::atomic::Ordering};

use kahlua_compiler::opcode::*;

/// `KahluaUtil.luaAssert(coroutine == currentCoroutine, ..)` in `KahluaThread.pcall`: the wording a Kahlua
/// stops with when an error has left a coroutine it was protecting a call in.
const COROUTINE_CHANGED: &str = "Internal Kahlua error - coroutine changed in pcall";

use super::{
    Ctx, Frame, FrameKind, MAX_NATIVE_DEPTH, NativeCode, Ret, ReturnTo, UpValue, Vm,
    meta::{Lookup, Name},
};
use crate::{CoRef, Error, ErrorKind, FnRef, TableRef, Value, heap::OUT_OF_MEMORY, value::ProtoRef};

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

/// What the interpreter loop reads for every instruction of one Lua frame.
struct Window {
    co: CoRef,
    frames: usize,
    start: usize,
    base: usize,
    top: usize,
    pc: usize,
    function: FnRef,
    proto: ProtoRef,
    env: TableRef,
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

fn checkpoint(interrupt: &std::sync::atomic::AtomicBool, limit: Option<u64>, remaining: u64) -> Result<(), Error> {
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
        let start = self.active().stack.len();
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
            self.active().stack[start..].to_vec()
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
            Value::Nil if matches!(style, CallStyle::Bytecode) => return Err(Error::runtime("Tried to call nil")),
            Value::Nil => return Err(Error::runtime("tried to call nil")),
            _ if matches!(style, CallStyle::Direct) => return Err(Error::runtime("tried to call a non-function")),
            _ => match self.meta(fun, Name::Call) {
                Value::Function(function) => (function, Some(fun)),
                Value::Nil => {
                    return Err(Error::runtime(format!(
                        "Object {} did not have __call metatable set",
                        self.heap.java_string(fun, false)
                    )));
                }
                meta => {
                    return Err(Error::runtime(format!(
                        "Tried to call a non-function: {}",
                        self.heap.java_string(meta, false)
                    )));
                }
            },
        };
        self.push_call(function, args, receiver, to)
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
            ReturnTo::Registers { dest, .. } => Some(dest),
            ReturnTo::GenericFor { base, .. } => Some(base + 3),
            _ => None,
        };
        // Everything this call reads of the coroutine it is pushing onto, in one arena access, and
        // as the numbers it wants rather than whole frames: a frame is wide, and copying one here
        // costs more than the handful of fields that are read from it. `previous` is the caller's
        // own area, which a tail call hands to its callee; `taking_over` is where that caller was
        // returning to, which only a Lua callee inherits.
        let (caller_slack, caller_base, previous, taking_over, highest_open, old_len, frames) = {
            let co = self.active();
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
                co.stack.len(),
                co.frames.len(),
            )
        };
        let start = if let Some((previous_start, ..)) = previous {
            previous_start
        } else if let Some(base) = reuse.filter(|&base| highest_open.is_none_or(|index| index < base)) {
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
        let co = self.active_mut();
        if end > old_len {
            co.stack.resize(end, Value::Nil);
        }

        // Tail calls reuse the caller's area. Move the arguments before clearing any registers.
        let kept = nargs.min(params + extras);
        let real_count = kept.saturating_sub(usize::from(receiver.is_some()));
        let dst = start + usize::from(receiver.is_some() && kept > 0);
        if real_count != 0 {
            match args {
                Args::Slice(values) => co.stack[dst..dst + real_count].copy_from_slice(&values[..real_count]),
                Args::Stack(src, _) => co.stack.copy_within(src..src + real_count, dst),
            }
        }
        if let Some(receiver) = receiver.filter(|_| kept > 0) {
            co.stack[start] = receiver;
        }
        if extras > 0 {
            co.stack[start..start + kept].rotate_left(params);
        }
        // The resize above already nils everything past the old length, so clear only the registers
        // that still hold what an earlier frame left in them.
        let stale = end.min(old_len);
        if stale > start + kept {
            co.stack[start + kept..stale].fill(Value::Nil);
        }
        co.stack.truncate(end);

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

    fn run(&mut self, boundary: CoRef, depth: usize) -> Result<(), Error> {
        loop {
            if self.current == boundary && self.active().frames.len() == depth {
                return Ok(());
            }
            let result = if self.active().frames.is_empty() {
                self.safe_point();
                let len = self.active().stack.len();
                self.complete_resume(0, len, 0)
            } else if self.frame_kind() == FrameKind::Lua {
                self.run_lua_frame()
            } else {
                self.safe_point();
                self.invoke_native(boundary)
            };
            if let Err(mut error) = result {
                loop {
                    if self.current == boundary && self.active().frames.len() == depth {
                        return Err(error);
                    }
                    if self.active().frames.is_empty() {
                        // A dialect whose pcall finds its coroutine bookkeeping changed under it stops the
                        // program here rather than handing the error back to the resumer
                        // (`Dialect::coroutine_error_halts`). The assertion lives in `pcall`, and every run
                        // has such a boundary at its root: Kahlua's own runner calls a script through
                        // `thread.pcall`, which is what `Lua::call` is, so the error has one to pass.
                        if self.dialect.coroutine_error_halts && error.kind != ErrorKind::Halted {
                            error = Error::of(ErrorKind::Halted, COROUTINE_CHANGED);
                        }
                        if error.kind == ErrorKind::Halted {
                            // Nothing is handed back: the error leaves the coroutine and keeps going, past
                            // every protected call, until it leaves the state.
                            let Some(parent) = self.active().parent else {
                                return Err(error);
                            };
                            self.active_mut().parent = None;
                            self.stack_truncate(0);
                            self.current = parent;
                            continue;
                        }
                        let value = self.coroutine_error(&error);
                        let trace = self.trace_value(&error);
                        let parent = self.active().parent.expect("active coroutine has a resumer");
                        self.active_mut().parent = None;
                        self.stack_truncate(0);
                        self.current = parent;
                        match self.finish_slice(&[Value::Bool(false), value, trace]) {
                            Ok(()) => break,
                            Err(next) => {
                                error = next;
                                continue;
                            }
                        }
                    }
                    let frame = self.frame();
                    if frame.kind == FrameKind::Protected && error.kind != ErrorKind::Halted {
                        let value = self.error_value(&error);
                        let trace = self.trace_value(&error);
                        Self::render_trace_prefix(&mut error);
                        let bytes = error.traceback.len() + error.message.as_ref().map_or(0, String::len);
                        let exception = self
                            .heap
                            .new_userdata_with_size(error, bytes)
                            .and_then(|exception| {
                                self.heap.set_userdata_slots(exception, vec![value])?;
                                Ok(exception)
                            })
                            .map_or(Value::Nil, Value::Userdata);
                        match self.finish_slice(&[Value::Bool(false), value, trace, exception]) {
                            Ok(()) => break,
                            Err(next) => {
                                error = next;
                                continue;
                            }
                        }
                    }
                    self.unwound(&mut error, frame);
                    self.pop_frame();
                    self.stack_truncate(frame.start);
                }
            }
        }
    }

    fn invoke_native(&mut self, boundary: CoRef) -> Result<(), Error> {
        let frame = self.frame();
        let code = self.heap.native(frame.function).code;
        match code {
            NativeCode::Host(_) | NativeCode::Select | NativeCode::UnaryMath { .. } => {
                let mut ctx = Ctx {
                    vm: self,
                    base: frame.base,
                    top: frame.top,
                    function: frame.function,
                };
                let result = match code {
                    NativeCode::Host(function) => function(&mut ctx),
                    NativeCode::Select => crate::stdlib::base::select(&mut ctx),
                    NativeCode::UnaryMath { name, eval } => crate::stdlib::math::unary(&mut ctx, name, eval),
                    _ => unreachable!(),
                }?;
                let count = match result {
                    Ret::Values(count) | Ret::Yield(count) => count,
                };
                let start = self
                    .active()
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
                let fun = self.active().stack.get(frame.base).copied().unwrap_or(Value::Nil);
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
        let target = self.active().stack.get(frame.base).copied().unwrap_or(Value::Nil);
        let co = match target {
            Value::Thread(co) => co,
            Value::Nil => return Err(Error::runtime("missing argument #1to 'resume'")),
            _ => return Err(Error::runtime("argument must be a coroutine")),
        };
        let status = self.co(co).status();
        if status != "suspended" {
            return Err(Error::runtime(format!(
                "Can not resume coroutine that is in status: {status}"
            )));
        }
        let args = self.active().stack[frame.base + 1..frame.top].to_vec();
        let parent = self.current;
        self.active_mut().frames.last_mut().unwrap().kind = FrameKind::Resume;
        self.current = co;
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
            let start = self.active().stack.len();
            match self.stack_resize(start + args.len()) {
                Ok(()) => {
                    self.active_mut().suspended = None;
                    self.active_mut().stack[start..].copy_from_slice(&args);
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
                self.current = parent;
                self.active_mut().frames.last_mut().unwrap().kind = FrameKind::Native;
                Err(error)
            }
        }
    }

    fn complete_resume(&mut self, start: usize, count: usize, keep: usize) -> Result<(), Error> {
        let mut values = Vec::with_capacity(count + 1);
        values.push(Value::Bool(true));
        values.extend_from_slice(&self.active().stack[start..start + count]);
        let parent = self.active().parent.expect("active coroutine has a resumer");
        self.active_mut().parent = None;
        self.stack_truncate(keep);
        self.current = parent;
        self.finish_slice(&values)
    }

    fn finish_slice(&mut self, values: &[Value]) -> Result<(), Error> {
        let frame = self.pop_frame();
        let start = frame.start;
        let end = start + values.len();
        self.stack_resize(end)?;
        self.active_mut().stack[start..end].copy_from_slice(values);
        self.deliver(frame.return_to, start, values.len(), start)
    }

    fn finish(&mut self, mut start: usize, mut count: usize) -> Result<(), Error> {
        loop {
            let frame = self.pop_frame();
            match frame.return_to {
                ReturnTo::Tail => continue,
                ReturnTo::Protected => {
                    let dest = self.frame().base;
                    self.active_mut().stack.copy_within(start..start + count, dest + 1);
                    self.active_mut().stack[dest] = Value::Bool(true);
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
            if count == 0 {
                Value::Nil
            } else {
                vm.active().stack[start]
            }
        };
        match to {
            ReturnTo::Boundary => {
                self.active_mut().stack.copy_within(start..start + count, clear_from);
                self.stack_truncate(clear_from + count);
            }
            ReturnTo::Tail => self.finish(start, count)?,
            ReturnTo::Protected => {
                let dest = self.frame().base;
                self.active_mut().stack.copy_within(start..start + count, dest + 1);
                self.active_mut().stack[dest] = Value::Bool(true);
                self.finish(dest, count + 1)?;
            }
            ReturnTo::Registers { dest, count: wanted } => {
                self.store_results(dest, wanted, start, count)?;
            }
            // Each of these reads the result before it moves the stack from under it: `clear_from`
            // is at or below `start`, and the results go down to `base + 3`.
            ReturnTo::One(dest) => {
                let first = first(self);
                self.stack_truncate(clear_from);
                self.set(dest, first);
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
                self.store_results(base + 3, Some(wanted), start, count)?;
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
                self.concat(dest, left, next, result)?;
            }
        }
        Ok(())
    }

    fn store_results(&mut self, dest: usize, wanted: Option<usize>, start: usize, count: usize) -> Result<(), Error> {
        // Every Lua call returns through here, so it reads the coroutine twice and no more: once for
        // the frame it is returning into and its stack's length, once to write the results. Growing
        // and dropping the stack are written out here rather than left to `stack_resize`, which
        // would be another two readings for a frame whose numbers are already in hand.
        let (base, registers, slack, old_len) = {
            let co = self.active();
            let frame = co.frames.last().expect("a call returns into a frame");
            (frame.base, frame.registers, frame.slack, co.stack.len())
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
        let copied = count.min(n);
        let co = self.active_mut();
        // The results may lie above where they are going, so make room before moving them.
        if len > old_len {
            co.stack.resize(len, Value::Nil);
        }
        co.stack.copy_within(start..start + copied, dest);
        // Resizing already nilled everything past the old length.
        let stale = len.min(old_len);
        if stale > dest + copied {
            co.stack[dest + copied..stale].fill(Value::Nil);
        }
        co.stack.truncate(len);
        co.frames.last_mut().unwrap().top = if wanted.is_some() { fixed } else { end };
        Ok(())
    }

    pub(crate) fn error_value(&mut self, error: &Error) -> Value {
        match &error.message {
            Some(message) => self.heap.intern(message).map_or(self.oom, Value::Str),
            None => error.value,
        }
    }

    fn coroutine_error(&mut self, error: &Error) -> Value {
        if error.message.is_some() || matches!(error.value, Value::Str(_)) {
            return self.error_value(error);
        }
        let message = self.heap.java_string(error.value, true);
        self.heap.intern(&message).map_or(self.oom, Value::Str)
    }

    /// Records a frame the error is unwinding through: the trace line, and the chunk and line of
    /// the innermost Lua frame, which is the position a host reports.
    fn unwound(&self, error: &mut Error, frame: Frame) {
        // A halt carries no trace: the assertion that raises it fires in `pcall` once the call has
        // returned, where the coroutine's own trace has already been cleared.
        if error.kind == ErrorKind::Halted {
            return;
        }
        self.append_trace(&mut error.traceback, frame);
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
        let Some(prefix) = &error.trace_prefix else {
            return self.heap.intern(&error.traceback).map_or(self.empty, Value::Str);
        };
        // The prefix comes from Lua, so charge the buffer before building it. Rendering a trace must
        // not fail, so a limit reached here gives the empty trace Kahlua gives for a missing one.
        let bytes = (prefix.len() + error.traceback.len()) * size_of::<u16>();
        if self.heap.charge(bytes).is_err() {
            return self.empty;
        }
        let units: Vec<_> = prefix.iter().copied().chain(error.traceback.encode_utf16()).collect();
        let value = self.heap.intern_units(&units).map_or(self.empty, Value::Str);
        self.heap.release(bytes);
        value
    }

    /// Renders the prefix into the trace, as Kahlua's `Coroutine.stackTrace` already holds it.
    fn render_trace_prefix(error: &mut Error) {
        if let Some(prefix) = error.trace_prefix.take() {
            let text: String = char::decode_utf16(prefix.iter().copied())
                .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect();
            error.traceback.insert_str(0, &text);
        }
    }

    pub(super) fn advance(&mut self, offset: isize) {
        let frame = self.active_mut().frames.last_mut().unwrap();
        frame.pc = frame.pc.wrapping_add_signed(offset);
    }

    pub(super) fn get(&self, index: usize) -> Value {
        self.active().stack[index]
    }

    pub(super) fn set(&mut self, index: usize, value: Value) {
        self.active_mut().stack[index] = value;
    }

    /// The executing coroutine's value stack. One arena access serves a whole instruction.
    #[inline]
    fn registers(&mut self) -> &mut Vec<Value> {
        &mut self.heap.coroutines.get_mut(self.current.into()).stack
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

    /// Runs one Lua frame until it calls, returns, yields or fails.
    fn run_lua_frame(&mut self) -> Result<(), Error> {
        let mut window = self.load_window();
        let result = self.execute(&mut window);
        // An operation that changed frames stored the counter itself; otherwise the frame is still
        // the window's, and a trace built from here needs the instruction that failed.
        if result.is_err() && self.current == window.co && self.active().frames.len() == window.frames {
            self.store_pc(&window);
        }
        result
    }

    /// A single-result numeric call or select can write directly into the caller. Keep the
    /// ordinary frame whenever a limit, an open capture, or a collection could observe it.
    fn intrinsic(&mut self, dest: usize, nargs: usize, function: FnRef) -> Option<usize> {
        let co = self.active();
        let caller = co.frames.last()?;
        let fixed = caller.base + caller.registers;
        if self.heap.limit.is_some()
            || co.frames.len() >= self.max_frames
            || self.heap.allocated >= self.heap.threshold
            || co.stack.len() < fixed
            || fixed + caller.slack > self.max_stack
            || co.open.last().is_some_and(|&(index, _)| index >= dest)
        {
            return None;
        }
        let args = co.stack.get(dest + 1..dest + 1 + nargs)?;
        let (value, steps) = if function.is_native() {
            let (value, pushed) = match (self.heap.native(function).code, args.first()?) {
                (NativeCode::UnaryMath { eval, .. }, Value::Number(x)) => (Value::Number(eval(*x)), 1),
                (NativeCode::Select, Value::Number(x)) => {
                    let count = crate::stdlib::base::select_suffix(*x, nargs);
                    let value = args.get(nargs - count).copied().unwrap_or(Value::Nil);
                    (value, 0)
                }
                (NativeCode::Select, Value::Str(s)) if self.heap.string(*s).units().next() == Some(u16::from(b'#')) => {
                    (Value::Number((nargs - 1) as f64), 1)
                }
                _ => return None,
            };
            if dest + nargs + pushed + caller.slack + 1 > self.max_stack {
                return None;
            }
            (value, 0)
        } else {
            let closure = self.heap.closure(function);
            let proto = self.heap.protos.get(closure.proto.into());
            // Leave room for both the Lua frame (including its arguments below localBase)
            // and a nested select, regardless of which compiled branch is taken.
            if proto.numeric_plans.is_empty()
                || self.instruction_limit.is_some()
                || co.frames.len() + 2 > self.max_frames
                || dest + nargs + caller.slack + super::numeric::MAX_REGISTERS + 2 > self.max_stack
            {
                return None;
            }
            proto.numeric_result(args, self, closure)?
        };
        self.remaining = self.remaining.saturating_sub(steps as u64);
        let co = self.heap.coroutines.get_mut(self.current.into());
        self.heap.bytes -= (co.stack.len() - fixed) * size_of::<Value>();
        co.stack.truncate(fixed);
        co.stack[dest] = value;
        co.stack[dest + 1..].fill(Value::Nil);
        co.frames.last_mut().unwrap().top = fixed;
        Some(fixed)
    }

    /// Runs instructions of one Lua frame until the frame changes or fails.
    ///
    /// The register base and program counter stay in `window`, with the prototype and register
    /// stack borrowed across consecutive operations that can use them directly. Every operation that pushes or pops a frame
    /// writes the counter back first; the error path writes it back once, in `run_lua_frame`.
    fn execute(&mut self, window: &mut Window) -> Result<(), Error> {
        macro_rules! rk {
            ($stack:expr, $constants:expr, $operand:expr) => {{
                let operand = $operand;
                if is_k(operand) {
                    $constants[index_k(operand) as usize]
                } else {
                    $stack[window.base + operand as usize]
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

        'dispatch: loop {
            self.safe_point();
            let proto = self.heap.protos.get(window.proto.into());
            let constants = &proto.constants;
            let stack = &mut self.heap.coroutines.get_mut(window.co.into()).stack;
            // These operations cannot allocate or change frames. Borrow their registers and
            // bytecode once per sequence. Stress collection still runs before each instruction.
            let i = loop {
                self.remaining = self.remaining.saturating_sub(1);
                let Some(&i) = proto.code.get(window.pc) else {
                    return Err(Error::runtime("invalid bytecode program counter"));
                };
                window.pc += 1;
                let opcode = op(i);
                let ra = window.base + a(i) as usize;
                match opcode {
                    OP_MOVE => stack[ra] = stack[rb!(i)],
                    OP_LOADK => stack[ra] = constants[bx(i) as usize],
                    OP_LOADBOOL => {
                        stack[ra] = Value::Bool(b(i) != 0);
                        window.pc += usize::from(c(i) != 0);
                    }
                    OP_LOADNIL => stack[ra..=rb!(i)].fill(Value::Nil),
                    OP_NOT => stack[ra] = Value::Bool(!stack[rb!(i)].truthy()),
                    OP_TEST => window.pc += usize::from(stack[ra].truthy() == (c(i) == 0)),
                    OP_TESTSET => {
                        let value = stack[rb!(i)];
                        if value.truthy() != (c(i) == 0) {
                            stack[ra] = value;
                        } else {
                            window.pc += 1;
                        }
                    }
                    OP_UNM => {
                        let Some(Value::Number(n)) = stack.get(rb!(i)) else {
                            break i;
                        };
                        stack[ra] = Value::Number(self.dialect.negate(*n));
                    }
                    OP_LEN => {
                        let len = match stack[rb!(i)] {
                            Value::Table(t) => self.heap.tables.get(t.into()).len(),
                            Value::Str(s) => self.heap.strings.get(s.into()).len(),
                            _ => break i,
                        };
                        stack[ra] = Value::Number(len as f64);
                    }
                    OP_ADD..=OP_POW => match (rk!(stack, constants, b(i)), rk!(stack, constants, c(i))) {
                        (Value::Number(x), Value::Number(y)) => {
                            stack[ra] = Value::Number(Self::raw_arithmetic(opcode, x, y))
                        }
                        _ => break i,
                    },
                    OP_GETGLOBAL | OP_GETTABLE | OP_SELF => {
                        let (object, key) = if opcode == OP_GETGLOBAL {
                            (Value::Table(window.env), constants[bx(i) as usize])
                        } else {
                            (stack[rb!(i)], rk!(stack, constants, c(i)))
                        };
                        let Value::Table(table) = object else { break i };
                        let table = self.heap.tables.get(table.into());
                        let value = match key {
                            Value::Str(field) => table.field(field, &mut self.field_slots[field.index as usize % 1024]),
                            _ => table.rawget(key),
                        };
                        if value.is_nil() && table.metatable().is_some() {
                            break i;
                        }
                        if opcode == OP_SELF {
                            stack[ra + 1] = object;
                        }
                        stack[ra] = value;
                    }
                    OP_SETTABLE => {
                        let Value::Table(table) = stack[ra] else { break i };
                        let key = rk!(stack, constants, b(i));
                        let value = rk!(stack, constants, c(i));
                        if value.is_nil() {
                            break i;
                        }
                        let at = match key {
                            Value::Str(s) => self.field_slots[s.index as usize % 1024],
                            Value::Number(n) if n >= 1.0 => (n as usize) - 1,
                            _ => break i,
                        };
                        if !self.heap.tables.get_mut(table.into()).replace_at(at, key, value) {
                            break i;
                        }
                    }
                    OP_GETUPVAL => {
                        let closure = self.heap.closures.get(window.function.arena_handle());
                        let reference = closure.upvalues[b(i) as usize];
                        stack[ra] = match *self.heap.upvalues.get(reference.into()) {
                            UpValue::Closed(value) => value,
                            UpValue::Open(co, index) if co == window.co => stack[index],
                            UpValue::Open(..) => break i,
                        };
                    }
                    OP_EQ | OP_LT | OP_LE => match (rk!(stack, constants, b(i)), rk!(stack, constants, c(i))) {
                        (Value::Number(x), Value::Number(y)) => {
                            let yes = Self::compare_numbers(opcode, x, y);
                            window.pc += usize::from(yes == (a(i) == 0));
                        }
                        (Value::Nil, other) | (other, Value::Nil) if opcode == OP_EQ => {
                            window.pc += usize::from(other.is_nil() == (a(i) == 0));
                        }
                        (Value::Str(x), Value::Str(y)) if opcode == OP_EQ => {
                            window.pc += usize::from((x == y) == (a(i) == 0));
                        }
                        _ => break i,
                    },
                    OP_FORPREP | OP_FORLOOP => {
                        // One access for the loop's three control slots: the hottest instruction of any
                        // counted loop reads the counter, the limit and the step together.
                        let (iter, end, step) = (stack[ra], stack[ra + 1], stack[ra + 2]);
                        let Value::Number(iter) = iter else {
                            return Err(self.for_number_error(iter));
                        };
                        let Value::Number(step) = step else {
                            return Err(self.for_number_error(step));
                        };
                        let mut jump = true;
                        if opcode == OP_FORPREP {
                            stack[ra] = Value::Number(iter - step);
                        } else {
                            let Value::Number(end) = end else {
                                return Err(self.for_number_error(end));
                            };
                            let iter = iter + step;
                            jump = if step > 0.0 { iter <= end } else { iter >= end };
                            stack[ra] = Value::Number(iter);
                            if jump {
                                stack[ra + 3] = Value::Number(iter);
                            } else {
                                stack[ra..].fill(Value::Nil);
                            }
                        }
                        if jump {
                            let offset = sbx(i);
                            if offset < 0 {
                                checkpoint(&self.interrupt, self.instruction_limit, self.remaining)?;
                            }
                            window.pc = window.pc.wrapping_add_signed(offset as isize);
                        }
                    }
                    OP_JMP => {
                        let offset = sbx(i);
                        if offset < 0 {
                            checkpoint(&self.interrupt, self.instruction_limit, self.remaining)?;
                        }
                        window.pc = window.pc.wrapping_add_signed(offset as isize);
                    }
                    _ => break i,
                }
                if self.stress {
                    continue 'dispatch;
                }
            };
            let opcode = op(i);
            let ra = window.base + a(i) as usize;
            match opcode {
                OP_GETUPVAL | OP_SETUPVAL => {
                    let reference = self.heap.closure(window.function).upvalues[b(i) as usize];
                    let upvalue = *self.heap.upvalues.get(reference.into());
                    if opcode == OP_GETUPVAL {
                        let value = match upvalue {
                            UpValue::Open(co, index) => self.co(co).stack[index],
                            UpValue::Closed(value) => value,
                        };
                        self.registers()[ra] = value;
                    } else {
                        let value = self.get(ra);
                        match upvalue {
                            UpValue::Open(co, index) => self.heap.coroutines.get_mut(co.into()).stack[index] = value,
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
                        (stack[rb!(i)], rk!(stack, constants, c(i)))
                    };
                    if opcode == OP_SELF {
                        self.registers()[ra + 1] = object;
                    }
                    match self.find_index(object, key)? {
                        Lookup::Value(value) => self.registers()[ra] = value,
                        Lookup::Call(fun) => {
                            self.store_pc(window);
                            self.meta_call(fun, [object, key, Value::Nil], ReturnTo::One(ra))?;
                            return Ok(());
                        }
                    }
                }
                OP_SETGLOBAL | OP_SETTABLE => {
                    let (object, key, value) = if opcode == OP_SETGLOBAL {
                        let value = stack[ra];
                        (Value::Table(window.env), constants[bx(i) as usize], value)
                    } else {
                        (stack[ra], rk!(stack, constants, b(i)), rk!(stack, constants, c(i)))
                    };
                    if let Some(fun) = self.find_newindex(object, key, value)? {
                        self.store_pc(window);
                        self.meta_call(fun, [object, key, value], ReturnTo::Discard)?;
                        return Ok(());
                    }
                }
                OP_NEWTABLE => {
                    let table = self.heap.new_table()?;
                    self.registers()[ra] = Value::Table(table);
                }
                OP_ADD..=OP_POW => {
                    let (lhs, rhs) = (rk!(stack, constants, b(i)), rk!(stack, constants, c(i)));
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
                    let value = self.active().stack.get(rb!(i)).copied().unwrap_or(Value::Nil);
                    if let Some(number) = self.raw_number(value) {
                        self.registers()[ra] = Value::Number(self.dialect.negate(number));
                    } else {
                        self.store_pc(window);
                        let fun = self.meta(value, Name::Unm);
                        self.meta_call(fun, [value, Value::Nil, Value::Nil], ReturnTo::One(ra))?;
                        return Ok(());
                    }
                }
                OP_LEN => {
                    let value = self.get(rb!(i));
                    let fun = self.meta(value, Name::Len);
                    if fun.is_nil() {
                        return Err(Error::runtime("__len not defined for operand"));
                    }
                    self.store_pc(window);
                    self.meta_call(fun, [value, Value::Nil, Value::Nil], ReturnTo::One(ra))?;
                    return Ok(());
                }
                OP_CONCAT => {
                    let (rb, rc) = (rb!(i), rc!(i));
                    self.store_pc(window);
                    if self.concat(ra, rb, rc, self.get(rc))? == Flow::Frame {
                        return Ok(());
                    }
                }
                OP_EQ | OP_LT | OP_LE => {
                    let (lhs, rhs) = (rk!(stack, constants, b(i)), rk!(stack, constants, c(i)));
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
                    if opcode == OP_CALL && c(i) == 2 {
                        if let Value::Function(function) = self.get(ra) {
                            self.checkpoint()?;
                            if let Some(top) = self.intrinsic(ra, nargs, function) {
                                window.top = top;
                                continue;
                            }
                        }
                    }
                    let to = if opcode == OP_TAILCALL {
                        ReturnTo::Tail
                    } else {
                        ReturnTo::Registers {
                            dest: ra,
                            count: (c(i) as usize).checked_sub(1),
                        }
                    };
                    self.store_pc(window);
                    self.start_call(self.get(ra), Args::Stack(ra + 1, nargs), to, CallStyle::Bytecode)?;
                    return Ok(());
                }
                OP_RETURN => {
                    let count = if b(i) == 0 {
                        window.top.saturating_sub(ra)
                    } else {
                        b(i) as usize - 1
                    };
                    self.store_pc(window);
                    self.finish(ra, count)?;
                    return Ok(());
                }
                OP_TFORLOOP => {
                    self.store_pc(window);
                    self.start_call(
                        self.get(ra),
                        Args::Stack(ra + 1, 2),
                        ReturnTo::GenericFor {
                            base: ra,
                            count: c(i) as usize,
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
                        let Some(&block) = self.heap.protos.get(window.proto.into()).code.get(window.pc) else {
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
                        let Some(&binding) = self.heap.protos.get(window.proto.into()).code.get(window.pc) else {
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
                    self.registers()[ra] = Value::Function(closure);
                }
                OP_VARARG => {
                    let available = window.base - window.start;
                    let variable = b(i) == 0;
                    let count = if variable { available } else { b(i) as usize - 1 };
                    let end = ra + count;
                    if end > self.active().stack.len() {
                        self.stack_resize(end)?;
                    }
                    let start = window.start;
                    let copied = count.min(available);
                    let co = self.active_mut();
                    co.stack.copy_within(start..start + copied, ra);
                    co.stack[ra + copied..end].fill(Value::Nil);
                    if variable {
                        co.frames.last_mut().unwrap().top = end;
                        window.top = end;
                    }
                }
                _ => return Err(Error::runtime("invalid bytecode opcode")),
            }
        }
    }

    /// What `OP_FORPREP` and `OP_FORLOOP` raise for a loop value that is not a number: `KahluaUtil.fromDouble`
    /// casts it to `Double` and reads it, so a nil is a null dereference and anything else a failed cast.
    fn for_number_error(&self, value: Value) -> Error {
        if value.is_nil() {
            crate::java::from_double_null()
        } else {
            self.cast_error(value, crate::java::class::DOUBLE)
        }
    }

    pub(crate) fn finalize_error(&mut self, error: &mut Error) {
        Self::render_trace_prefix(error);
        error.value = self.error_value(error);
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
