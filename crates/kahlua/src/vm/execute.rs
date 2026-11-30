use std::{mem::size_of, sync::atomic::Ordering};

use kahlua_compiler::opcode::*;

use super::{
    Ctx, Frame, FrameKind, MAX_FRAMES, MAX_NATIVE_DEPTH, MAX_STACK, NativeCode, Ret, ReturnTo, UpValue, Vm, meta::Name,
};
use crate::{CoRef, Error, ErrorKind, FnRef, Value, heap::OUT_OF_MEMORY, value::ProtoRef};

#[derive(Clone, Copy)]
pub(super) enum Args<'a> {
    Slice(&'a [Value]),
    Stack(usize, usize),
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

impl Vm {
    pub(crate) fn call(&mut self, fun: Value, args: &[Value]) -> Result<Vec<Value>, Error> {
        self.remaining = self.instruction_limit.unwrap_or(u64::MAX);
        self.call_boundary(fun, args)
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
        if self.interrupt.load(Ordering::Relaxed) {
            return Err(Error::of(ErrorKind::Interrupt, "interrupted"));
        }
        if self.instruction_limit.is_some() && self.remaining == 0 {
            return Err(Error::of(ErrorKind::InstructionLimit, "instruction limit exceeded"));
        }
        Ok(())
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
                        self.java_string(fun, false)
                    )));
                }
                meta => {
                    return Err(Error::runtime(format!(
                        "Tried to call a non-function: {}",
                        self.java_string(meta, false)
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
        let replacing = matches!(to, ReturnTo::Tail) && !function.is_native();
        let previous = replacing.then(|| self.frame());
        let reuse = match to {
            ReturnTo::Registers { dest, .. } => Some(dest),
            ReturnTo::GenericFor { base, .. } => Some(base + 3),
            _ => None,
        };
        let start = if let Some(previous) = previous {
            previous.start
        } else if let Some(base) =
            reuse.filter(|&base| self.active().open.last().is_none_or(|&(index, _)| index < base))
        {
            base
        } else {
            self.active().stack.len()
        };
        let (kind, params, registers, extras) = if function.is_native() {
            (FrameKind::Native, nargs, nargs, 0)
        } else {
            let proto = self.heap.protos.get(self.heap.closure(function).proto.into());
            let extras = if proto.vararg {
                nargs.saturating_sub(proto.params)
            } else {
                0
            };
            (FrameKind::Lua, proto.params, proto.registers, extras)
        };
        let base = start + extras;
        let end = base + registers;
        if end > MAX_STACK || (!replacing && self.active().frames.len() >= MAX_FRAMES) {
            return Err(Error::of(ErrorKind::StackOverflow, "Stack overflow"));
        }

        let old_len = self.active().stack.len();
        let growth = end.saturating_sub(old_len);
        self.heap
            .charge(growth * size_of::<Value>() + if replacing { 0 } else { size_of::<Frame>() })?;
        if matches!(to, ReturnTo::Tail) {
            self.close_upvalues(self.frame().base);
        }
        if let Some(previous) = previous {
            to = previous.return_to;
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
        co.stack[start + kept..end].fill(Value::Nil);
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
            kind,
            can_yield,
            return_to: to,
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
            self.safe_point();
            let result = if self.active().frames.is_empty() {
                let len = self.active().stack.len();
                self.complete_resume(0, len, 0)
            } else if self.frame().kind == FrameKind::Lua {
                self.remaining = self.remaining.saturating_sub(1);
                self.step()
            } else {
                self.invoke_native(boundary)
            };
            if let Err(mut error) = result {
                loop {
                    if self.current == boundary && self.active().frames.len() == depth {
                        return Err(error);
                    }
                    if self.active().frames.is_empty() {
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
                    if frame.kind == FrameKind::Protected {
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
        match self.heap.native(frame.function).code {
            NativeCode::Host(function) => {
                let result = function(&mut Ctx { vm: self, frame })?;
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
        let first = if count == 0 {
            Value::Nil
        } else {
            self.active().stack[start]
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
            ReturnTo::One(dest) => {
                self.stack_truncate(clear_from);
                self.set(dest, first);
            }
            ReturnTo::Discard => self.stack_truncate(clear_from),
            ReturnTo::Compare { invert, skip_if } => {
                self.stack_truncate(clear_from);
                if (first.truthy() ^ invert) == skip_if {
                    self.advance(1);
                }
            }
            ReturnTo::GenericFor { base, count: wanted } => {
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
                self.stack_truncate(clear_from);
                self.concat(dest, left, next, first)?;
            }
        }
        Ok(())
    }

    fn store_results(&mut self, dest: usize, wanted: Option<usize>, start: usize, count: usize) -> Result<(), Error> {
        let frame = self.frame();
        let proto = self.heap.protos.get(self.heap.closure(frame.function).proto.into());
        let fixed = frame.base + proto.registers;
        let n = wanted.unwrap_or(count);
        let end = dest + n;
        if fixed.max(end) > self.active().stack.len() {
            self.stack_resize(fixed.max(end))?;
        }
        let copied = count.min(n);
        let co = self.active_mut();
        co.stack.copy_within(start..start + copied, dest);
        co.stack[dest + copied..fixed.max(end)].fill(Value::Nil);
        co.frames.last_mut().unwrap().top = if wanted.is_some() { fixed } else { end };
        self.stack_truncate(fixed.max(end));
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
        let message = self.java_string(error.value, true);
        self.heap.intern(&message).map_or(self.oom, Value::Str)
    }

    /// Records a frame the error is unwinding through: the trace line, and the chunk and line of
    /// the innermost Lua frame, which is the position a host reports.
    fn unwound(&self, error: &mut Error, frame: Frame) {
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

    fn jump(&mut self, offset: i32) -> Result<(), Error> {
        if offset < 0 {
            self.checkpoint()?;
        }
        self.advance(offset as isize);
        Ok(())
    }

    fn fetch(&mut self, proto: ProtoRef) -> Result<u32, Error> {
        let frame = self.frame();
        let instruction = self
            .heap
            .protos
            .get(proto.into())
            .code
            .get(frame.pc)
            .copied()
            .ok_or_else(|| Error::runtime("invalid bytecode program counter"))?;
        self.advance(1);
        Ok(instruction)
    }

    pub(super) fn get(&self, index: usize) -> Value {
        self.active().stack[index]
    }

    pub(super) fn set(&mut self, index: usize, value: Value) {
        self.active_mut().stack[index] = value;
    }

    #[inline]
    fn rk(&self, frame: Frame, proto: ProtoRef, operand: u32) -> Value {
        if is_k(operand) {
            self.heap.protos.get(proto.into()).constants[index_k(operand) as usize]
        } else {
            self.get(frame.base + operand as usize)
        }
    }

    fn step(&mut self) -> Result<(), Error> {
        let frame = self.frame();
        let closure = self.heap.closure(frame.function);
        let (proto, env) = (closure.proto, closure.env);
        let i = self.fetch(proto)?;
        let opcode = op(i);
        let ra = frame.base + a(i) as usize;
        let rb = frame.base + b(i) as usize;
        let rc = frame.base + c(i) as usize;
        let rk = |vm: &Self, operand| vm.rk(frame, proto, operand);
        let constant = |vm: &Self| vm.heap.protos.get(proto.into()).constants[bx(i) as usize];
        let one = ReturnTo::One(ra);
        match opcode {
            OP_MOVE => self.set(ra, self.get(rb)),
            OP_LOADK => self.set(ra, constant(self)),
            OP_LOADBOOL => {
                self.set(ra, Value::Bool(b(i) != 0));
                self.advance(c(i).min(1) as isize);
            }
            OP_LOADNIL => self.active_mut().stack[ra..=rb].fill(Value::Nil),
            OP_GETUPVAL | OP_SETUPVAL => {
                let reference = self.heap.closure(frame.function).upvalues[b(i) as usize];
                let upvalue = *self.heap.upvalues.get(reference.into());
                if opcode == OP_GETUPVAL {
                    let value = match upvalue {
                        UpValue::Open(co, index) => self.co(co).stack[index],
                        UpValue::Closed(value) => value,
                    };
                    self.set(ra, value);
                } else {
                    let value = self.get(ra);
                    match upvalue {
                        UpValue::Open(co, index) => self.heap.coroutines.get_mut(co.into()).stack[index] = value,
                        UpValue::Closed(_) => *self.heap.upvalues.get_mut(reference.into()) = UpValue::Closed(value),
                    }
                }
            }
            OP_GETGLOBAL => self.get_index(Value::Table(env), constant(self), ra)?,
            OP_GETTABLE => self.get_index(self.get(rb), rk(self, c(i)), ra)?,
            OP_SETGLOBAL => self.set_index(Value::Table(env), constant(self), self.get(ra))?,
            OP_SETTABLE => self.set_index(self.get(ra), rk(self, b(i)), rk(self, c(i)))?,
            OP_NEWTABLE => {
                let table = self.heap.new_table()?;
                self.set(ra, Value::Table(table));
            }
            OP_SELF => {
                let object = self.get(rb);
                let key = rk(self, c(i));
                self.set(ra + 1, object);
                self.get_index(object, key, ra)?;
            }
            OP_ADD..=OP_POW => self.arithmetic(opcode, rk(self, b(i)), rk(self, c(i)), ra)?,
            OP_UNM => {
                let value = self.get(rb);
                if let Some(n) = self.raw_number(value) {
                    self.set(ra, Value::Number(-n));
                } else {
                    self.meta_call(self.meta(value, Name::Unm), [value, Value::Nil, Value::Nil], one)?;
                }
            }
            OP_NOT => self.set(ra, Value::Bool(!self.get(rb).truthy())),
            OP_LEN => {
                let value = self.get(rb);
                match value {
                    Value::Table(table) => self.set(ra, Value::Number(self.heap.table(table).len() as f64)),
                    Value::Str(string) => self.set(ra, Value::Number(self.heap.string(string).len() as f64)),
                    _ => {
                        let fun = self.meta(value, Name::Len);
                        if fun.is_nil() {
                            return Err(Error::runtime("__len not defined for operand"));
                        }
                        self.meta_call(fun, [value, Value::Nil, Value::Nil], one)?;
                    }
                }
            }
            OP_CONCAT => self.concat(ra, rb, rc, self.get(rc))?,
            OP_JMP => self.jump(sbx(i))?,
            OP_EQ | OP_LT | OP_LE => self.compare(opcode, rk(self, b(i)), rk(self, c(i)), a(i) == 0)?,
            OP_TEST => {
                if self.get(ra).truthy() == (c(i) == 0) {
                    self.advance(1);
                }
            }
            OP_TESTSET => {
                let value = self.get(rb);
                if value.truthy() != (c(i) == 0) {
                    self.set(ra, value);
                } else {
                    self.advance(1);
                }
            }
            OP_CALL | OP_TAILCALL => {
                let nargs = if b(i) == 0 {
                    frame.top.saturating_sub(ra + 1)
                } else {
                    b(i) as usize - 1
                };
                let to = if opcode == OP_TAILCALL {
                    ReturnTo::Tail
                } else {
                    ReturnTo::Registers {
                        dest: ra,
                        count: (c(i) as usize).checked_sub(1),
                    }
                };
                self.start_call(self.get(ra), Args::Stack(ra + 1, nargs), to, CallStyle::Bytecode)?;
            }
            OP_RETURN => {
                let count = if b(i) == 0 {
                    frame.top.saturating_sub(ra)
                } else {
                    b(i) as usize - 1
                };
                self.finish(ra, count)?;
            }
            OP_FORPREP | OP_FORLOOP => {
                let Value::Number(iter) = self.get(ra) else {
                    return Err(self.for_number_error(self.get(ra)));
                };
                let Value::Number(step) = self.get(ra + 2) else {
                    return Err(self.for_number_error(self.get(ra + 2)));
                };
                if opcode == OP_FORPREP {
                    self.set(ra, Value::Number(iter - step));
                    self.jump(sbx(i))?;
                } else {
                    let Value::Number(end) = self.get(ra + 1) else {
                        return Err(self.for_number_error(self.get(ra + 1)));
                    };
                    let iter = iter + step;
                    self.set(ra, Value::Number(iter));
                    if if step > 0.0 { iter <= end } else { iter >= end } {
                        self.set(ra + 3, Value::Number(iter));
                        self.jump(sbx(i))?;
                    } else {
                        self.active_mut().stack[ra..].fill(Value::Nil);
                    }
                }
            }
            OP_TFORLOOP => self.start_call(
                self.get(ra),
                Args::Stack(ra + 1, 2),
                ReturnTo::GenericFor {
                    base: ra,
                    count: c(i) as usize,
                },
                CallStyle::Direct,
            )?,
            OP_SETLIST => {
                let count = if b(i) == 0 {
                    frame.top.saturating_sub(ra + 1)
                } else {
                    b(i) as usize
                };
                let block = if c(i) == 0 { self.fetch(proto)? } else { c(i) };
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
                let child = self.heap.protos.get(proto.into()).children[bx(i) as usize];
                let count = self.heap.protos.get(child.into()).upvalues;
                let mut upvalues = Vec::with_capacity(count);
                for _ in 0..count {
                    let binding = self.fetch(proto)?;
                    let operand = b(binding) as usize;
                    upvalues.push(if op(binding) == OP_MOVE {
                        self.capture(frame.base + operand)?
                    } else {
                        self.heap.closure(frame.function).upvalues[operand]
                    });
                }
                let closure = self.allocate_closure(child, env, upvalues.into_boxed_slice())?;
                self.set(ra, Value::Function(closure));
            }
            OP_VARARG => {
                let available = frame.base - frame.start;
                let variable = b(i) == 0;
                let count = if variable { available } else { b(i) as usize - 1 };
                let end = ra + count;
                if end > self.active().stack.len() {
                    self.stack_resize(end)?;
                }
                let co = self.active_mut();
                let copied = count.min(available);
                co.stack.copy_within(frame.start..frame.start + copied, ra);
                co.stack[ra + copied..end].fill(Value::Nil);
                if variable {
                    co.frames.last_mut().unwrap().top = end;
                }
            }
            _ => return Err(Error::runtime("invalid bytecode opcode")),
        }
        Ok(())
    }

    fn for_number_error(&self, value: Value) -> Error {
        self.cast_error(value, "java.lang.Double")
    }

    pub(crate) fn finalize_error(&mut self, error: &mut Error) {
        Self::render_trace_prefix(error);
        error.value = self.error_value(error);
        if error.message.is_none() {
            if let Value::Str(string) = error.value {
                error.message = Some(self.heap.string(string).to_utf8_lossy());
            }
        } else if error.value == self.oom {
            error.message = Some(OUT_OF_MEMORY.to_owned());
        }
    }
}
