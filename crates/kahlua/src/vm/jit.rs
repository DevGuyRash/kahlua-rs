//! The JIT tier (`docs/jit.md`): compiles a hot prototype to machine code that does the
//! instructions which cannot allocate, change frames or raise, on the interpreter's own registers,
//! and hands every other instruction back to the interpreter.
//!
//! This is the one module of the crate with `unsafe` code: mapping executable pages, calling the
//! code in them, and the entry points compiled code calls with pointers into the frame.

#![allow(unsafe_code)]

use std::{
    cell::{Cell, OnceCell},
    mem::offset_of,
    sync::atomic::AtomicBool,
};

use cranelift_codegen::{
    Context,
    control::ControlPlane,
    ir::{
        self, AbiParam, BlockArg, InstBuilder, MemFlagsData, Signature, UserFuncName,
        condcodes::{FloatCC, IntCC},
        types,
    },
    isa::OwnedTargetIsa,
    settings::{self, Configurable},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use kahlua_compiler::opcode::*;

use super::{Jit, LoadedProto, UpValue, Vm};
use crate::{CoRef, FnRef, Value, value::ProtoRef};

/// How many times a prototype starts running or jumps backward before it is compiled.
const HOT: u32 = 500;

/// `Value`'s tags (`#[repr(C, u8)]`, `value.rs`) and where its payload lies.
const NIL: i64 = 0;
const BOOL: i64 = 1;
const NUMBER: i64 = 2;
const STR: i64 = 3;
const PAYLOAD: i32 = 8;
const VALUE: i32 = size_of::<Value>() as i32;

/// What compiled code answers when an entry point it called has done the instruction.
const DONE: i32 = 0;

/// The code compiled for one prototype: its first instruction, in pages it owns.
type EntryFn = unsafe extern "C" fn(*mut Entry, *mut Value, u32) -> u32;

/// What compiled code is entered with, and what the entry points it calls read: the state, the
/// counter it counts down, and the frame it runs.
#[repr(C)]
struct Entry {
    vm: *mut Vm,
    remaining: u64,
    interrupt: *const AtomicBool,
    stack: *const Value,
    stack_len: usize,
    env: Value,
    function: FnRef,
    co: CoRef,
    positive_zero: u8,
}

/// A prototype's place in the tier: how hot it is, and its code once compiled (`None` inside when it
/// could not be).
#[derive(Default)]
pub(crate) struct Slot {
    ticks: Cell<u32>,
    code: OnceCell<Option<Code>>,
}

impl Slot {
    /// Counts one start or backward jump, and answers whether this one made the prototype hot.
    pub(super) fn tick(&self) -> bool {
        let ticks = self.ticks.get().saturating_add(1);
        self.ticks.set(ticks);
        ticks == HOT
    }
}

/// Executable pages holding one prototype's code, unmapped when the prototype is collected.
pub(crate) struct Code {
    memory: *mut libc::c_void,
    len: usize,
    entry: EntryFn,
}

// SAFETY: the pages are owned by this value alone and never written after they are mapped.
unsafe impl Send for Code {}

impl Drop for Code {
    fn drop(&mut self) {
        // SAFETY: `memory` is the start of `len` bytes this value mapped and nothing else frees.
        unsafe {
            libc::munmap(self.memory, self.len);
        }
    }
}

impl Code {
    fn map(bytes: &[u8]) -> Option<Self> {
        // SAFETY: `sysconf` only reads a configuration value.
        let page = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
        let len = bytes.len().div_ceil(page).max(1) * page;
        // SAFETY: an anonymous private mapping aliases nothing; the result is checked before use.
        let memory = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if memory == libc::MAP_FAILED {
            return None;
        }
        // SAFETY: the mapping is `len >= bytes.len()` writable bytes, and `bytes` lies outside it.
        // From here the mapping is owned by `code`, which unmaps it on every path out.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), memory.cast::<u8>(), bytes.len()) };
        // SAFETY: Cranelift's code starts at its first byte and follows the platform's C convention
        // for `EntryFn`'s signature, which `compile` declared.
        let entry = unsafe { std::mem::transmute::<*mut libc::c_void, EntryFn>(memory) };
        let code = Self { memory, len, entry };
        // SAFETY: changes the protection of the pages `code` owns; x86-64 needs no cache flush.
        if unsafe { libc::mprotect(memory, len, libc::PROT_READ | libc::PROT_EXEC) } != 0 {
            return None;
        }
        Some(code)
    }
}

/// A state's tier: the mode it runs in and, once anything has been compiled, the compiler.
pub(crate) struct State {
    pub mode: Jit,
    compiler: Option<Option<Box<Compiler>>>,
    /// What the tier did, kept and printed at the end when `KAHLUA_JIT_STATS` is set.
    stats: Option<Box<Stats>>,
}

#[derive(Default)]
struct Stats {
    compiled: u64,
    failed: u64,
    words: u64,
    code_bytes: u64,
    compile: std::time::Duration,
    entries: u64,
    counted: u64,
    exits: std::collections::BTreeMap<u32, u64>,
}

impl Drop for State {
    fn drop(&mut self) {
        let Some(stats) = &self.stats else { return };
        let mut exits: Vec<_> = stats.exits.iter().collect();
        exits.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
        let exits: Vec<_> = exits.iter().take(12).map(|(op, n)| format!("{op}:{n}")).collect();
        eprintln!(
            "JIT compiled={} failed={} words={} code_bytes={} compile_ms={:.1} entries={} counted={} exits_by_opcode={}",
            stats.compiled,
            stats.failed,
            stats.words,
            stats.code_bytes,
            stats.compile.as_secs_f64() * 1000.0,
            stats.entries,
            stats.counted,
            exits.join(",")
        );
    }
}

impl State {
    pub fn new(mode: Jit) -> Self {
        Self {
            mode,
            compiler: None,
            stats: std::env::var_os("KAHLUA_JIT_STATS").map(|_| Box::default()),
        }
    }

    fn compile(&mut self, proto: &LoadedProto, executable: &[bool]) -> Option<Code> {
        let started = std::time::Instant::now();
        let compiler = self
            .compiler
            .get_or_insert_with(|| Compiler::new().map(Box::new))
            .as_mut()?;
        let code = compiler.compile(proto, executable);
        if let Some(stats) = &mut self.stats {
            stats.compile += started.elapsed();
            stats.words += proto.code.len() as u64;
            match &code {
                Some(code) => {
                    stats.compiled += 1;
                    stats.code_bytes += code.len as u64;
                }
                None => stats.failed += 1,
            }
        }
        code
    }
}

impl Vm {
    /// Runs the frame's compiled code from `pc`, compiling its prototype first if this makes it hot,
    /// and answers the instruction the code handed back; `None` when there is no code to run.
    pub(super) fn jit_enter(
        &mut self,
        proto: ProtoRef,
        function: FnRef,
        env: crate::TableRef,
        base: usize,
        pc: usize,
    ) -> Option<usize> {
        if self.jit.mode == Jit::Off || self.instruction_limit.is_some() {
            return None;
        }
        let loaded = self.heap.protos.get(proto.into());
        let entry = match loaded.jit.code.get() {
            Some(code) => code.as_ref()?.entry,
            None => {
                if self.jit.mode == Jit::Hot {
                    loaded.jit.tick();
                    if loaded.jit.ticks.get() < HOT {
                        return None;
                    }
                }
                let code = executable(loaded, &self.heap).and_then(|executable| self.jit.compile(loaded, &executable));
                let slot = &self.heap.protos.get(proto.into()).jit;
                slot.code.get_or_init(|| code).as_ref()?.entry
            }
        };
        let registers = self.heap.protos.get(proto.into()).registers;
        if base.checked_add(registers)? > self.stack.len() {
            return None;
        }
        let stack = self.stack.as_mut_ptr();
        let mut frame = Entry {
            remaining: self.remaining,
            interrupt: std::ptr::from_ref(&*self.interrupt),
            stack,
            stack_len: self.stack.len(),
            env: Value::Table(env),
            function,
            co: self.current,
            positive_zero: u8::from(self.dialect.negation_of_zero_is_positive),
            vm: std::ptr::from_mut(self),
        };
        let pc = u32::try_from(pc).ok()?;
        // SAFETY: the code was compiled from this prototype, which names no register at or past
        // `registers` and no constant outside its own; `base + registers` lies within the stack, and
        // nothing the code does or calls changes the stack's length or moves it. `frame` outlives the
        // call, and `self` is not used until it returns.
        let next = unsafe { entry(&mut frame, stack.wrapping_add(base), pc) };
        if let Some(stats) = &mut self.jit.stats {
            stats.entries += 1;
            stats.counted += self.remaining - frame.remaining;
            let word = self.heap.protos.get(proto.into()).code.get(next as usize).copied().unwrap_or(0);
            *stats.exits.entry(op(word)).or_default() += 1;
        }
        self.remaining = frame.remaining;
        Some(next as usize)
    }
}

/// Reads the value compiled code points at.
///
/// # Safety
///
/// `value` points at a register or constant of the running frame.
unsafe fn read(value: *const Value) -> Value {
    // SAFETY: the caller's.
    unsafe { value.read() }
}

/// The state behind an entry, and the entry.
///
/// # Safety
///
/// `entry` is the one `jit_enter` passed to the compiled code now calling.
unsafe fn state<'a>(entry: *mut Entry) -> (&'a mut Vm, &'a Entry) {
    // SAFETY: the caller's; `jit_enter` does not use the state while its code runs.
    unsafe { (&mut *(*entry).vm, &*entry) }
}

/// `GETGLOBAL`, `GETTABLE` and `SELF` where the interpreter's fast path does them: a table that has
/// the key, or has no metatable.
extern "C" fn index(entry: *mut Entry, object: *const Value, key: *const Value, out: *mut Value) -> i32 {
    // SAFETY: compiled code passes its entry and a register or constant for each value.
    let (vm, _) = unsafe { state(entry) };
    let (object, key) = unsafe { (read(object), read(key)) };
    let Value::Table(table) = object else { return 1 };
    let table = vm.heap.tables.get(table.into());
    let value = match key {
        Value::Str(field) => table.field(field, &mut vm.field_slots[field.index as usize % 1024]),
        _ => table.rawget(key),
    };
    if value.is_nil() && table.metatable().is_some() {
        return 1;
    }
    // SAFETY: `out` is a register of the frame.
    unsafe { out.write(value) };
    DONE
}

/// `SETTABLE` where the interpreter's fast path does it: replacing a value the table holds.
extern "C" fn newindex(entry: *mut Entry, table: *const Value, key: *const Value, value: *const Value) -> i32 {
    // SAFETY: compiled code passes its entry and a register or constant for each value.
    let (vm, _) = unsafe { state(entry) };
    let (table, key, value) = unsafe { (read(table), read(key), read(value)) };
    let Value::Table(table) = table else { return 1 };
    if value.is_nil() {
        return 1;
    }
    let at = match key {
        Value::Str(s) => vm.field_slots[s.index as usize % 1024],
        Value::Number(n) if n >= 1.0 => (n as usize) - 1,
        _ => return 1,
    };
    if vm.heap.tables.get_mut(table.into()).replace_at(at, key, value) {
        DONE
    } else {
        1
    }
}

/// `GETUPVAL` of a closed upvalue, or of an open one in the running coroutine.
extern "C" fn upvalue(entry: *mut Entry, index: u32, out: *mut Value) -> i32 {
    // SAFETY: compiled code passes its entry.
    let (vm, entry) = unsafe { state(entry) };
    let closure = vm.heap.closures.get(entry.function.arena_handle());
    let Some(&reference) = closure.upvalues.get(index as usize) else {
        return 1;
    };
    let value = match *vm.heap.upvalues.get(reference.into()) {
        UpValue::Closed(value) => value,
        // SAFETY: `index` is below the stack's length, which cannot change while the code runs.
        UpValue::Open(co, index) if co == entry.co && index < entry.stack_len => unsafe {
            read(entry.stack.add(index))
        },
        UpValue::Open(..) => return 1,
    };
    // SAFETY: `out` is a register of the frame.
    unsafe { out.write(value) };
    DONE
}

/// `LEN` of a table or a string.
extern "C" fn length(entry: *mut Entry, value: *const Value, out: *mut Value) -> i32 {
    // SAFETY: compiled code passes its entry and a register.
    let (vm, _) = unsafe { state(entry) };
    let len = match unsafe { read(value) } {
        Value::Table(t) => vm.heap.tables.get(t.into()).len(),
        Value::Str(s) => vm.heap.strings.get(s.into()).len(),
        _ => return 1,
    };
    // SAFETY: `out` is a register of the frame.
    unsafe { out.write(Value::Number(len as f64)) };
    DONE
}

extern "C" fn pow(x: f64, y: f64) -> f64 {
    kahlua_java::strict::pow(x, y)
}

struct Compiler {
    isa: OwnedTargetIsa,
    context: Context,
    builder: FunctionBuilderContext,
}

impl Compiler {
    fn new() -> Option<Self> {
        let mut flags = settings::builder();
        flags.set("opt_level", "speed").ok()?;
        flags
            .set("enable_verifier", if cfg!(debug_assertions) { "true" } else { "false" })
            .ok()?;
        let isa = cranelift_native::builder()
            .ok()?
            .finish(settings::Flags::new(flags))
            .ok()?;
        Some(Self {
            isa,
            context: Context::new(),
            builder: FunctionBuilderContext::new(),
        })
    }

    fn compile(&mut self, proto: &LoadedProto, executable: &[bool]) -> Option<Code> {
        let pointer = self.isa.pointer_type();
        let call_conv = self.isa.default_call_conv();
        let mut signature = Signature::new(call_conv);
        signature.params.extend([
            AbiParam::new(pointer),
            AbiParam::new(pointer),
            AbiParam::new(types::I32),
        ]);
        signature.returns.push(AbiParam::new(types::I32));
        self.context.clear();
        self.context.func = ir::Function::with_name_signature(UserFuncName::default(), signature);
        let mut emit = Emit::new(
            FunctionBuilder::new(&mut self.context.func, &mut self.builder),
            proto,
            pointer,
            call_conv,
        );
        for (pc, &word) in proto.code.iter().enumerate() {
            emit.instruction(pc, word, executable.get(pc).copied().unwrap_or(false));
        }
        emit.finish(self.isa.frontend_config());
        let compiled = self.context.compile(&*self.isa, &mut ControlPlane::default()).ok()?;
        if !compiled.buffer.relocs().is_empty() {
            return None;
        }
        Code::map(compiled.code_buffer())
    }
}

/// Which words are instructions rather than the data a `SETLIST` or `CLOSURE` carries, as
/// `validate` walks them.
fn executable(proto: &LoadedProto, heap: &crate::heap::Heap) -> Option<Vec<bool>> {
    let mut executable = vec![false; proto.code.len()];
    let mut pc = 0;
    while let Some(&i) = proto.code.get(pc) {
        executable[pc] = true;
        pc += 1;
        match op(i) {
            OP_SETLIST if c(i) == 0 => pc += 1,
            OP_CLOSURE => {
                let child = *proto.children.get(bx(i) as usize)?;
                pc += heap.protos.get(child.into()).upvalues;
            }
            _ => {}
        }
    }
    Some(executable)
}

struct Emit<'a> {
    b: FunctionBuilder<'a>,
    proto: &'a LoadedProto,
    entry: ir::Value,
    regs: ir::Value,
    consts: ir::Value,
    remaining: Variable,
    blocks: Vec<ir::Block>,
    exit: ir::Block,
    pointer: ir::Type,
    flags: MemFlagsData,
    index_sig: ir::SigRef,
    upvalue_sig: ir::SigRef,
    length_sig: ir::SigRef,
    pow_sig: ir::SigRef,
}

impl<'a> Emit<'a> {
    fn new(
        mut b: FunctionBuilder<'a>,
        proto: &'a LoadedProto,
        pointer: ir::Type,
        call_conv: cranelift_codegen::isa::CallConv,
    ) -> Self {
        let flags = MemFlagsData::trusted();
        let start = b.create_block();
        b.append_block_params_for_function_params(start);
        let exit = b.create_block();
        b.append_block_param(exit, types::I32);
        b.set_cold_block(exit);
        let blocks: Vec<_> = proto.code.iter().map(|_| b.create_block()).collect();
        let signature = |params: &[ir::Type], returns: &[ir::Type]| {
            let mut s = Signature::new(call_conv);
            s.params.extend(params.iter().map(|&t| AbiParam::new(t)));
            s.returns.extend(returns.iter().map(|&t| AbiParam::new(t)));
            s
        };
        let index_sig = b.import_signature(signature(&[pointer; 4], &[types::I32]));
        let upvalue_sig = b.import_signature(signature(&[pointer, types::I32, pointer], &[types::I32]));
        let length_sig = b.import_signature(signature(&[pointer; 3], &[types::I32]));
        let pow_sig = b.import_signature(signature(&[types::F64; 2], &[types::F64]));

        b.switch_to_block(start);
        let params = b.block_params(start).to_vec();
        let (entry, regs, pc) = (params[0], params[1], params[2]);
        let remaining = b.declare_var(types::I64);
        let counted = b
            .ins()
            .load(types::I64, flags, entry, offset_of!(Entry, remaining) as i32);
        b.def_var(remaining, counted);
        let consts = b.ins().iconst(pointer, proto.constants.as_ptr() as i64);
        let table: Vec<_> = blocks.iter().map(|&block| b.func.dfg.block_call(block, &[])).collect();
        let default = b.func.dfg.block_call(exit, &[BlockArg::Value(pc)]);
        let jump_table = b.create_jump_table(ir::JumpTableData::new(default, &table));
        b.ins().br_table(pc, jump_table);

        b.switch_to_block(exit);
        let next = b.block_params(exit)[0];
        let counted = b.use_var(remaining);
        b.ins()
            .store(flags, counted, entry, offset_of!(Entry, remaining) as i32);
        b.ins().return_(&[next]);

        Self {
            b,
            proto,
            entry,
            regs,
            consts,
            remaining,
            blocks,
            exit,
            pointer,
            flags,
            index_sig,
            upvalue_sig,
            length_sig,
            pow_sig,
        }
    }

    fn finish(mut self, config: cranelift_codegen::isa::TargetFrontendConfig) {
        self.b.seal_all_blocks();
        self.b.finalize(config);
    }

    /// The register `r` of the frame, as its base and offset.
    fn reg(&self, r: u32) -> (ir::Value, i32) {
        (self.regs, r as i32 * VALUE)
    }

    /// The operand an `RK` field names: a constant or a register.
    fn rk(&self, x: u32) -> (ir::Value, i32) {
        if is_k(x) {
            (self.consts, index_k(x) as i32 * VALUE)
        } else {
            self.reg(x)
        }
    }

    fn address(&mut self, (base, offset): (ir::Value, i32)) -> ir::Value {
        self.b.ins().iadd_imm_s(base, i64::from(offset))
    }

    fn tag(&mut self, (base, offset): (ir::Value, i32)) -> ir::Value {
        self.b.ins().load(types::I8, self.flags, base, offset)
    }

    fn number(&mut self, (base, offset): (ir::Value, i32)) -> ir::Value {
        self.b.ins().load(types::F64, self.flags, base, offset + PAYLOAD)
    }

    fn is(&mut self, tag: ir::Value, which: i64) -> ir::Value {
        self.b.ins().icmp_imm_s(IntCC::Equal, tag, which)
    }

    fn store_number(&mut self, (base, offset): (ir::Value, i32), n: ir::Value) {
        let tag = self.b.ins().iconst(types::I8, NUMBER);
        self.b.ins().store(self.flags, tag, base, offset);
        self.b.ins().store(self.flags, n, base, offset + PAYLOAD);
    }

    fn store_bool(&mut self, (base, offset): (ir::Value, i32), yes: ir::Value) {
        let tag = self.b.ins().iconst(types::I8, BOOL);
        self.b.ins().store(self.flags, tag, base, offset);
        self.b.ins().store(self.flags, yes, base, offset + PAYLOAD);
    }

    fn copy(&mut self, from: (ir::Value, i32), to: (ir::Value, i32)) {
        let low = self.b.ins().load(types::I64, self.flags, from.0, from.1);
        let high = self.b.ins().load(types::I64, self.flags, from.0, from.1 + 8);
        self.b.ins().store(self.flags, low, to.0, to.1);
        self.b.ins().store(self.flags, high, to.0, to.1 + 8);
    }

    /// Whether a value is neither nil nor false, as an `i8` of 0 or 1.
    fn truthy(&mut self, at: (ir::Value, i32)) -> ir::Value {
        let tag = self.tag(at);
        let byte = self.b.ins().load(types::I8, self.flags, at.0, at.1 + PAYLOAD);
        let nil = self.is(tag, NIL);
        let boolean = self.is(tag, BOOL);
        let zero = self.b.ins().icmp_imm_s(IntCC::Equal, byte, 0);
        let false_ = self.b.ins().band(boolean, zero);
        let falsy = self.b.ins().bor(nil, false_);
        self.b.ins().icmp_imm_s(IntCC::Equal, falsy, 0)
    }

    fn pc_const(&mut self, pc: usize) -> ir::Value {
        self.b.ins().iconst(types::I32, i64::from(pc as u32))
    }

    /// Hands instruction `pc` back unless `ok`, and goes on in a fresh block.
    fn guard(&mut self, ok: ir::Value, pc: usize) {
        let next = self.b.create_block();
        let at = self.pc_const(pc);
        self.b.ins().brif(ok, next, &[], self.exit, &[BlockArg::Value(at)]);
        self.b.switch_to_block(next);
    }

    /// Counts the instruction just done.
    fn count(&mut self) {
        let counted = self.b.use_var(self.remaining);
        let counted = self.b.ins().iadd_imm_s(counted, -1);
        self.b.def_var(self.remaining, counted);
    }

    /// The block that runs instruction `pc`, or the exit for a word that is not one.
    fn target(&mut self, pc: usize) -> (ir::Block, Vec<BlockArg>) {
        match self.blocks.get(pc) {
            Some(&block) => (block, Vec::new()),
            None => {
                let at = self.pc_const(pc);
                (self.exit, vec![BlockArg::Value(at)])
            }
        }
    }

    fn goto(&mut self, pc: usize) {
        let (block, args) = self.target(pc);
        self.b.ins().jump(block, &args);
    }

    /// Goes to `yes` when `cond`, else to `no`.
    fn branch(&mut self, cond: ir::Value, yes: usize, no: usize) {
        let (yes, yes_args) = self.target(yes);
        let (no, no_args) = self.target(no);
        self.b.ins().brif(cond, yes, &yes_args, no, &no_args);
    }

    /// Hands a backward jump at `pc` back when an interrupt is asked for, so the interpreter raises it.
    fn interrupt_check(&mut self, pc: usize) {
        let flag = self.b.ins().load(
            self.pointer,
            self.flags,
            self.entry,
            offset_of!(Entry, interrupt) as i32,
        );
        let set = self.b.ins().load(types::I8, self.flags, flag, 0);
        let clear = self.b.ins().icmp_imm_s(IntCC::Equal, set, 0);
        self.guard(clear, pc);
    }

    /// Where a jump at `pc` lands; past the code (or before it) is a word the interpreter reports.
    fn jump_target(pc: usize, offset: i32) -> usize {
        (pc + 1).checked_add_signed(offset as isize).unwrap_or(usize::MAX)
    }

    /// Calls an entry point at `function` and hands instruction `pc` back unless it answers `DONE`.
    fn call(&mut self, pc: usize, signature: ir::SigRef, function: usize, args: &[ir::Value]) {
        let callee = self.b.ins().iconst(self.pointer, function as i64);
        let call = self.b.ins().call_indirect(signature, callee, args);
        let answer = self.b.inst_results(call)[0];
        let done = self.b.ins().icmp_imm_s(IntCC::Equal, answer, i64::from(DONE));
        self.guard(done, pc);
    }

    fn exit_at(&mut self, pc: usize) {
        let at = self.pc_const(pc);
        self.b.ins().jump(self.exit, &[BlockArg::Value(at)]);
    }

    fn instruction(&mut self, pc: usize, i: u32, executable: bool) {
        self.b.switch_to_block(self.blocks[pc]);
        if !executable {
            self.exit_at(pc);
            return;
        }
        let registers = self.proto.registers as u32;
        let constants = self.proto.constants.len() as u32;
        let reg_ok = |r: u32| r < registers;
        let rk_ok = |x: u32| if is_k(x) { index_k(x) < constants } else { x < registers };
        let (a, b, c) = (a(i), b(i), c(i));
        let next = pc + 1;
        match op(i) {
            OP_MOVE if reg_ok(a) && reg_ok(b) => {
                let (from, to) = (self.reg(b), self.reg(a));
                self.copy(from, to);
                self.count();
                self.goto(next);
            }
            OP_LOADK if reg_ok(a) && bx(i) < constants => {
                let from = (self.consts, bx(i) as i32 * VALUE);
                let to = self.reg(a);
                self.copy(from, to);
                self.count();
                self.goto(next);
            }
            OP_LOADBOOL if reg_ok(a) => {
                let yes = self.b.ins().iconst(types::I8, i64::from(b != 0));
                let to = self.reg(a);
                self.store_bool(to, yes);
                self.count();
                self.goto(if c != 0 { pc + 2 } else { next });
            }
            OP_LOADNIL if reg_ok(a) && reg_ok(b) && a <= b => {
                let nil = self.b.ins().iconst(types::I8, NIL);
                for r in a..=b {
                    let (base, offset) = self.reg(r);
                    self.b.ins().store(self.flags, nil, base, offset);
                }
                self.count();
                self.goto(next);
            }
            OP_NOT if reg_ok(a) && reg_ok(b) => {
                let from = self.reg(b);
                let truthy = self.truthy(from);
                let not = self.b.ins().icmp_imm_s(IntCC::Equal, truthy, 0);
                let to = self.reg(a);
                self.store_bool(to, not);
                self.count();
                self.goto(next);
            }
            OP_TEST if reg_ok(a) => {
                let at = self.reg(a);
                let truthy = self.truthy(at);
                // KahluaThread skips the next instruction when the value's truth is `c == 0`.
                let skip = self.b.ins().icmp_imm_s(IntCC::Equal, truthy, i64::from(c == 0));
                self.count();
                self.branch(skip, pc + 2, next);
            }
            OP_TESTSET if reg_ok(a) && reg_ok(b) => {
                let from = self.reg(b);
                let truthy = self.truthy(from);
                let keep = self.b.ins().icmp_imm_s(IntCC::NotEqual, truthy, i64::from(c == 0));
                self.count();
                let set = self.b.create_block();
                let (skip, skip_args) = self.target(pc + 2);
                self.b.ins().brif(keep, set, &[], skip, &skip_args);
                self.b.switch_to_block(set);
                let to = self.reg(a);
                self.copy(from, to);
                self.goto(next);
            }
            OP_JMP => {
                let offset = sbx(i);
                let target = Self::jump_target(pc, offset);
                if offset < 0 {
                    self.interrupt_check(pc);
                }
                self.count();
                self.goto(target);
            }
            OP_ADD..=OP_POW if reg_ok(a) && rk_ok(b) && rk_ok(c) => {
                let (lhs, rhs) = (self.rk(b), self.rk(c));
                let (lt, rt) = (self.tag(lhs), self.tag(rhs));
                let (ln, rn) = (self.is(lt, NUMBER), self.is(rt, NUMBER));
                let both = self.b.ins().band(ln, rn);
                self.guard(both, pc);
                let (x, y) = (self.number(lhs), self.number(rhs));
                let result = match op(i) {
                    OP_ADD => self.b.ins().fadd(x, y),
                    OP_SUB => self.b.ins().fsub(x, y),
                    OP_MUL => self.b.ins().fmul(x, y),
                    OP_DIV => self.b.ins().fdiv(x, y),
                    OP_MOD => {
                        // `x - f64::from((x / y) as i32) * y`, and NaN for a zero divisor.
                        let quotient = self.b.ins().fdiv(x, y);
                        let whole = self.b.ins().fcvt_to_sint_sat(types::I32, quotient);
                        let whole = self.b.ins().fcvt_from_sint(types::F64, whole);
                        let product = self.b.ins().fmul(whole, y);
                        let rest = self.b.ins().fsub(x, product);
                        let zero = self.b.ins().f64const(0.0);
                        let by_zero = self.b.ins().fcmp(FloatCC::Equal, y, zero);
                        let nan = self.b.ins().f64const(f64::NAN);
                        self.b.ins().select(by_zero, nan, rest)
                    }
                    _ => {
                        let callee = self.b.ins().iconst(self.pointer, pow as *const () as i64);
                        let call = self.b.ins().call_indirect(self.pow_sig, callee, &[x, y]);
                        self.b.inst_results(call)[0]
                    }
                };
                let to = self.reg(a);
                self.store_number(to, result);
                self.count();
                self.goto(next);
            }
            OP_UNM if reg_ok(a) && reg_ok(b) => {
                let from = self.reg(b);
                let tag = self.tag(from);
                let number = self.is(tag, NUMBER);
                self.guard(number, pc);
                let x = self.number(from);
                let negated = self.b.ins().fneg(x);
                let zero = self.b.ins().f64const(0.0);
                let is_zero = self.b.ins().fcmp(FloatCC::Equal, x, zero);
                let positive = self.b.ins().load(
                    types::I8,
                    self.flags,
                    self.entry,
                    offset_of!(Entry, positive_zero) as i32,
                );
                let positive = self.b.ins().icmp_imm_s(IntCC::NotEqual, positive, 0);
                let keep_positive = self.b.ins().band(is_zero, positive);
                let result = self.b.ins().select(keep_positive, zero, negated);
                let to = self.reg(a);
                self.store_number(to, result);
                self.count();
                self.goto(next);
            }
            OP_EQ | OP_LT | OP_LE if rk_ok(b) && rk_ok(c) => {
                let opcode = op(i);
                let (lhs, rhs) = (self.rk(b), self.rk(c));
                let (lt, rt) = (self.tag(lhs), self.tag(rhs));
                let (ln, rn) = (self.is(lt, NUMBER), self.is(rt, NUMBER));
                let numbers = self.b.ins().band(ln, rn);
                let decided = self.b.create_block();
                self.b.append_block_param(decided, types::I8);
                let compare = self.b.create_block();
                let other = self.b.create_block();
                self.b.ins().brif(numbers, compare, &[], other, &[]);

                self.b.switch_to_block(compare);
                let (x, y) = (self.number(lhs), self.number(rhs));
                let cc = match opcode {
                    OP_EQ => FloatCC::Equal,
                    OP_LT => FloatCC::LessThan,
                    _ => FloatCC::LessThanOrEqual,
                };
                let yes = self.b.ins().fcmp(cc, x, y);
                self.b.ins().jump(decided, &[BlockArg::Value(yes)]);

                self.b.switch_to_block(other);
                if opcode == OP_EQ {
                    // Against nil: equal when both are. Between strings: equal when the same string.
                    let (lnil, rnil) = (self.is(lt, NIL), self.is(rt, NIL));
                    let any_nil = self.b.ins().bor(lnil, rnil);
                    let nil_case = self.b.create_block();
                    let string_case = self.b.create_block();
                    self.b.ins().brif(any_nil, nil_case, &[], string_case, &[]);

                    self.b.switch_to_block(nil_case);
                    let both_nil = self.b.ins().band(lnil, rnil);
                    self.b.ins().jump(decided, &[BlockArg::Value(both_nil)]);

                    self.b.switch_to_block(string_case);
                    let (ls, rs) = (self.is(lt, STR), self.is(rt, STR));
                    let strings = self.b.ins().band(ls, rs);
                    self.guard(strings, pc);
                    let x = self.b.ins().load(types::I32, self.flags, lhs.0, lhs.1 + PAYLOAD);
                    let y = self.b.ins().load(types::I32, self.flags, rhs.0, rhs.1 + PAYLOAD);
                    let same = self.b.ins().icmp(IntCC::Equal, x, y);
                    self.b.ins().jump(decided, &[BlockArg::Value(same)]);
                } else {
                    self.exit_at(pc);
                }

                self.b.switch_to_block(decided);
                let yes = self.b.block_params(decided)[0];
                // KahluaThread skips the next instruction when the comparison's answer is `a == 0`.
                let skip = self.b.ins().icmp_imm_s(IntCC::Equal, yes, i64::from(a == 0));
                self.count();
                self.branch(skip, pc + 2, next);
            }
            OP_FORPREP if reg_ok(a + 3) => {
                let offset = sbx(i);
                let target = Self::jump_target(pc, offset);
                let (iter, step) = (self.reg(a), self.reg(a + 2));
                let (it, st) = (self.tag(iter), self.tag(step));
                let (itn, stn) = (self.is(it, NUMBER), self.is(st, NUMBER));
                let both = self.b.ins().band(itn, stn);
                self.guard(both, pc);
                if offset < 0 {
                    self.interrupt_check(pc);
                }
                let (x, s) = (self.number(iter), self.number(step));
                let start = self.b.ins().fsub(x, s);
                let payload = (iter.0, iter.1 + PAYLOAD);
                self.b.ins().store(self.flags, start, payload.0, payload.1);
                self.count();
                self.goto(target);
            }
            OP_FORLOOP if reg_ok(a + 3) => {
                let offset = sbx(i);
                let target = Self::jump_target(pc, offset);
                let (iter, end, step) = (self.reg(a), self.reg(a + 1), self.reg(a + 2));
                let (it, et, st) = (self.tag(iter), self.tag(end), self.tag(step));
                let (itn, etn, stn) = (self.is(it, NUMBER), self.is(et, NUMBER), self.is(st, NUMBER));
                let two = self.b.ins().band(itn, etn);
                let all = self.b.ins().band(two, stn);
                self.guard(all, pc);
                let (x, limit, s) = (self.number(iter), self.number(end), self.number(step));
                let next_value = self.b.ins().fadd(x, s);
                let zero = self.b.ins().f64const(0.0);
                let up = self.b.ins().fcmp(FloatCC::GreaterThan, s, zero);
                let below = self.b.ins().fcmp(FloatCC::LessThanOrEqual, next_value, limit);
                let above = self.b.ins().fcmp(FloatCC::GreaterThanOrEqual, next_value, limit);
                let go_on = self.b.ins().select(up, below, above);
                // The loop's end clears registers to the stack's top: the interpreter does that.
                self.guard(go_on, pc);
                if offset < 0 {
                    self.interrupt_check(pc);
                }
                self.b.ins().store(self.flags, next_value, iter.0, iter.1 + PAYLOAD);
                let var = self.reg(a + 3);
                self.store_number(var, next_value);
                self.count();
                self.goto(target);
            }
            OP_GETGLOBAL if reg_ok(a) && bx(i) < constants => {
                let env = self.b.ins().iadd_imm_s(self.entry, offset_of!(Entry, env) as i64);
                let key = self.address((self.consts, bx(i) as i32 * VALUE));
                let out = self.address(self.reg(a));
                self.call(
                    pc,
                    self.index_sig,
                    index as *const () as usize,
                    &[self.entry, env, key, out],
                );
                self.count();
                self.goto(next);
            }
            OP_GETTABLE if reg_ok(a) && reg_ok(b) && rk_ok(c) => {
                let object = self.address(self.reg(b));
                let key = self.address(self.rk(c));
                let out = self.address(self.reg(a));
                self.call(
                    pc,
                    self.index_sig,
                    index as *const () as usize,
                    &[self.entry, object, key, out],
                );
                self.count();
                self.goto(next);
            }
            OP_SELF if reg_ok(a + 1) && reg_ok(b) && rk_ok(c) => {
                // R(A+1) gets the object as it was before R(A) is written, which may be R(B) itself.
                let object = self.reg(b);
                let low = self.b.ins().load(types::I64, self.flags, object.0, object.1);
                let high = self.b.ins().load(types::I64, self.flags, object.0, object.1 + 8);
                let object_at = self.address(object);
                let key = self.address(self.rk(c));
                let out = self.address(self.reg(a));
                self.call(
                    pc,
                    self.index_sig,
                    index as *const () as usize,
                    &[self.entry, object_at, key, out],
                );
                let (base, offset) = self.reg(a + 1);
                self.b.ins().store(self.flags, low, base, offset);
                self.b.ins().store(self.flags, high, base, offset + 8);
                self.count();
                self.goto(next);
            }
            OP_SETTABLE if reg_ok(a) && rk_ok(b) && rk_ok(c) => {
                let table = self.address(self.reg(a));
                let key = self.address(self.rk(b));
                let value = self.address(self.rk(c));
                self.call(
                    pc,
                    self.index_sig,
                    newindex as *const () as usize,
                    &[self.entry, table, key, value],
                );
                self.count();
                self.goto(next);
            }
            OP_GETUPVAL if reg_ok(a) => {
                let which = self.b.ins().iconst(types::I32, i64::from(b));
                let out = self.address(self.reg(a));
                self.call(
                    pc,
                    self.upvalue_sig,
                    upvalue as *const () as usize,
                    &[self.entry, which, out],
                );
                self.count();
                self.goto(next);
            }
            OP_LEN if reg_ok(a) && reg_ok(b) => {
                let value = self.address(self.reg(b));
                let out = self.address(self.reg(a));
                self.call(
                    pc,
                    self.length_sig,
                    length as *const () as usize,
                    &[self.entry, value, out],
                );
                self.count();
                self.goto(next);
            }
            _ => self.exit_at(pc),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The layout compiled code reads values with.
    #[test]
    fn value_layout() {
        let tag = |value: &Value| unsafe { std::ptr::from_ref(value).cast::<u8>().read() };
        assert_eq!(i64::from(tag(&Value::Nil)), NIL);
        assert_eq!(i64::from(tag(&Value::Bool(true))), BOOL);
        assert_eq!(i64::from(tag(&Value::Number(1.0))), NUMBER);
        let number = Value::Number(2.5);
        let payload = unsafe {
            std::ptr::from_ref(&number)
                .cast::<u8>()
                .add(PAYLOAD as usize)
                .cast::<f64>()
                .read()
        };
        assert_eq!(payload, 2.5);
        let yes = Value::Bool(true);
        assert_eq!(
            unsafe { std::ptr::from_ref(&yes).cast::<u8>().add(PAYLOAD as usize).read() },
            1
        );
        assert_eq!(VALUE, 16);
    }
}
