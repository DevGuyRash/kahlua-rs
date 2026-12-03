//! Each instruction dispatches directly to its successor. A bounded batch keeps
//! stack use independent of the program even on compilers without tail calls.
mod table_reads;
#[cfg(all(
    feature = "native-templates",
    target_arch = "x86_64",
    target_os = "linux",
    target_pointer_width = "64",
    not(miri)
))]
pub(super) mod templates;
use table_reads::TableReads;

use super::{
    Frame, FrameKind, LuaClosure, ReturnTo, UpValue, Vm, Window,
    decode::{Instruction, Program},
    execute::checkpoint,
    registers::{ActiveRegisters, BANK_SIZE, Bank},
};
use crate::{CoRef, Dialect, Error, FnRef, LuaStr, Table, TableRef, Value, heap::Arena};
use kahlua_compiler::opcode::*;

pub(super) const ADD_RR: u32 = NUM_OPCODES;
pub(super) const SUB_RR: u32 = ADD_RR + 1;
pub(super) const MUL_RR: u32 = ADD_RR + 2;
pub(super) const DIV_RR: u32 = ADD_RR + 3;
pub(super) const FIELD: u32 = ADD_RR + 4;
pub(super) const SLOW: u32 = ADD_RR + 5;
pub(super) const CALL_ONE: u32 = SLOW + 1;
pub(super) const TABLE_NEXT: u32 = CALL_ONE + 1;

pub(super) const CALL_RESULT: u32 = TABLE_NEXT + 1;
pub(super) const TAIL_RESULT: u32 = CALL_RESULT + 1;

pub(super) type Handler = extern "C-unwind" fn(&mut Context<'_>, &mut ActiveRegisters<'_>, &Instruction, u32);

/// A batch may allocate while it stays below the next safe point. The slow
/// instruction owns memory-limit errors and the allocation that triggers GC.
struct BatchBudget<'a> {
    bytes: &'a mut usize,
    allocated: &'a mut usize,
    ceiling: usize,
}

impl BatchBudget<'_> {
    fn charge(&mut self, cost: usize) -> bool {
        let allocated = self.allocated.saturating_add(cost);
        if allocated >= self.ceiling {
            return false;
        }
        let Some(bytes) = self.bytes.checked_add(cost) else {
            return false;
        };
        *self.allocated = allocated;
        *self.bytes = bytes;
        true
    }
}

pub(super) struct Context<'a> {
    code: &'a [Instruction],
    origin: *const Instruction,
    origin_pc: usize,
    left: u32,
    limited: bool,
    live: usize,
    frames: &'a mut Vec<Frame>,
    open: &'a [(usize, crate::value::UpRef)],
    parent: bool,
    max_stack: usize,
    max_frames: usize,
    proto: crate::value::ProtoRef,
    top: usize,
    start: usize,
    end: End,
    constants: &'a [Value],
    #[cfg(all(
        feature = "native-templates",
        target_arch = "x86_64",
        target_os = "linux",
        target_pointer_width = "64",
        not(miri)
    ))]
    literals: *const Value,
    tables: TableReads<'a>,
    budget: BatchBudget<'a>,
    strings: &'a Arena<LuaStr>,
    closures: &'a Arena<LuaClosure>,
    upvalues: &'a mut Arena<UpValue>,
    field_slots: &'a mut [usize; 1024],
    field_epoch: u32,
    field_values: &'a mut [crate::table::CachedField; crate::table::FIELD_CACHE_SIZE],
    env: TableRef,
    function: FnRef,
    co: CoRef,
    base: usize,
    dialect: Dialect,
    /// What an arithmetic result is boxed with (`Dialect::zero_addend`): one addition, with no branch.
    zero: f64,
    bool_metatable: bool,
    userdata: &'a mut Arena<crate::heap::Userdata>,
    natives: &'a mut Arena<super::NativeClosure>,
    protos: &'a Arena<super::LoadedProto>,
    interrupt: &'a std::sync::atomic::AtomicBool,
    direct: bool,
    transfers: bool,
    call_has_fuel: bool,
    stack_room: usize,
    frame_room: usize,
    open_above: Option<usize>,
    extra_steps: u64,
}

#[derive(Clone, Copy)]
enum End {
    More(usize),
    Invalid(usize),
    Interrupted(usize),
    Slow(usize),
    Jump(usize, isize),
    TailResult(usize, u8),
    BadFor(usize, Value),
}

pub(super) fn batch(vm: &mut Vm, window: &mut Window) -> Result<Option<u32>, Error> {
    let proto = vm.heap.protos.get(window.proto.into());
    if let Program::Threaded(code) = &proto.code {
        if let Some(inst) = code.get(window.pc) {
            if let Some(word) = inst.slow_word() {
                vm.remaining = vm.remaining.saturating_sub(1);
                window.pc += 1;
                return Ok(Some(word));
            }
        }
    }
    let coroutine = &vm.running;
    let caller = coroutine.frames.last().unwrap();
    let fixed = caller.base + caller.registers;
    let transfers =
        matches!(proto.code, Program::Threaded(_)) && vm.heap.limit.is_none() && vm.heap.allocated < vm.heap.threshold;
    let direct = transfers
        && vm.instruction_limit.is_none()
        && vm.stack.len() == fixed
        && window.top == fixed
        && fixed + caller.slack <= vm.max_stack;
    let stack_room = vm.max_stack.saturating_sub(window.base + caller.slack);
    let frame_room = vm.max_frames.saturating_sub(window.frames);
    let open_above = coroutine.open.last().and_then(|&(at, _)| at.checked_sub(window.base));
    let live = vm.stack.len() - window.base;
    let mut stack = vm.stack.activate(window.base);
    let mut cx = Context {
        code: match &proto.code {
            Program::Threaded(code) => code,
            Program::Packed(_) => &[],
        },
        origin_pc: 0,
        origin: match &proto.code {
            Program::Threaded(code) => code.as_ptr(),
            Program::Packed(_) => std::ptr::null(),
        },
        limited: vm.instruction_limit.is_some(),
        left: 0,
        live,
        frames: &mut vm.running.frames,
        open: &vm.running.open,
        parent: vm.running.parent.is_some(),
        max_stack: vm.max_stack,
        max_frames: vm.max_frames,
        proto: window.proto,
        top: window.top,
        start: window.start,
        end: End::More(window.pc),
        constants: &proto.constants,
        #[cfg(all(
            feature = "native-templates",
            target_arch = "x86_64",
            target_os = "linux",
            target_pointer_width = "64",
            not(miri)
        ))]
        literals: proto.constants.as_ptr(),
        tables: TableReads::new(&mut vm.heap.tables),
        budget: BatchBudget {
            bytes: &mut vm.heap.bytes,
            allocated: &mut vm.heap.allocated,
            ceiling: if vm.heap.limit.is_none() { vm.heap.threshold } else { 0 },
        },
        strings: &vm.heap.strings,
        closures: &vm.heap.closures,
        upvalues: &mut vm.heap.upvalues,
        field_slots: &mut vm.field_slots,
        field_epoch: vm.heap.field_values.epoch,
        field_values: vm.heap.field_values.entries(),
        env: window.env,
        function: window.function,
        co: window.co,
        base: window.base,
        dialect: vm.dialect,
        zero: vm.dialect.zero_addend(),
        bool_metatable: vm.metatables[crate::ValueType::Boolean as usize].is_some(),
        userdata: &mut vm.heap.userdata,
        natives: &mut vm.heap.natives,
        protos: &vm.heap.protos,
        interrupt: &vm.interrupt,
        direct,
        transfers,
        call_has_fuel: false,
        stack_room,
        frame_room,
        open_above,
        extra_steps: 0,
    };
    let budget = if vm.stress || cx.code.is_empty() { 1 } else { 64 };
    let mut start = window.pc;
    loop {
        let inst = if let Program::Packed(words) = &proto.code {
            let word = words.get(start).copied();
            if let Some(word) = word {
                if matches!(
                    op(word),
                    OP_CALL
                        | OP_TAILCALL
                        | OP_RETURN
                        | OP_TFORLOOP
                        | OP_CLOSURE
                        | OP_CLOSE
                        | OP_CONCAT
                        | OP_SETGLOBAL
                        | OP_SETLIST
                        | OP_VARARG
                ) {
                    vm.remaining = vm.remaining.saturating_sub(1);
                    window.pc = start + 1;
                    return Ok(Some(word));
                }
            }
            word.map(|word| {
                let inst = vm.packed_cache.get(word);
                cx.origin = std::ptr::from_ref(inst);
                cx.origin_pc = start;
                inst
            })
        } else {
            cx.code.get(start)
        };
        let Some(inst) = inst else {
            *window = cx.window(start);
            vm.remaining = vm.remaining.saturating_sub(1);
            return Err(Error::runtime("invalid bytecode program counter"));
        };
        cx.extra_steps = 0;
        // Under an instruction limit every handler in this chain spends only
        // its real bytecode words. A call may cross frames if the whole chain
        // fits before the next limit checkpoint.
        cx.call_has_fuel = !cx.limited || vm.remaining > u64::from(budget);
        (inst.run)(&mut cx, &mut stack, inst, budget);
        let pc = match cx.end {
            End::More(pc)
            | End::Interrupted(pc)
            | End::Invalid(pc)
            | End::Slow(pc)
            | End::Jump(pc, _)
            | End::BadFor(pc, _)
            | End::TailResult(pc, _) => pc,
        };
        vm.remaining = vm
            .remaining
            .saturating_sub(u64::from(budget - cx.left) + cx.extra_steps);
        if !vm.stress && matches!(cx.end, End::More(_)) {
            start = pc;
            continue;
        }
        if cx.transfers {
            *window = cx.window(pc);
        } else {
            window.pc = pc;
        }
        match cx.end {
            End::More(_) => {}
            End::Interrupted(_) => return Err(Error::of(crate::ErrorKind::Interrupt, "interrupted")),
            End::Invalid(_) => return Err(Error::runtime("invalid bytecode program counter")),
            End::Slow(_) => {
                return Ok(Some(
                    cx.protos
                        .get(cx.proto.into())
                        .code
                        .word(pc - 1)
                        .expect("dispatched instruction"),
                ));
            }
            End::Jump(_, offset) => {
                checkpoint(&vm.interrupt, vm.instruction_limit, vm.remaining)?;
                window.pc = pc.wrapping_add_signed(offset);
            }
            // The callee returned one value. Deliver it through the caller's continuation.
            End::TailResult(_, dest) => return Ok(Some(abc(OP_RETURN, u32::from(dest), 2, 0))),
            End::BadFor(_, v) => return Err(vm.for_number_error(v)),
        }
        if vm.stress {
            return Ok(None);
        }
        start = window.pc;
    }
}

/// Addresses are used only while the prototype's immutable tape is borrowed.
/// Packed instructions spend their single dispatch slot before following a link.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Address(usize);

impl Address {
    fn of(inst: &Instruction) -> Self {
        Self(std::ptr::from_ref(inst).addr())
    }

    fn offset(self, words: isize) -> Self {
        Self(
            self.0
                .wrapping_add_signed(words.wrapping_mul(size_of::<Instruction>() as isize)),
        )
    }

    fn index(self, cx: &Context<'_>) -> usize {
        cx.origin_pc
            .wrapping_add_signed((self.0.wrapping_sub(cx.origin.addr()) as isize) / size_of::<Instruction>() as isize)
    }

    fn instruction(self, code: &[Instruction]) -> &Instruction {
        let start = code.as_ptr();
        debug_assert!(code.as_ptr_range().contains(&start.with_addr(self.0)));
        debug_assert_eq!((self.0 - start.addr()) % size_of::<Instruction>(), 0);
        // SAFETY: dispatch starts at a checked index. Sequential execution
        // can reach the trailing stop word. The loader validates every branch
        // and skip target. Calls select entry zero and returns select the saved
        // caller PC in its own tape. The pointer retains that tape's provenance.
        unsafe { &*start.with_addr(self.0) }
    }
}

pub(super) extern "C-unwind" fn end_of_program(
    cx: &mut Context<'_>,
    _: &mut ActiveRegisters<'_>,
    inst: &Instruction,
    left: u32,
) {
    cx.end = End::Invalid(Address::of(inst).index(cx));
    cx.left = left - 1;
}

#[inline(always)]
fn advance(cx: &mut Context<'_>, regs: &mut ActiveRegisters<'_>, next: Address, left: u32) {
    if left != 0 {
        let inst = next.instruction(cx.code);
        return (inst.run)(cx, regs, inst, left);
    }
    cx.end = End::More(next.index(cx));
    cx.left = 0;
}

pub(super) extern "C-unwind" fn step<const OP: u32>(
    cx: &mut Context<'_>,
    regs: &mut ActiveRegisters<'_>,
    inst: &Instruction,
    left: u32,
) {
    match perform::<OP>(cx, regs, inst) {
        Ok(next) => advance(cx, regs, next, left - 1),
        Err(end) => {
            cx.end = end;
            cx.left = left - 1;
        }
    }
}

pub(super) extern "C-unwind" fn pair<const FIRST: u32, const SECOND: u32>(
    cx: &mut Context<'_>,
    regs: &mut ActiveRegisters<'_>,
    inst: &Instruction,
    left: u32,
) {
    match perform::<FIRST>(cx, regs, inst) {
        Ok(next) if next == Address::of(inst).offset(1) && left > 1 => {
            step::<SECOND>(cx, regs, next.instruction(cx.code), left - 1);
        }
        Ok(next) => advance(cx, regs, next, left - 1),
        Err(end) => {
            cx.end = end;
            cx.left = left - 1;
        }
    }
}

#[inline(never)]
fn fallback<const OP: u32>(cx: &mut Context<'_>, stack: &mut ActiveRegisters<'_>, inst: &Instruction, left: u32) {
    step::<OP>(cx, stack, inst, left);
}

pub(super) fn read_handler(literal: bool, test: Option<bool>) -> Handler {
    match (literal, test) {
        (false, None) => read::<false, 0>,
        (true, None) => read::<true, 0>,
        (false, Some(false)) => read::<false, 1>,
        (true, Some(false)) => read::<true, 1>,
        (false, Some(true)) => read::<false, 2>,
        (true, Some(true)) => read::<true, 2>,
    }
}

extern "C-unwind" fn read<const FIELD_NAME: bool, const TEST: u8>(
    cx: &mut Context<'_>,
    stack: &mut ActiveRegisters<'_>,
    inst: &Instruction,
    left: u32,
) {
    let (_, regs, _) = stack.parts();
    let hit = if let Value::Table(table) = regs[usize::from(inst.b)] {
        let key = if FIELD_NAME {
            Some(inst.field_key())
        } else if let Value::Str(s) = regs[usize::from(inst.c)] {
            Some(s.into())
        } else {
            None
        };
        if let Some(key) = key {
            let slot = crate::table::CachedField::slot(cx.field_values, table, key);
            let cached = slot.read(table, key, cx.field_epoch);
            #[cfg(debug_assertions)]
            if let Some(value) = cached {
                let object = cx.tables.arena().get(table.into());
                let actual = object.field(key, &mut cx.field_slots[key.0 as usize % 1024]);
                match (value, actual) {
                    (Value::Number(a), Value::Number(b)) => debug_assert_eq!(a.to_bits(), b.to_bits()),
                    _ => debug_assert_eq!(value, actual),
                }
            }
            cached.or_else(|| {
                let object = cx.tables.arena().get(table.into());
                let value = object.field(key, &mut cx.field_slots[key.0 as usize % 1024]);
                if value.is_nil() {
                    return object.metatable().is_none().then_some(value);
                }
                slot.write(table, key, value, cx.field_epoch);
                Some(value)
            })
        } else if let Value::Number(n) = regs[usize::from(inst.c)] {
            cx.tables.number(table, n)
        } else {
            None
        }
    } else {
        None
    };
    let Some(value) = hit else {
        return if FIELD_NAME {
            fallback::<FIELD>(cx, stack, inst, left)
        } else {
            fallback::<OP_GETTABLE>(cx, stack, inst, left)
        };
    };
    regs[usize::from(inst.a)] = value;
    let pc = Address::of(inst);
    if TEST != 0 && left > 1 {
        let skip = value.truthy() == (TEST == 1);
        advance(cx, stack, pc.offset(2 + isize::from(skip)), left - 2);
    } else {
        advance(cx, stack, pc.offset(1), left - 1);
    }
}

pub(super) fn compare_handler(op: u32, kb: bool, kc: bool, jump: bool) -> Handler {
    fn modes<const OP: u32, const JUMP: bool>(b: bool, c: bool) -> Handler {
        match (b, c) {
            (false, false) => compare::<OP, false, false, JUMP>,
            (false, true) => compare::<OP, false, true, JUMP>,
            (true, false) => compare::<OP, true, false, JUMP>,
            (true, true) => compare::<OP, true, true, JUMP>,
        }
    }
    match (op, jump) {
        (OP_EQ, false) => modes::<OP_EQ, false>(kb, kc),
        (OP_EQ, true) => modes::<OP_EQ, true>(kb, kc),
        (OP_LT, false) => modes::<OP_LT, false>(kb, kc),
        (OP_LT, true) => modes::<OP_LT, true>(kb, kc),
        (OP_LE, false) => modes::<OP_LE, false>(kb, kc),
        (OP_LE, true) => modes::<OP_LE, true>(kb, kc),
        _ => unreachable!(),
    }
}

extern "C-unwind" fn compare<const OP: u32, const KB: bool, const KC: bool, const JUMP: bool>(
    cx: &mut Context<'_>,
    stack: &mut ActiveRegisters<'_>,
    inst: &Instruction,
    left: u32,
) {
    let (_, regs, _) = stack.parts();
    let lhs = if KB {
        cx.constants[usize::from(inst.b)]
    } else {
        regs[usize::from(inst.b)]
    };
    let rhs = if KC {
        cx.constants[usize::from(inst.c)]
    } else {
        regs[usize::from(inst.c)]
    };
    let yes = match (lhs, rhs) {
        (Value::Number(x), Value::Number(y)) => Vm::compare_numbers(OP, x, y),
        (Value::Nil, other) | (other, Value::Nil) if OP == OP_EQ => other.is_nil(),
        _ => return fallback::<OP>(cx, stack, inst, left),
    };
    let pc = Address::of(inst);
    if yes == (inst.a == 0) {
        advance(cx, stack, pc.offset(2), left - 1);
    } else if JUMP && left > 1 {
        let branch = pc.offset(1).instruction(cx.code);
        step::<OP_JMP>(cx, stack, branch, left - 1);
    } else {
        advance(cx, stack, pc.offset(1), left - 1);
    }
}

impl<'a> Context<'a> {
    fn window(&self, pc: usize) -> Window {
        Window {
            co: self.co,
            frames: self.frames.len(),
            base: self.base,
            start: self.start,
            top: self.top,
            pc,
            proto: self.proto,
            function: self.function,
            env: self.env,
        }
    }

    fn check_branch(&self, offset: i32, next_pc: usize) -> Result<(), End> {
        if offset < 0 {
            if self.limited {
                return Err(End::Jump(next_pc, offset as isize));
            }
            if self.interrupt.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(End::Interrupted(next_pc));
            }
        }
        Ok(())
    }

    /// Install the register bank and all operands that depend on the current closure.
    fn activate(
        &mut self,
        stack: &mut ActiveRegisters<'_>,
        frame: Frame,
        closure: &'a LuaClosure,
        code: &'a [Instruction],
        constants: &'a [Value],
    ) {
        stack.select(frame.base);
        self.base = frame.base;
        self.start = frame.start;
        self.top = frame.top;
        self.live = stack.len() - frame.base;
        self.proto = closure.proto;
        self.env = closure.env;
        self.function = frame.function;
        self.code = code;
        self.origin = code.as_ptr();
        self.origin_pc = 0;
        self.constants = constants;
        #[cfg(all(
            feature = "native-templates",
            target_arch = "x86_64",
            target_os = "linux",
            target_pointer_width = "64",
            not(miri)
        ))]
        {
            self.literals = constants.as_ptr();
        }
        self.open_above = self.open.last().and_then(|&(at, _)| at.checked_sub(frame.base));
        self.stack_room = self.max_stack.saturating_sub(frame.base + frame.slack);
        self.frame_room = self.max_frames.saturating_sub(self.frames.len());
        self.direct = !self.limited
            && self.live == frame.registers
            && frame.top == frame.base + frame.registers
            && frame.registers <= self.stack_room;
    }

    fn enter(
        &mut self,
        stack: &mut ActiveRegisters<'_>,
        function: FnRef,
        dest: u8,
        nargs: usize,
        to: ReturnTo,
        pc: usize,
    ) -> bool {
        if !self.transfers
            || !self.call_has_fuel
            || function.is_native()
            || self.interrupt.load(std::sync::atomic::Ordering::Relaxed)
        {
            return false;
        }
        let tail = matches!(to, ReturnTo::Tail);
        if !tail && self.frame_room == 0 {
            return false;
        }
        let caller = *self.frames.last().unwrap();
        let function_at = self.base + usize::from(dest);
        let (start, shift, return_to) = if tail {
            (caller.start, caller.shift, caller.return_to)
        } else {
            (function_at, caller.slack + 1, to)
        };
        if self.open.last().is_some_and(|&(i, _)| i >= start) {
            return false;
        }
        let closure = self.closures.get(function.arena_handle());
        let proto = self.protos.get(closure.proto.into());
        let Program::Threaded(code) = &proto.code else {
            return false;
        };
        let extras = if proto.vararg {
            nargs.saturating_sub(proto.params)
        } else {
            0
        };
        let base = start + extras;
        let end = base + proto.registers;
        let slack = shift + if proto.vararg { nargs - extras } else { 0 };
        if end + slack > self.max_stack || !stack.fits(base) {
            return false;
        }
        let old = stack.len();
        let frame_bytes = if tail { 0 } else { size_of::<Frame>() };
        let Some(bytes) = self
            .budget
            .bytes
            .checked_add(frame_bytes + end.saturating_sub(old) * size_of::<Value>())
        else {
            return false;
        };
        let kept = nargs.min(proto.params + extras);
        stack.arguments(function_at + 1, start, kept, extras, end);
        *self.budget.bytes = bytes - old.saturating_sub(end) * size_of::<Value>();
        let frame = Frame {
            function,
            start,
            base,
            top: end,
            pc: 0,
            registers: proto.registers,
            kind: FrameKind::Lua,
            can_yield: self.parent && caller.can_yield,
            return_to,
            slack,
            shift,
        };
        if tail {
            *self.frames.last_mut().unwrap() = frame;
        } else {
            self.frames.last_mut().unwrap().pc = pc;
            self.frames.push(frame);
        }
        self.activate(stack, frame, closure, code, &proto.constants);
        true
    }

    fn leave(&mut self, stack: &mut ActiveRegisters<'_>, start: usize, count: usize) -> Option<usize> {
        if !self.transfers || self.open_above.is_some() {
            return None;
        }
        let [caller, callee] = *self.frames.last_chunk::<2>()?;
        let ReturnTo::Registers { dest, count: wanted } = callee.return_to else {
            return None;
        };
        let n = wanted.map_or(count, usize::from);
        let dest = caller.base + usize::from(dest);
        let fixed = caller.base + caller.registers;
        let len = fixed.max(dest + n);
        if !stack.fits(caller.base) || len + caller.slack > self.max_stack {
            return None;
        }
        let closure = self.closures.get(caller.function.arena_handle());
        let proto = self.protos.get(closure.proto.into());
        let Program::Threaded(code) = &proto.code else {
            return None;
        };
        debug_assert!(caller.kind == FrameKind::Lua);
        if caller.pc >= code.len() {
            return None;
        }
        let old = stack.len();
        let bytes =
            (*self.budget.bytes - size_of::<Frame>()).checked_add(len.saturating_sub(old) * size_of::<Value>())?;
        *self.budget.bytes = bytes - old.saturating_sub(len) * size_of::<Value>();
        self.frames.pop();
        let caller = self.frames.last_mut().unwrap();
        caller.top = if wanted.is_some() { fixed } else { dest + n };
        let caller = *caller;
        stack.results(dest, start, count.min(n), len);
        self.activate(stack, caller, closure, code, &proto.constants);
        Some(caller.pc)
    }
}

impl Context<'_> {
    fn can_reuse(&self, dest: usize) -> bool {
        self.direct
            && self.frame_room > 0
            && self.open_above.is_none_or(|i| i < dest)
            && !self.interrupt.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn numeric_call<const ONE: bool>(
        &self,
        regs: &Bank,
        dest: usize,
        nargs: usize,
        prefix: &[Value],
    ) -> Option<(Value, usize)> {
        let Value::Function(function) = regs[dest] else {
            return None;
        };
        if !self.can_reuse(dest) {
            return None;
        }
        let args = &regs[dest + 1..dest + 1 + nargs];
        if function.is_native() {
            let (value, push) = match (self.natives.get(function.arena_handle()).code, *args.first()?) {
                (super::NativeCode::ToString, v @ Value::Str(_)) => (v, 1),
                (super::NativeCode::UnaryMath { eval, .. }, Value::Number(n)) => {
                    (Value::Number(self.dialect.boxed(eval(n))), 1)
                }
                (super::NativeCode::Select, Value::Number(i)) if ONE => {
                    let count = crate::stdlib::base::select_suffix(i, nargs);
                    (args.get(nargs - count).copied().unwrap_or(Value::Nil), 0)
                }
                (super::NativeCode::Select, Value::Str(s))
                    if self.strings.get(s.into()).units().next() == Some(u16::from(b'#')) =>
                {
                    (Value::Number((nargs - 1) as f64), 1)
                }
                _ => return None,
            };
            return (dest + nargs + 1 + push <= self.stack_room).then_some((value, 0));
        }
        if self.frame_room < 2 || dest + nargs + super::numeric::MAX_REGISTERS + 2 > self.stack_room {
            return None;
        }
        let closure = self.closures.get(function.arena_handle());
        self.protos.get(closure.proto.into()).evaluate(
            args,
            self.dialect,
            super::numeric::Bindings {
                closure,
                tables: self.tables.arena(),
                natives: self.natives,
                upvalues: self.upvalues,
            },
            |co, index| {
                if co != self.co {
                    None
                } else if index < self.base {
                    Some(prefix[index])
                } else {
                    regs.get(index - self.base).copied()
                }
            },
        )
    }

    fn ipairs_results(&mut self, regs: &mut Bank, inst: &Instruction) -> bool {
        let dest = usize::from(inst.a);
        let Value::Function(f) = regs[dest] else {
            return false;
        };
        if !f.is_native() {
            return false;
        }
        let native = self.natives.get(f.arena_handle());
        // `table.ipairs` carries the one iterator it hands every call (`register_raw_ipairs`).
        let (super::NativeCode::IPairs, Some(&step)) = (native.code, native.upvalues.first()) else {
            return false;
        };
        let slots = usize::from(inst.b);
        if slots < 2
            || !matches!(regs[dest + 1], Value::Table(_))
            || !self.can_reuse(dest)
            || dest + slots + 3 > self.stack_room
        {
            return false;
        }
        regs[dest] = step;
        regs[dest + 2] = Value::Number(0.0);
        if dest + 3 < usize::from(inst.c) {
            regs[dest + 3..usize::from(inst.c)].fill(Value::Nil);
        }
        true
    }

    /// The outer option declines a generic iterator. The inner option is its next pair.
    fn iterate(&mut self, regs: &Bank, base: usize) -> Option<Option<(Value, Value)>> {
        let Value::Function(f) = regs[base] else { return None };
        let dest = base + 3;
        if !f.is_native() || !self.can_reuse(dest) || dest + 5 > self.stack_room {
            return None;
        }
        let native = self.natives.get(f.arena_handle());
        match native.code {
            super::NativeCode::IPairsStep => {
                let (Value::Table(t), Value::Number(i)) = (regs[base + 1], regs[base + 2]) else {
                    return None;
                };
                let table = self.tables.arena().get(t.into());
                let step = table.next_integer(i);
                // A step past the table's own entries reads through its metatable where the dialect does
                // (`Heap::get`), and the slow path answers that.
                if step.is_none() && self.dialect.metatable_reads && table.metatable().is_some() {
                    return None;
                }
                Some(step)
            }
            super::NativeCode::PairsStep => {
                let [Value::Table(t), Value::Userdata(cursor)] = *native.upvalues else {
                    unreachable!("pairs iterator captures")
                };
                Some(crate::heap::pairs_step(
                    self.tables.arena(),
                    self.userdata.get_mut(cursor.into()),
                    t,
                ))
            }
            _ => None,
        }
    }
}

#[inline(always)]
fn perform<const OPCODE: u32>(
    cx: &mut Context<'_>,
    stack: &mut ActiveRegisters<'_>,
    inst: &Instruction,
) -> Result<Address, End> {
    let successor = Address::of(inst).offset(1);
    let next_pc = successor.index(cx);
    let (prefix, regs, extra) = stack.parts();
    let constants = cx.constants;
    let i = inst.word_for::<OPCODE>();
    let ra = inst.a as usize;
    let mut next = 0isize;
    let slow = End::Slow(next_pc);
    let operand = |n| {
        if is_k(n) {
            constants[index_k(n) as usize]
        } else {
            regs[n as u8 as usize]
        }
    };
    match OPCODE {
        OP_MOVE => regs[ra] = regs[inst.b as usize],
        OP_LOADK => regs[ra] = constants[bx(i) as usize],
        OP_LOADBOOL => {
            regs[ra] = Value::Bool(b(i) != 0);
            next += isize::from(c(i) != 0);
        }
        OP_LOADNIL => regs[ra..=inst.b as usize].fill(Value::Nil),
        OP_NOT => regs[ra] = Value::Bool(!regs[inst.b as usize].truthy()),
        OP_TEST => next += isize::from(regs[ra].truthy() == (c(i) == 0)),
        OP_TESTSET => {
            let value = regs[inst.b as usize];
            if value.truthy() != (c(i) == 0) {
                regs[ra] = value;
            } else {
                next += 1;
            }
        }
        OP_UNM => {
            let Some(Value::Number(n)) = regs[..cx.live.min(BANK_SIZE)].get(b(i) as usize) else {
                return Err(slow);
            };
            regs[ra] = Value::Number(cx.dialect.negate(*n));
        }
        OP_LEN => {
            let len = match regs[inst.b as usize] {
                Value::Table(t) => {
                    let table = cx.tables.arena().get(t.into());
                    if cx.dialect.metatable_reads && table.metatable().is_some() {
                        return Err(slow);
                    }
                    table.len()
                }
                Value::Str(s) => cx.strings.get(s.into()).len(),
                _ => return Err(slow),
            };
            regs[ra] = Value::Number(len as f64);
        }
        TABLE_NEXT => {
            let dest = ra + 3;
            let pair = cx.iterate(regs, ra).ok_or(slow)?;
            let clear = (inst.b as usize).max(dest + inst.c as usize);
            regs[dest..clear].fill(Value::Nil);
            if let Some((key, value)) = pair {
                regs[ra + 2] = key;
                regs[dest] = key;
                if inst.c > 1 {
                    regs[dest + 1] = value;
                }
            } else {
                next = 1;
            }
        }
        CALL_RESULT | TAIL_RESULT => {
            if OPCODE == CALL_RESULT && c(i) == 4 && cx.ipairs_results(regs, inst) {
                return Ok(successor);
            }
            let end = if b(i) == 0 {
                cx.top - cx.base
            } else {
                ra + b(i) as usize
            };
            if end > BANK_SIZE || end <= ra {
                return Err(slow);
            }
            let nargs = end - ra - 1;
            let Some((value, steps)) = cx.numeric_call::<false>(regs, ra, nargs, prefix) else {
                let to = if OPCODE == TAIL_RESULT {
                    ReturnTo::Tail
                } else {
                    ReturnTo::Registers {
                        dest: inst.a,
                        count: c(i).checked_sub(1).map(|n| n as u8),
                    }
                };
                if let Value::Function(function) = regs[ra] {
                    if cx.enter(stack, function, inst.a, nargs, to, next_pc) {
                        return Ok(Address(cx.origin.addr()));
                    }
                }
                return Err(slow);
            };
            cx.extra_steps += steps as u64;
            if OPCODE == TAIL_RESULT {
                regs[ra] = value;
                if let Some(pc) = cx.leave(stack, cx.base + ra, 1) {
                    return Ok(Address(cx.origin.addr()).offset(pc as isize));
                }
                return Err(End::TailResult(next_pc, inst.a));
            }
            let wanted = c(i).checked_sub(1);
            let keep = usize::from(wanted != Some(0));
            if keep > 0 {
                regs[ra] = value;
            }
            let upper = (inst.c as usize).max(ra + wanted.unwrap_or(1) as usize);
            if ra + keep < upper {
                regs[ra + keep..upper].fill(Value::Nil);
            }
            if wanted.is_none() && ra + 1 != cx.live {
                cx.top = cx.base + ra + 1;
                cx.frames.last_mut().unwrap().top = cx.top;
                cx.direct = false;
            }
        }
        CALL_ONE => {
            let nargs = usize::from(inst.b) - 1;
            let Some((value, steps)) = cx.numeric_call::<true>(regs, ra, nargs, prefix) else {
                if let Value::Function(function) = regs[ra] {
                    if cx.enter(
                        stack,
                        function,
                        inst.a,
                        nargs,
                        ReturnTo::Registers {
                            dest: inst.a,
                            count: Some(1),
                        },
                        next_pc,
                    ) {
                        return Ok(Address(cx.origin.addr()));
                    }
                }
                return Err(slow);
            };
            regs[ra] = value;
            if ra + 1 < inst.c as usize {
                regs[ra + 1..inst.c as usize].fill(Value::Nil);
            }
            cx.extra_steps += steps as u64;
        }
        ADD_RR..=DIV_RR => {
            let (Value::Number(x), Value::Number(y)) = (regs[inst.b as usize], regs[inst.c as usize]) else {
                return Err(slow);
            };
            regs[ra] = Value::Number(Vm::raw_arithmetic(OP_ADD + OPCODE - ADD_RR, x, y) + cx.zero);
        }
        OP_ADD..=OP_POW => match (operand(b(i)), operand(c(i))) {
            (Value::Number(x), Value::Number(y)) => {
                regs[ra] = Value::Number(Vm::raw_arithmetic(OPCODE, x, y) + cx.zero);
            }
            _ => return Err(slow),
        },
        FIELD | OP_GETGLOBAL | OP_GETTABLE | OP_SELF => {
            let object = if OPCODE == OP_GETGLOBAL {
                Value::Table(cx.env)
            } else {
                regs[inst.b as usize]
            };
            let Value::Table(table) = object else { return Err(slow) };
            let table = cx.tables.arena().get(table.into());
            let value = if let Some(key) = (OPCODE == FIELD).then(|| inst.literal_key()).flatten() {
                table.field(key, &mut cx.field_slots[key.0 as usize % 1024])
            } else {
                let key = match OPCODE {
                    OP_GETGLOBAL => constants[bx(i) as usize],
                    FIELD => constants[inst.c as usize],
                    OP_GETTABLE => regs[inst.c as usize],
                    _ => operand(c(i)),
                };
                match key {
                    Value::Str(s) => {
                        let value = table.field(s.into(), &mut cx.field_slots[s.index as usize % 1024]);
                        if !value.is_nil() {
                            let Value::Table(reference) = object else {
                                unreachable!()
                            };
                            crate::table::CachedField::slot(cx.field_values, reference, s.into()).write(
                                reference,
                                s.into(),
                                value,
                                cx.field_epoch,
                            );
                        }
                        value
                    }
                    Value::Number(n) => table.number(n),
                    key => table.rawget(key),
                }
            };
            if value.is_nil() && table.metatable().is_some() {
                return Err(slow);
            }
            if OPCODE == OP_SELF {
                regs[ra + 1] = object;
            }
            regs[ra] = value;
        }
        OP_NEWTABLE => {
            let cost = Arena::<Table>::SLOT_BYTES;
            if !cx.budget.charge(cost) {
                return Err(slow);
            }
            regs[ra] = Value::Table(cx.tables.insert(Table::default()).into());
        }
        OP_SETTABLE => {
            let Value::Table(reference) = regs[ra] else {
                return Err(slow);
            };
            let key = operand(b(i));
            let value = operand(c(i));
            let mut table = cx
                .tables
                .writing(reference)
                .edit(cx.field_values, reference, cx.field_epoch);
            let hint = match key {
                Value::Str(s) => cx.field_slots[s.index as usize % 1024],
                Value::Number(n) if n >= 1.0 => Table::number_slot(n),
                _ => usize::MAX,
            };
            if !value.is_nil() && table.replace_at(hint, key, value) {
                return Ok(successor);
            }
            if table.metatable().is_some() || table.is_array() || key.is_nil() {
                return Err(slow);
            }
            let place = table.place(key);
            if value.is_nil() {
                if place.slot().is_some() {
                    return Err(slow);
                }
            } else {
                let cost = table.insertion_cost(&place, key, value);
                if !cx.budget.charge(cost) {
                    return Err(slow);
                }
                if let Value::Str(s) = key {
                    cx.field_slots[s.index as usize % 1024] = place.slot().unwrap_or_else(|| table.next_slot());
                }
                table
                    .rawset_at(place, key, value)
                    .expect("ordinary table with a non-nil key");
            }
        }
        OP_SETUPVAL => {
            let closure = cx.closures.get(cx.function.arena_handle());
            let up = cx.upvalues.get_mut(closure.upvalues[b(i) as usize].into());
            match *up {
                UpValue::Closed(_) => *up = UpValue::Closed(regs[ra]),
                UpValue::Open(co, index) if co == cx.co => {
                    let value = regs[ra];
                    if index < cx.base {
                        prefix[index] = value;
                    } else if index - cx.base < BANK_SIZE {
                        regs[index - cx.base] = value;
                    } else {
                        extra[index - cx.base - BANK_SIZE] = value;
                    }
                }
                _ => return Err(slow),
            }
        }
        OP_GETUPVAL => {
            let closure = cx.closures.get(cx.function.arena_handle());
            let reference = closure.upvalues[b(i) as usize];
            regs[ra] = match *cx.upvalues.get(reference.into()) {
                UpValue::Closed(value) => value,
                UpValue::Open(co, index) if co == cx.co => {
                    if index < cx.base {
                        prefix[index]
                    } else if index - cx.base < BANK_SIZE {
                        regs[index - cx.base]
                    } else {
                        extra[index - cx.base - BANK_SIZE]
                    }
                }
                UpValue::Open(..) => return Err(slow),
            };
        }
        OP_EQ | OP_LT | OP_LE => match (operand(b(i)), operand(c(i))) {
            (Value::Number(x), Value::Number(y)) => {
                let yes = Vm::compare_numbers(OPCODE, x, y);
                next += isize::from(yes == (a(i) == 0));
            }
            (Value::Bool(x), Value::Bool(y)) if OPCODE == OP_EQ && (x == y || !cx.bool_metatable) => {
                next += isize::from((x == y) == (a(i) == 0));
            }
            (Value::Nil, other) | (other, Value::Nil) if OPCODE == OP_EQ => {
                next += isize::from(other.is_nil() == (a(i) == 0));
            }
            (Value::Str(x), Value::Str(y)) => {
                let yes = if OPCODE == OP_EQ {
                    x == y
                } else {
                    let cmp = cx.strings.get(x.into()).compare(cx.strings.get(y.into()));
                    cmp.is_lt() || (OPCODE == OP_LE && cmp.is_eq())
                };
                next += isize::from(yes == (a(i) == 0));
            }
            _ => return Err(slow),
        },
        OP_FORPREP | OP_FORLOOP => {
            // One access for the loop's three control slots: the hottest instruction of any
            // counted loop reads the counter, the limit and the step together.
            let (iter, end, step) = (regs[ra], regs[ra + 1], regs[ra + 2]);
            let Value::Number(iter) = iter else {
                return Err(End::BadFor(next_pc, iter));
            };
            let Value::Number(step) = step else {
                return Err(End::BadFor(next_pc, step));
            };
            let mut jump = true;
            if OPCODE == OP_FORPREP {
                regs[ra] = Value::Number(iter - step);
            } else {
                let Value::Number(end) = end else {
                    return Err(End::BadFor(next_pc, end));
                };
                let iter = iter + step;
                jump = if step > 0.0 { iter <= end } else { iter >= end };
                regs[ra] = Value::Number(iter);
                if jump {
                    regs[ra + 3] = Value::Number(iter);
                } else {
                    regs[ra..cx.live.min(BANK_SIZE)].fill(Value::Nil);
                    extra[..cx.live.saturating_sub(BANK_SIZE)].fill(Value::Nil);
                }
            }
            if jump {
                let offset = sbx(i);
                cx.check_branch(offset, next_pc)?;
                next = offset as isize;
            }
        }
        OP_JMP => {
            let offset = sbx(i);
            cx.check_branch(offset, next_pc)?;
            next = offset as isize;
        }
        OP_RETURN => {
            let count = if b(i) == 0 {
                cx.top.saturating_sub(cx.base + ra)
            } else {
                b(i) as usize - 1
            };
            let pc = cx.leave(stack, cx.base + ra, count).ok_or(slow)?;
            return Ok(Address(cx.origin.addr()).offset(pc as isize));
        }
        _ => return Err(slow),
    }
    Ok(successor.offset(next))
}
