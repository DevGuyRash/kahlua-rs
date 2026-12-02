//! Each instruction dispatches directly to its successor. A bounded batch keeps
//! stack use independent of the program even on compilers without tail calls.
use super::{
    LuaClosure, UpValue, Vm, Window,
    decode::{Instruction, Program},
    execute::checkpoint,
    registers::{BANK_SIZE, Bank},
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

pub(super) type Handler = fn(&mut Context<'_>, &mut Bank, &Instruction, &[Instruction]);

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
    end_pc: usize,
    skipped: usize,
    live: usize,
    extra: &'a mut [Value],
    end: End,
    prefix: &'a mut [Value],
    constants: &'a [Value],
    tables: &'a mut Arena<Table>,
    budget: BatchBudget<'a>,
    strings: &'a Arena<LuaStr>,
    closures: &'a Arena<LuaClosure>,
    upvalues: &'a mut Arena<UpValue>,
    field_slots: &'a mut [usize; 1024],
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
    stack_room: usize,
    frame_room: usize,
    open_above: Option<usize>,
    extra_steps: u64,
}

#[derive(Clone, Copy)]
enum End {
    More(usize),
    Slow(usize),
    Jump(usize, isize),
    OpenResult(usize, usize),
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
    let direct = matches!(proto.code, Program::Threaded(_))
        && vm.heap.limit.is_none()
        && vm.instruction_limit.is_none()
        && vm.heap.allocated < vm.heap.threshold
        && vm.stack.len() == fixed
        && window.top == fixed
        && fixed + caller.slack <= vm.max_stack;
    let stack_room = vm.max_stack.saturating_sub(window.base + caller.slack);
    let frame_room = vm.max_frames.saturating_sub(window.frames);
    let open_above = coroutine.open.last().and_then(|&(at, _)| at.checked_sub(window.base));
    let live = vm.stack.len() - window.base;
    let (prefix, regs, extra) = vm.stack.bank(window.base);
    let mut cx = Context {
        end_pc: 0,
        skipped: 0,
        prefix,
        live,
        extra,
        end: End::More(window.pc),
        constants: &proto.constants,
        tables: &mut vm.heap.tables,
        budget: BatchBudget {
            bytes: &mut vm.heap.bytes,
            allocated: &mut vm.heap.allocated,
            ceiling: if vm.heap.limit.is_none() { vm.heap.threshold } else { 0 },
        },
        strings: &vm.heap.strings,
        closures: &vm.heap.closures,
        upvalues: &mut vm.heap.upvalues,
        field_slots: &mut vm.field_slots,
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
        stack_room,
        frame_room,
        open_above,
        extra_steps: 0,
    };
    let batch_size = if vm.stress { 1 } else { 64 };
    loop {
        let start = window.pc;
        if start >= proto.code.len() {
            vm.remaining = vm.remaining.saturating_sub(1);
            return Err(Error::runtime("invalid bytecode program counter"));
        }
        let one;
        let code = match &proto.code {
            Program::Packed(words) => {
                one = Instruction::new(words[start]);
                std::slice::from_ref(&one)
            }
            Program::Threaded(words) => &words[start..(start + batch_size).min(words.len())],
        };
        cx.end_pc = start + code.len();
        cx.skipped = 0;
        cx.extra_steps = 0;
        dispatch(&mut cx, regs, code);
        let pc = match cx.end {
            End::More(pc)
            | End::Slow(pc)
            | End::Jump(pc, _)
            | End::BadFor(pc, _)
            | End::OpenResult(pc, _)
            | End::TailResult(pc, _) => pc,
        };
        window.pc = pc;
        // The PC span includes skipped words and excludes the bytecode of
        // inlined numeric callees. Apply both adjustments at the block exit.
        vm.remaining = vm
            .remaining
            .saturating_sub((pc - start - cx.skipped) as u64 + cx.extra_steps);
        match cx.end {
            End::More(_) => {}
            End::Slow(_) => return Ok(Some(proto.code.word(pc - 1).expect("dispatched instruction"))),
            End::Jump(_, offset) => {
                if offset < 0 {
                    checkpoint(&vm.interrupt, vm.instruction_limit, vm.remaining)?;
                }
                window.pc = pc.wrapping_add_signed(offset);
            }
            End::OpenResult(_, top) => {
                window.top = window.base + top;
                vm.running.frames.last_mut().unwrap().top = window.top;
                return Ok(None);
            }
            // The callee returned one value. Deliver it through the caller's continuation.
            End::TailResult(_, dest) => return Ok(Some(abc(OP_RETURN, u32::from(dest), 2, 0))),
            End::BadFor(_, v) => return Err(vm.for_number_error(v)),
        }
        if vm.stress {
            return Ok(None);
        }
    }
}

#[inline(always)]
fn dispatch(cx: &mut Context<'_>, regs: &mut Bank, code: &[Instruction]) {
    if let Some((inst, tail)) = code.split_first() {
        (inst.run)(cx, regs, inst, tail)
    } else {
        cx.end = End::More(cx.end_pc);
    }
}

#[inline(always)]
fn advance(cx: &mut Context<'_>, regs: &mut Bank, tail: &[Instruction], skip: usize) {
    if skip == 0 {
        dispatch(cx, regs, tail);
    } else if let Some(rest) = tail.get(skip..) {
        cx.skipped += skip;
        dispatch(cx, regs, rest);
    } else {
        cx.end = End::Jump(cx.end_pc - tail.len(), skip as isize);
    }
}

pub(super) fn step<const OP: u32>(cx: &mut Context<'_>, regs: &mut Bank, inst: &Instruction, tail: &[Instruction]) {
    match perform::<OP>(cx, regs, inst, tail) {
        Ok(skip) => advance(cx, regs, tail, skip),
        Err(end) => cx.end = end,
    }
}

pub(super) fn pair<const FIRST: u32, const SECOND: u32>(
    cx: &mut Context<'_>,
    regs: &mut Bank,
    inst: &Instruction,
    tail: &[Instruction],
) {
    match perform::<FIRST>(cx, regs, inst, tail) {
        Ok(0) => {
            if let Some((second, tail)) = tail.split_first() {
                step::<SECOND>(cx, regs, second, tail);
            } else {
                cx.end = End::More(cx.end_pc);
            }
        }
        Ok(skip) => advance(cx, regs, tail, skip),
        Err(end) => cx.end = end,
    }
}

impl Context<'_> {
    fn can_reuse(&self, dest: usize) -> bool {
        self.direct
            && self.frame_room > 0
            && self.open_above.is_none_or(|i| i < dest)
            && !self.interrupt.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn numeric_call<const ONE: bool>(&self, regs: &Bank, dest: usize, nargs: usize) -> Option<(Value, usize)> {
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
                tables: self.tables,
                natives: self.natives,
                upvalues: self.upvalues,
            },
            |co, index| {
                if co != self.co {
                    None
                } else if index < self.base {
                    Some(self.prefix[index])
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
                let table = self.tables.get(t.into());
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
                    self.tables,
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
    regs: &mut Bank,
    inst: &Instruction,
    tail: &[Instruction],
) -> Result<usize, End> {
    let constants = cx.constants;
    let i = inst.word_for::<OPCODE>();
    let ra = inst.a as usize;
    let mut next = 0usize;
    let slow = End::Slow(cx.end_pc - tail.len());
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
            next += usize::from(c(i) != 0);
        }
        OP_LOADNIL => regs[ra..=inst.b as usize].fill(Value::Nil),
        OP_NOT => regs[ra] = Value::Bool(!regs[inst.b as usize].truthy()),
        OP_TEST => next += usize::from(regs[ra].truthy() == (c(i) == 0)),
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
                // A length that reads through the metatable is measured on the slow path (`Heap::length`).
                Value::Table(t) if cx.dialect.metatable_reads && cx.tables.get(t.into()).metatable().is_some() => {
                    return Err(slow);
                }
                Value::Table(t) => cx.tables.get(t.into()).len(),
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
                return Ok(0);
            }
            let end = if b(i) == 0 { cx.live } else { ra + b(i) as usize };
            if end > BANK_SIZE || end <= ra {
                return Err(slow);
            }
            let (value, steps) = cx.numeric_call::<false>(regs, ra, end - ra - 1).ok_or(slow)?;
            cx.extra_steps += steps as u64;
            if OPCODE == TAIL_RESULT {
                regs[ra] = value;
                return Err(End::TailResult(cx.end_pc - tail.len(), inst.a));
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
                return Err(End::OpenResult(cx.end_pc - tail.len(), ra + 1));
            }
        }
        CALL_ONE => {
            let (value, steps) = cx.numeric_call::<true>(regs, ra, inst.b as usize - 1).ok_or(slow)?;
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
            let table = cx.tables.get(table.into());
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
                    Value::Str(s) => table.field(s.into(), &mut cx.field_slots[s.index as usize % 1024]),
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
            let table = cx.tables.get_mut(reference.into());
            let hint = match key {
                Value::Str(s) => cx.field_slots[s.index as usize % 1024],
                Value::Number(n) if n >= 1.0 => Table::number_slot(n),
                _ => usize::MAX,
            };
            if !value.is_nil() && table.replace_at(hint, key, value) {
                return Ok(0);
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
                        cx.prefix[index] = value;
                    } else if index - cx.base < BANK_SIZE {
                        regs[index - cx.base] = value;
                    } else {
                        cx.extra[index - cx.base - BANK_SIZE] = value;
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
                        cx.prefix[index]
                    } else if index - cx.base < BANK_SIZE {
                        regs[index - cx.base]
                    } else {
                        cx.extra[index - cx.base - BANK_SIZE]
                    }
                }
                UpValue::Open(..) => return Err(slow),
            };
        }
        OP_EQ | OP_LT | OP_LE => match (operand(b(i)), operand(c(i))) {
            (Value::Number(x), Value::Number(y)) => {
                let yes = Vm::compare_numbers(OPCODE, x, y);
                next += usize::from(yes == (a(i) == 0));
            }
            (Value::Bool(x), Value::Bool(y)) if OPCODE == OP_EQ && (x == y || !cx.bool_metatable) => {
                next += usize::from((x == y) == (a(i) == 0));
            }
            (Value::Nil, other) | (other, Value::Nil) if OPCODE == OP_EQ => {
                next += usize::from(other.is_nil() == (a(i) == 0));
            }
            (Value::Str(x), Value::Str(y)) => {
                let yes = if OPCODE == OP_EQ {
                    x == y
                } else {
                    let cmp = cx.strings.get(x.into()).compare(cx.strings.get(y.into()));
                    cmp.is_lt() || (OPCODE == OP_LE && cmp.is_eq())
                };
                next += usize::from(yes == (a(i) == 0));
            }
            _ => return Err(slow),
        },
        OP_FORPREP | OP_FORLOOP => {
            // One access for the loop's three control slots: the hottest instruction of any
            // counted loop reads the counter, the limit and the step together.
            let (iter, end, step) = (regs[ra], regs[ra + 1], regs[ra + 2]);
            let Value::Number(iter) = iter else {
                return Err(End::BadFor(cx.end_pc - tail.len(), iter));
            };
            let Value::Number(step) = step else {
                return Err(End::BadFor(cx.end_pc - tail.len(), step));
            };
            let mut jump = true;
            if OPCODE == OP_FORPREP {
                regs[ra] = Value::Number(iter - step);
            } else {
                let Value::Number(end) = end else {
                    return Err(End::BadFor(cx.end_pc - tail.len(), end));
                };
                let iter = iter + step;
                jump = if step > 0.0 { iter <= end } else { iter >= end };
                regs[ra] = Value::Number(iter);
                if jump {
                    regs[ra + 3] = Value::Number(iter);
                } else {
                    regs[ra..cx.live.min(BANK_SIZE)].fill(Value::Nil);
                    cx.extra[..cx.live.saturating_sub(BANK_SIZE)].fill(Value::Nil);
                }
            }
            if jump {
                let offset = sbx(i);
                if offset < 0 {
                    return Err(End::Jump(cx.end_pc - tail.len(), offset as isize));
                }
                next = next.wrapping_add_signed(offset as isize);
            }
        }
        OP_JMP => {
            let offset = sbx(i);
            if offset < 0 {
                return Err(End::Jump(cx.end_pc - tail.len(), offset as isize));
            }
            next = next.wrapping_add_signed(offset as isize);
        }
        _ => return Err(slow),
    }
    Ok(next)
}
