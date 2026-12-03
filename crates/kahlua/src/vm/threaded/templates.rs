//! Link leaf x86-64 instruction templates into the same dispatch tape as Rust
//! handlers. A type guard transfers to the original handler with its budget
//! intact. No template allocates, calls out, or retains a register pointer.
use std::{collections::BTreeMap, ffi::c_void, ops::Range, ptr::NonNull};

use kahlua_compiler::opcode::*;

use super::{ActiveRegisters, Address, Context, Handler, Instruction};
use crate::{Value, heap::Arena, value::ProtoRef, vm::LoadedProto};

// SAFETY: these are the Linux LP64 libc signatures.
unsafe extern "C" {
    fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut c_void;
    fn mprotect(addr: *mut c_void, len: usize, prot: i32) -> i32;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
    fn getpagesize() -> i32;
}

const CODE_LIMIT: usize = 8 * 1024 * 1024;
const READ_WRITE: i32 = 3;
const READ_EXECUTE: i32 = 5;

#[derive(Default)]
pub(crate) struct CodeArena {
    mapping: Option<Mapping>,
    disabled: bool,
}

struct Mapping {
    base: NonNull<u8>,
    page: usize,
    free: Vec<Range<usize>>,
    batches: BTreeMap<usize, Batch>,
}

struct Batch {
    end: usize,
    marked: bool,
}

// SAFETY: a VM owns its mapping, tapes and collector. Moving the owning VM
// between threads moves all access to the mapping with it.
unsafe impl Send for Mapping {}

impl Mapping {
    fn new() -> Option<Self> {
        // SAFETY: getpagesize has no arguments or caller preconditions.
        let page = usize::try_from(unsafe { getpagesize() }).ok()?;
        if !page.is_power_of_two() || CODE_LIMIT % page != 0 {
            return None;
        }
        // SAFETY: reserve a private anonymous range with no permissions.
        // Neither the kernel-selected address nor the range overlaps existing mappings.
        let address = unsafe { mmap(std::ptr::null_mut(), CODE_LIMIT, 0, 0x22, -1, 0) };
        if address as isize == -1 {
            return None;
        }
        let Some(base) = NonNull::new(address.cast::<u8>()) else {
            // SAFETY: a successful address-zero mapping still owns this range.
            unsafe { munmap(address, CODE_LIMIT) };
            return None;
        };
        debug_assert_eq!(base.as_ptr().addr() % page, 0);
        Some(Self {
            base,
            page,
            free: std::iter::once(0..CODE_LIMIT).collect(),
            batches: BTreeMap::new(),
        })
    }

    fn publish(&mut self, bytes: &[u8]) -> Option<(usize, *const u8)> {
        let len = bytes.len().checked_next_multiple_of(self.page)?;
        let slot = self.free.iter_mut().find(|range| range.len() >= len)?;
        let start = slot.start;
        let end = start + len;
        debug_assert_ne!(len, 0);
        debug_assert_eq!(start % self.page, 0);
        debug_assert!(
            end <= CODE_LIMIT
                && self
                    .batches
                    .range(..end)
                    .next_back()
                    .is_none_or(|(_, batch)| batch.end <= start)
        );
        let address = self.base.as_ptr().wrapping_add(start);
        // SAFETY: the page-aligned range belongs to the mapping and has no
        // live tape entries. Make it writable before copying new code.
        if unsafe { mprotect(address.cast(), len, READ_WRITE) } != 0 {
            return None;
        }
        // SAFETY: the writable range covers all bytes, and mmap storage is
        // separate from the staging vector.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), address, bytes.len()) };
        // SAFETY: the same pages are still owned. Publish the entry addresses
        // only after the range is executable and read-only.
        if unsafe { mprotect(address.cast(), len, READ_EXECUTE) } != 0 {
            return None;
        }
        slot.start = end;
        self.batches.insert(start, Batch { end, marked: false });
        Some((start, address))
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        debug_assert_eq!(self.base.as_ptr().addr() % self.page, 0);
        // SAFETY: a VM owns this exact range and no execution is in flight
        // when the VM drops.
        unsafe { munmap(self.base.as_ptr().cast(), CODE_LIMIT) };
    }
}

#[derive(Default)]
pub(in crate::vm) struct PendingCode {
    bytes: Vec<u8>,
    entries: Vec<(ProtoRef, Vec<Option<usize>>)>,
}

impl PendingCode {
    pub(in crate::vm) fn stage(
        &mut self,
        checked: crate::vm::validate::Validated<'_>,
        loaded: &LoadedProto,
        capacity: usize,
    ) -> Option<Vec<Option<usize>>> {
        let tape = loaded.code.native_tape()?;
        if self.bytes.len() >= capacity {
            return None;
        }
        let (bytes, mut starts) = emit(checked, &loaded.constants, tape)?;
        let start = self.bytes.len();
        if bytes.len() > capacity - start {
            return None;
        }
        for entry in starts.iter_mut().flatten() {
            *entry += start;
        }
        self.bytes.extend(bytes);
        Some(starts)
    }

    pub(in crate::vm) fn register(&mut self, proto: ProtoRef, starts: Vec<Option<usize>>) {
        self.entries.push((proto, starts));
    }
}

impl CodeArena {
    pub(in crate::vm) fn capacity(&self) -> usize {
        if self.disabled {
            return 0;
        }
        self.mapping.as_ref().map_or(CODE_LIMIT, |mapping| {
            mapping.free.iter().map(Range::len).max().unwrap_or(0)
        })
    }

    pub(in crate::vm) fn publish(&mut self, pending: PendingCode, protos: &mut Arena<LoadedProto>) {
        if pending.bytes.is_empty() || self.disabled {
            return;
        }
        if self.mapping.is_none() {
            self.mapping = Mapping::new();
            if self.mapping.is_none() {
                self.disabled = true;
                return;
            }
        }
        let Some((batch, address)) = self.mapping.as_mut().unwrap().publish(&pending.bytes) else {
            return;
        };
        for (proto, entries) in pending.entries {
            let tape = protos.get_mut(proto.into()).code.publish_native(batch);
            debug_assert_eq!(entries.len(), tape.len());
            for (inst, entry) in tape.iter_mut().zip(entries) {
                if let Some(offset) = entry {
                    debug_assert!(offset < pending.bytes.len());
                    // SAFETY: the emitter marked a SysV x86-64 handler entry,
                    // and the arena keeps this RX batch while the tape is live.
                    inst.run = unsafe { std::mem::transmute::<*const u8, Handler>(address.wrapping_add(offset)) };
                }
            }
        }
    }

    pub(crate) fn mark(&mut self, proto: &LoadedProto) {
        if let Some(batch) = proto.code.native_image() {
            self.mapping.as_mut().unwrap().batches.get_mut(&batch).unwrap().marked = true;
        }
    }

    pub(crate) fn sweep(&mut self) {
        let Some(mapping) = &mut self.mapping else { return };
        let old_count = mapping.batches.len();
        mapping.batches.retain(|&start, batch| {
            if std::mem::take(&mut batch.marked) {
                true
            } else {
                mapping.free.push(start..batch.end);
                false
            }
        });
        if mapping.batches.len() == old_count {
            return;
        }
        mapping.free.sort_unstable_by_key(|range| range.start);
        let mut end = 0;
        for at in 0..mapping.free.len() {
            let range = mapping.free[at].clone();
            if end > 0 && mapping.free[end - 1].end == range.start {
                mapping.free[end - 1].end = range.end;
            } else {
                mapping.free[end] = range;
                end += 1;
            }
        }
        mapping.free.truncate(end);
    }
}

#[cfg(debug_assertions)]
extern "C-unwind" fn stale_view(_: &mut Context<'_>, _: &mut ActiveRegisters<'_>, _: &Instruction, _: u32) {
    panic!("stale table read cache entry");
}

extern "C-unwind" fn exhausted(cx: &mut Context<'_>, _: &mut ActiveRegisters<'_>, inst: &Instruction, left: u32) {
    debug_assert_eq!(left, 0);
    cx.left = 0;
    cx.end = super::End::More(Address::of(inst).index(cx));
}

#[derive(Clone, Copy)]
struct Link {
    displacement: usize,
    target: usize,
}

struct SideExit {
    pc: usize,
    refund: u8,
    branches: Vec<usize>,
    short_budget: bool,
}

struct Emitter<'a> {
    bytes: Vec<u8>,
    tape: &'a [Instruction],
    constants: &'a [Value],
    starts: Vec<Option<usize>>,
    known_numbers: [bool; 256],
    accumulator: Option<u32>,
    links: Vec<Link>,
    exits: Vec<SideExit>,
    stops: Vec<usize>,
}

impl Emitter<'_> {
    fn put(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    fn imm32(&mut self, n: i32) {
        self.put(&n.to_le_bytes());
    }

    fn addr(&mut self, ptr: usize) {
        self.put(&ptr.to_le_bytes());
    }

    fn rel32(&mut self, opcode: &[u8]) -> usize {
        self.put(opcode);
        let pos = self.bytes.len();
        self.imm32(0);
        pos
    }

    fn patch(&mut self, pos: usize, target: usize) {
        let distance = i32::try_from(target as isize - (pos + 4) as isize).expect("bounded template image");
        self.bytes[pos..pos + 4].copy_from_slice(&distance.to_le_bytes());
    }

    // rdi = context, rsi = register file, rdx = instruction, ecx = budget.
    // r8 holds the current register bank across consecutive native operations.
    fn instruction_arg(&mut self, pc: usize) {
        self.put(&[0x48, 0x8b, 0x97]); // mov rdx, [rdi + origin]
        self.imm32(std::mem::offset_of!(Context<'_>, origin) as i32);
        self.put(&[0x48, 0x81, 0xc2]); // add rdx, byte offset in current tape
        self.imm32((pc * size_of::<Instruction>()) as i32);
    }

    fn tail(&mut self, handler: Handler) {
        self.put(&[0x48, 0xb8]); // movabs rax, handler
        self.addr(handler as usize);
        self.put(&[0xff, 0xe0]); // jmp rax
    }

    fn edge(&mut self, target: usize) {
        if self.starts[target].is_some() {
            let displacement = self.rel32(&[0xe9]);
            self.links.push(Link { displacement, target });
        } else {
            self.instruction_arg(target);
            self.stop_if_empty();
            self.put(&[0xff, 0x22]); // jmp [rdx]
        }
    }

    #[cfg(debug_assertions)]
    fn assert_generation(&mut self, pc: usize) {
        let equal = self.rel32(&[0x0f, 0x84]);
        self.instruction_arg(pc);
        self.tail(stale_view);
        self.patch(equal, self.bytes.len());
    }

    fn stop_if_empty(&mut self) {
        self.put(&[0x85, 0xc9]); // test ecx, ecx
        let stop = self.rel32(&[0x0f, 0x84]); // jz
        self.stops.push(stop);
    }

    fn displacement(reg: u32) -> i32 {
        i32::try_from(reg * size_of::<Value>() as u32).unwrap()
    }

    fn tag(&mut self, register: u32, tag: u8) {
        self.put(&[0x41, 0x80, 0xb8]); // cmp byte [r8 + disp32], imm8
        self.imm32(Self::displacement(register));
        self.bytes.push(tag);
    }

    fn write_tag(&mut self, register: u32, byte: i32, tag: u8) {
        self.put(&[0x41, 0xc6, 0x80]); // mov byte [r8 + disp32], imm8
        self.imm32(Self::displacement(register) + byte);
        self.bytes.push(tag);
    }

    fn backedge(&mut self, misses: &mut Vec<usize>) {
        self.put(&[0x80, 0xbf]); // cmp byte [rdi + limited],0
        self.imm32(std::mem::offset_of!(Context<'_>, limited) as i32);
        self.bytes.push(0);
        misses.push(self.rel32(&[0x0f, 0x85]));
        self.put(&[0x48, 0x8b, 0x87]);
        self.imm32(std::mem::offset_of!(Context<'_>, interrupt) as i32);
        // An x86 byte load is atomic and supplies Rust's relaxed flag read.
        self.put(&[0x80, 0x38, 0]);
        misses.push(self.rel32(&[0x0f, 0x85]));
    }

    fn number(&mut self, rk: u32, xmm: u8, misses: &mut Vec<usize>) {
        if is_k(rk) {
            self.put(&[0x48, 0x8b, 0x87]); // mov rax, [rdi + literals]
            self.imm32(std::mem::offset_of!(Context<'_>, literals) as i32);
            self.put(&[0xf2, 0x0f, 0x10, 0x80 | xmm << 3]); // movsd xmm, [rax + disp32]
            self.imm32(Self::displacement(index_k(rk)) + 8);
        } else {
            if !self.known_numbers[rk as usize] {
                self.tag(rk, 2);
                misses.push(self.rel32(&[0x0f, 0x85]));
                self.known_numbers[rk as usize] = true;
            }
            if xmm == 0 && self.accumulator == Some(rk) {
                return;
            }
            self.put(&[0xf2, 0x41, 0x0f, 0x10, 0x80 | xmm << 3]); // movsd xmm, [r8 + disp32]
            self.imm32(Self::displacement(rk) + 8);
        }
    }

    fn block(&mut self, start: usize, end: usize, words: &[u32]) {
        self.starts[start] = Some(self.bytes.len());
        let count = (end - start) as u8;
        self.put(&[0x83, 0xe9, count]); // sub ecx, count
        let shortage = self.rel32(&[0x0f, 0x82]); // jb
        self.exits.push(SideExit {
            pc: start,
            refund: count,
            branches: vec![shortage],
            short_budget: true,
        });
        self.known_numbers.fill(false);
        self.accumulator = None;
        let mut exits = Vec::new();
        let mut next = end;
        for (pc, &word) in (start..end).zip(&words[start..end]) {
            next = self.operation(pc, word, &mut exits);
        }
        if next != end || self.starts[end].is_none() {
            self.edge(next);
        }
        for (pc, branches) in exits {
            self.exits.push(SideExit {
                pc,
                refund: (end - pc) as u8,
                branches,
                short_budget: false,
            });
        }
    }

    fn finish(&mut self, blocks: &[(usize, usize)]) {
        for link in std::mem::take(&mut self.links) {
            self.patch(link.displacement, self.starts[link.target].unwrap());
        }
        for exit in std::mem::take(&mut self.exits) {
            for branch in exit.branches {
                self.patch(branch, self.bytes.len());
            }
            self.put(&[0x83, 0xc1, exit.refund]);
            self.instruction_arg(exit.pc);
            if exit.short_budget {
                self.stop_if_empty();
            }
            self.tail(self.tape[exit.pc].run);
        }
        for stop in std::mem::take(&mut self.stops) {
            self.patch(stop, self.bytes.len());
        }
        self.tail(exhausted);
        for &(start, _) in blocks {
            let body = self.starts[start].unwrap();
            self.starts[start] = Some(self.bytes.len());
            self.put(&[0xf3, 0x0f, 0x1e, 0xfa]); // endbr64
            self.put(&[0x4c, 0x8b, 0x86]); // mov r8,[rsi + current]
            self.imm32(ActiveRegisters::CURRENT_OFFSET as i32);
            let jump = self.rel32(&[0xe9]);
            self.patch(jump, body);
        }
    }

    fn operation(&mut self, pc: usize, word: u32, exits: &mut Vec<(usize, Vec<usize>)>) -> usize {
        let (ra, rb, rc) = (a(word), b(word), c(word));
        let mut misses = Vec::new();
        let mut next = pc + 1;
        match op(word) {
            OP_MOVE | OP_LOADK => {
                if op(word) == OP_MOVE {
                    self.put(&[0xf3, 0x41, 0x0f, 0x6f, 0x80]); // movdqu xmm0, [r8 + disp32]
                    self.imm32(Self::displacement(rb));
                } else {
                    self.put(&[0x48, 0x8b, 0x87]); // mov rax, [rdi + literals]
                    self.imm32(std::mem::offset_of!(Context<'_>, literals) as i32);
                    self.put(&[0xf3, 0x0f, 0x6f, 0x80]); // movdqu xmm0, [rax + disp32]
                    self.imm32(Self::displacement(bx(word)));
                }
                self.put(&[0xf3, 0x41, 0x0f, 0x7f, 0x80]);
                self.imm32(Self::displacement(ra));
            }
            OP_LOADBOOL => {
                self.write_tag(ra, 1, u8::from(rb != 0));
                self.write_tag(ra, 0, 1);
                next += usize::from(rc != 0);
            }
            OP_LOADNIL => {
                for register in ra..=rb {
                    self.write_tag(register, 0, 0);
                }
            }
            OP_ADD..=OP_DIV => {
                self.number(rb, 0, &mut misses);
                self.number(rc, 1, &mut misses);
                let arithmetic = [0x58, 0x5c, 0x59, 0x5e][(op(word) - OP_ADD) as usize];
                self.put(&[0xf2, 0x0f, arithmetic, 0xc1]);
                // Let the reference arithmetic choose the NaN payload.
                self.put(&[0x66, 0x0f, 0x2e, 0xc0]);
                misses.push(self.rel32(&[0x0f, 0x8a]));
                self.put(&[0xf2, 0x0f, 0x58, 0x87]); // addsd xmm0, [rdi + zero]
                self.imm32(std::mem::offset_of!(Context<'_>, zero) as i32);
                self.put(&[0xf2, 0x41, 0x0f, 0x11, 0x80]);
                self.imm32(Self::displacement(ra) + 8);
                if !self.known_numbers[ra as usize] {
                    self.write_tag(ra, 0, 2);
                }
            }
            OP_GETGLOBAL | OP_GETTABLE => {
                if op(word) == OP_GETGLOBAL {
                    self.put(&[0x8b, 0x87]); // mov eax, [rdi + env]
                    self.imm32(std::mem::offset_of!(Context<'_>, env) as i32);
                } else {
                    self.tag(rb, 4);
                    misses.push(self.rel32(&[0x0f, 0x85]));
                    self.put(&[0x41, 0x8b, 0x80]); // mov eax, table index
                    self.imm32(Self::displacement(rb) + 4);
                }
                let mut dense_hit = None;
                if op(word) == OP_GETTABLE && !is_k(rc) {
                    self.tag(rc, 2);
                    let string = self.rel32(&[0x0f, 0x85]);
                    let [valid, views, index, values, len] = super::TableReads::LAYOUT;
                    let tables = std::mem::offset_of!(Context<'_>, tables);
                    self.put(&[0x41, 0x89, 0xc1, 0x41, 0x83, 0xe1, 7]);
                    self.put(&[0x44, 0x0f, 0xb6, 0x9f]);
                    self.imm32((tables + valid) as i32);
                    self.put(&[0x45, 0x0f, 0xa3, 0xcb]); // bt r11d,r9d
                    misses.push(self.rel32(&[0x0f, 0x83])); // bit clear
                    self.put(&[0x41, 0xc1, 0xe1, 5]);
                    self.put(&[0x4e, 0x8d, 0x94, 0x0f]); // lea r10, [rdi+r9+views]
                    self.imm32((tables + views) as i32);
                    self.put(&[0x41, 0x39, 0x42, index as u8]);
                    misses.push(self.rel32(&[0x0f, 0x85]));
                    #[cfg(debug_assertions)]
                    {
                        self.put(&[0x45, 0x8b, 0x98]); // mov r11d, table generation
                        self.imm32(Self::displacement(rb) + 8);
                        self.put(&[0x45, 0x39, 0x5a, 4]); // cmp [r10 + generation], r11d
                        self.assert_generation(pc);
                    }
                    self.put(&[0xf2, 0x41, 0x0f, 0x10, 0x80]);
                    self.imm32(Self::displacement(rc) + 8);
                    self.put(&[0xf2, 0x0f, 0x2c, 0xc0]); // cvttsd2si eax,xmm0
                    self.put(&[0x85, 0xc0]);
                    misses.push(self.rel32(&[0x0f, 0x8e])); // signed <= 0 (includes overflow and NaN)
                    self.put(&[0xf2, 0x0f, 0x2a, 0xc8, 0x66, 0x0f, 0x2e, 0xc1]); // cvtsi2sd xmm1,eax; ucomisd
                    misses.push(self.rel32(&[0x0f, 0x85]));
                    self.put(&[0xff, 0xc8, 0x49, 0x3b, 0x42, len as u8]);
                    misses.push(self.rel32(&[0x0f, 0x83])); // index >= len
                    self.put(&[0x4d, 0x8b, 0x52, values as u8, 0x48, 0xc1, 0xe0, 4]);
                    self.put(&[0xf3, 0x41, 0x0f, 0x6f, 0x04, 0x02]); // movdqu xmm0, [r10 + rax]
                    dense_hit = Some(self.rel32(&[0xe9]));
                    self.patch(string, self.bytes.len());
                }
                if op(word) == OP_GETGLOBAL || is_k(rc) {
                    let index = if op(word) == OP_GETGLOBAL {
                        bx(word)
                    } else {
                        index_k(rc)
                    };
                    let Value::Str(key) = self.constants[index as usize] else {
                        unreachable!()
                    };
                    self.put(&[0x41, 0xbb]); // mov r11d, key
                    self.imm32(key.index as i32);
                } else {
                    self.tag(rc, 3);
                    misses.push(self.rel32(&[0x0f, 0x85]));
                    self.put(&[0x45, 0x8b, 0x98]); // mov r11d, string index
                    self.imm32(Self::displacement(rc) + 4);
                }
                self.put(&[0x44, 0x6b, 0xc8, 31]); // imul r9d, eax, 31
                self.put(&[0x45, 0x31, 0xd9]); // xor r9d, r11d
                self.put(&[0x41, 0x81, 0xe1]);
                self.imm32((crate::table::FIELD_CACHE_SIZE - 1) as i32);
                self.put(&[0x41, 0xc1, 0xe1, 5]); // shl r9d, 5
                self.put(&[0x4c, 0x8b, 0x97]); // mov r10, [rdi + cache]
                self.imm32(std::mem::offset_of!(Context<'_>, field_values) as i32);
                self.put(&[0x4d, 0x01, 0xca]); // add r10, r9
                self.put(&[0x41, 0x39, 0x42, 4]); // cmp [r10+4], eax
                misses.push(self.rel32(&[0x0f, 0x85]));
                self.put(&[0x45, 0x39, 0x1a]); // cmp [r10], r11d
                misses.push(self.rel32(&[0x0f, 0x85]));
                self.put(&[0x44, 0x8b, 0x9f]);
                self.imm32(std::mem::offset_of!(Context<'_>, field_epoch) as i32);
                self.put(&[0x45, 0x39, 0x5a, 24]); // cmp [r10+epoch], r11d
                misses.push(self.rel32(&[0x0f, 0x85]));
                #[cfg(debug_assertions)]
                {
                    if op(word) == OP_GETGLOBAL {
                        self.put(&[0x44, 0x8b, 0x9f]);
                        self.imm32((std::mem::offset_of!(Context<'_>, env) + 4) as i32);
                    } else {
                        self.put(&[0x45, 0x8b, 0x98]);
                        self.imm32(Self::displacement(rb) + 8);
                    }
                    self.put(&[0x45, 0x39, 0x5a, 28]); // cmp [r10 + generation], r11d
                    self.assert_generation(pc);
                }
                self.put(&[0xf3, 0x41, 0x0f, 0x6f, 0x42, 8]); // movdqu xmm0, [r10+8]
                if let Some(hit) = dense_hit {
                    self.patch(hit, self.bytes.len());
                }
                self.put(&[0xf3, 0x41, 0x0f, 0x7f, 0x80]);
                self.imm32(Self::displacement(ra));
            }
            OP_LT | OP_LE => {
                self.number(rb, 0, &mut misses);
                self.number(rc, 1, &mut misses);
                self.put(&[0x66, 0x0f, 0x2e, 0xc8]); // ucomisd xmm1, xmm0
                // Above and above-or-equal both exclude unordered.
                let yes = self.rel32(&[0x0f, if op(word) == OP_LT { 0x87 } else { 0x83 }]);
                self.edge(next + usize::from(ra != 0));
                self.patch(yes, self.bytes.len());
                next += usize::from(ra == 0);
            }
            OP_JMP | OP_FORPREP | OP_FORLOOP => {
                if sbx(word) < 0 {
                    self.backedge(&mut misses);
                }
                if op(word) != OP_JMP {
                    self.number(ra, 0, &mut misses);
                    self.number(ra + 2, 1, &mut misses);
                    if op(word) == OP_FORLOOP {
                        self.number(ra + 1, 2, &mut misses);
                        self.put(&[0xf2, 0x0f, 0x58, 0xc1]); // addsd xmm0,xmm1
                        self.put(&[0x66, 0x0f, 0xef, 0xdb, 0x66, 0x0f, 0x2e, 0xcb]); // step > 0?
                        let positive = self.rel32(&[0x0f, 0x87]);
                        self.put(&[0x66, 0x0f, 0x2e, 0xc2]); // iter >= end
                        misses.push(self.rel32(&[0x0f, 0x82]));
                        let taking = self.rel32(&[0xe9]);
                        self.patch(positive, self.bytes.len());
                        self.put(&[0x66, 0x0f, 0x2e, 0xd0]); // end >= iter
                        misses.push(self.rel32(&[0x0f, 0x82]));
                        self.patch(taking, self.bytes.len());
                        self.put(&[0xf2, 0x41, 0x0f, 0x11, 0x80]);
                        self.imm32(Self::displacement(ra + 3) + 8);
                        self.write_tag(ra + 3, 0, 2);
                    } else {
                        self.put(&[0xf2, 0x0f, 0x5c, 0xc1, 0x66, 0x0f, 0x2e, 0xc0]);
                        misses.push(self.rel32(&[0x0f, 0x8a]));
                    }
                    self.put(&[0xf2, 0x41, 0x0f, 0x11, 0x80]);
                    self.imm32(Self::displacement(ra) + 8);
                }
                next = next.checked_add_signed(sbx(word) as isize).unwrap();
            }
            OP_TEST => {
                self.tag(ra, 0);
                let nil = self.rel32(&[0x0f, 0x84]);
                self.tag(ra, 1);
                let other = self.rel32(&[0x0f, 0x85]);
                self.put(&[0x41, 0x80, 0xb8]);
                self.imm32(Self::displacement(ra) + 1);
                self.bytes.push(0);
                let falsy = self.rel32(&[0x0f, 0x84]);
                self.patch(other, self.bytes.len());
                self.edge(next + usize::from(rc == 0));
                self.patch(nil, self.bytes.len());
                self.patch(falsy, self.bytes.len());
                next += usize::from(rc != 0);
            }
            _ => unreachable!(),
        }
        match op(word) {
            OP_ADD..=OP_DIV => {
                self.known_numbers[ra as usize] = true;
                self.accumulator = Some(ra);
            }
            OP_LOADNIL => self.known_numbers[ra as usize..=rb as usize].fill(false),
            OP_MOVE => self.known_numbers[ra as usize] = self.known_numbers[rb as usize],
            OP_LOADK => self.known_numbers[ra as usize] = matches!(self.constants[bx(word) as usize], Value::Number(_)),
            OP_LOADBOOL | OP_GETTABLE | OP_GETGLOBAL => self.known_numbers[ra as usize] = false,
            _ => {}
        }
        if !matches!(op(word), OP_ADD..=OP_DIV) {
            self.accumulator = None;
        }
        if !misses.is_empty() {
            exits.push((pc, misses));
        }
        next
    }
}

fn emit(
    checked: crate::vm::validate::Validated<'_>,
    constants: &[Value],
    tape: &[Instruction],
) -> Option<(Vec<u8>, Vec<Option<usize>>)> {
    let proto = checked.proto();
    debug_assert_eq!(tape.len(), proto.code.len() + 1);
    debug_assert_eq!(constants.len(), proto.constants.len());
    // Bound both image growth and every signed rel32 displacement.
    if proto.code.len() > 100_000 {
        return None;
    }
    let supported = |w| match op(w) {
        OP_MOVE | OP_LOADK | OP_LOADBOOL | OP_TEST => true,
        OP_JMP | OP_FORPREP | OP_FORLOOP => true,
        OP_GETGLOBAL => matches!(constants[bx(w) as usize], Value::Str(_)),
        OP_GETTABLE => !is_k(c(w)) || matches!(constants[index_k(c(w)) as usize], Value::Str(_)),
        OP_LOADNIL => b(w) - a(w) <= 4,
        OP_ADD..=OP_DIV | OP_LT | OP_LE => [b(w), c(w)]
            .into_iter()
            .all(|n| !is_k(n) || matches!(constants[index_k(n) as usize], Value::Number(_))),
        _ => false,
    };
    let mut eligible = vec![false; tape.len()];
    let mut boundary = vec![false; tape.len()];
    let mut pc = 0;
    while pc < proto.code.len() {
        let w = proto.code[pc];
        eligible[pc] = supported(w);
        let next = pc + 1;
        match op(w) {
            OP_JMP | OP_FORLOOP | OP_FORPREP => {
                boundary[next.checked_add_signed(sbx(w) as isize).unwrap()] = true;
                boundary[next] = true;
            }
            OP_EQ | OP_LT | OP_LE | OP_TEST | OP_TESTSET | OP_TFORLOOP => {
                boundary[next] = true;
                boundary[next + 1] = true;
            }
            OP_LOADBOOL if c(w) != 0 => {
                boundary[next] = true;
                boundary[next + 1] = true;
            }
            _ => {}
        }
        pc = next
            + match op(w) {
                OP_CLOSURE => usize::from(proto.protos[bx(w) as usize].num_upvalues),
                OP_SETLIST if c(w) == 0 => 1,
                _ => 0,
            };
    }
    let mut starts = vec![None; tape.len()];
    let mut blocks = Vec::new();
    let mut pc = 0;
    while pc < proto.code.len() {
        if !eligible[pc] {
            pc += 1;
            continue;
        }
        let start = pc;
        pc += 1;
        while pc - start < 24 && eligible[pc] && !boundary[pc] {
            pc += 1;
        }
        starts[start] = Some(0);
        blocks.push((start, pc));
    }
    if blocks.is_empty() {
        return None;
    }
    let mut out = Emitter {
        bytes: Vec::new(),
        tape,
        constants,
        starts,
        known_numbers: [false; 256],
        accumulator: None,
        links: Vec::new(),
        exits: Vec::new(),
        stops: Vec::new(),
    };
    for &(start, end) in &blocks {
        out.block(start, end, &proto.code);
    }
    out.finish(&blocks);
    Some((out.bytes, out.starts))
}

#[cfg(test)]
mod tests {
    use crate::Lua;

    use super::*;

    #[test]
    fn one_chunk_shares_pages_across_many_prototypes_and_can_reuse_them() {
        let mut lua = Lua::new_bare();
        lua.gc_collect();
        let capacity = lua.vm.code_arena.capacity();
        let source = format!(
            "local functions = {{ {} }}; return functions[1], functions[#functions]",
            "function(x) return x + 1 end,".repeat(2_304)
        );
        let chunk = lua.load(&source, "many functions").unwrap();
        let Value::Function(root) = chunk else { unreachable!() };
        let root = lua.heap().closure(root).proto;
        let root = lua.heap().protos.get(root.into());
        assert_eq!(root.children.len(), 2_304);
        let image = root.code.native_image().expect("chunk uses templates");
        assert!(
            root.children
                .iter()
                .all(|&child| { lua.heap().protos.get(child.into()).code.native_image() == Some(image) })
        );
        let used_capacity = lua.vm.code_arena.capacity();
        assert!(capacity / 2 < used_capacity && used_capacity < capacity);

        let results = lua.call(chunk, &[]).unwrap();
        let child = results[1];
        let pin = lua.pin(child);
        lua.gc_collect();
        assert!(lua.vm.code_arena.mapping.as_ref().unwrap().batches.contains_key(&image));
        assert_eq!(lua.vm.code_arena.capacity(), used_capacity);
        assert_eq!(lua.call(child, &[Value::Number(7.0)]).unwrap(), [Value::Number(8.0)]);
        lua.unpin(pin);
        lua.gc_collect();
        assert_eq!(lua.vm.code_arena.capacity(), capacity);

        let new = lua.load("local a = ...; return a + 9", "reused code").unwrap();
        assert_eq!(lua.call(new, &[Value::Number(7.0)]).unwrap(), [Value::Number(16.0)]);
    }
}
