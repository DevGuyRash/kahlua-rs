use std::ops::{Deref, DerefMut};

use crate::Value;

pub(super) const BANK_SIZE: usize = u8::MAX as usize + 1;
pub(super) type Bank = [Value; BANK_SIZE];

/// Only the live prefix belongs to the coroutine and is traced. An executing
/// frame can borrow a whole bank indexed by Lua's eight-bit register numbers.
#[derive(Default)]
pub(crate) struct Registers {
    values: Vec<Value>,
    len: usize,
}

impl Deref for Registers {
    type Target = [Value];

    fn deref(&self) -> &[Value] {
        &self.values[..self.len]
    }
}

impl DerefMut for Registers {
    fn deref_mut(&mut self) -> &mut [Value] {
        &mut self.values[..self.len]
    }
}

impl Registers {
    /// Transfer the live stack to an empty bank. Small suspended coroutines
    /// share the active bank's padding. A large stack moves its allocation.
    pub(super) fn transfer_to(&mut self, destination: &mut Self) {
        debug_assert_eq!(destination.len, 0);
        if self.len > BANK_SIZE {
            std::mem::swap(self, destination);
            return;
        }
        if destination.values.len() < self.len {
            destination.values.resize(self.len, Value::Nil);
        }
        destination.values[..self.len].copy_from_slice(self);
        destination.len = self.len;
        self.len = 0;
    }

    pub(super) fn resize(&mut self, end: usize, value: Value) {
        if end > self.len {
            let initialized = end.min(self.values.len());
            self.values[self.len..initialized].fill(value);
            if end > self.values.len() {
                self.values.resize(end, value);
            }
        }
        self.len = end;
    }

    pub(super) fn store_results(&mut self, dest: usize, start: usize, copied: usize, len: usize) {
        let old_len = self.len;
        // The results may lie above where they are going, so make room before moving them.
        if len > old_len {
            self.resize(len, Value::Nil);
        }
        move_results(self, dest, start, copied, len.min(old_len));
        self.truncate(len);
    }

    pub(super) fn truncate(&mut self, end: usize) {
        self.len = self.len.min(end);
    }

    pub(super) fn push(&mut self, value: Value) {
        if self.len == self.values.len() {
            self.values.push(value);
        } else {
            self.values[self.len] = value;
        }
        self.len += 1;
    }

    pub(super) fn activate(&mut self, base: usize) -> ActiveRegisters<'_> {
        if base + BANK_SIZE > self.values.len() {
            self.values.resize(base + BANK_SIZE * 2, Value::Nil);
        }
        let capacity = self.values.len();
        let first = self.values.as_mut_ptr();
        let mut registers = ActiveRegisters {
            first,
            capacity,
            current: first.cast(),
            base: 0,
            len: &mut self.len,
            borrow: std::marker::PhantomData,
        };
        registers.select(base);
        registers
    }
}

/// A batch borrows the initialized backing store exclusively. A call whose bank
/// would extend past it leaves the batch before the owning Vec can grow.
pub(super) struct ActiveRegisters<'a> {
    first: *mut Value,
    capacity: usize,
    current: *mut Bank,
    base: usize,
    len: &'a mut usize,
    borrow: std::marker::PhantomData<&'a mut [Value]>,
}

impl ActiveRegisters<'_> {
    #[cfg(all(
        feature = "native-templates",
        target_arch = "x86_64",
        target_os = "linux",
        target_pointer_width = "64",
        not(miri)
    ))]
    pub(super) const CURRENT_OFFSET: usize = std::mem::offset_of!(Self, current);

    pub(super) fn fits(&self, base: usize) -> bool {
        base <= self.capacity - BANK_SIZE
    }

    pub(super) fn select(&mut self, base: usize) {
        assert!(self.fits(base));
        self.base = base;
        self.current = self.first.wrapping_add(base).cast();
    }

    pub(super) fn len(&self) -> usize {
        *self.len
    }

    pub(super) fn parts(&mut self) -> (&mut [Value], &mut Bank, &mut [Value]) {
        debug_assert!(self.fits(self.base));
        debug_assert_eq!(self.current, self.first.wrapping_add(self.base).cast());
        let after = self.base + BANK_SIZE;
        // SAFETY: activate borrows the entire initialized Vec allocation for this
        // object's lifetime. select checks the bank fits. These three disjoint
        // ranges partition that allocation and borrow it only until our next use.
        unsafe {
            (
                std::slice::from_raw_parts_mut(self.first, self.base),
                &mut *self.current,
                std::slice::from_raw_parts_mut(self.first.add(after), self.capacity - after),
            )
        }
    }

    fn slots(&mut self) -> &mut [Value] {
        debug_assert!(*self.len <= self.capacity);
        // SAFETY: first and capacity were taken together from the initialized
        // Vec. Its exclusive borrow survives this shorter mutable reborrow.
        unsafe { std::slice::from_raw_parts_mut(self.first, self.capacity) }
    }

    pub(super) fn arguments(&mut self, src: usize, base: usize, kept: usize, extras: usize, end: usize) {
        let slots = self.slots();
        slots.copy_within(src..src + kept, base);
        if extras > 0 {
            slots[base..base + kept].rotate_right(extras);
        }
        slots[base + kept..end].fill(Value::Nil);
        *self.len = end;
    }

    pub(super) fn results(&mut self, dest: usize, start: usize, copied: usize, len: usize) {
        debug_assert!(dest <= self.len() && start + copied <= self.len());
        debug_assert!(dest + copied <= len && len <= self.capacity);
        move_results(self.slots(), dest, start, copied, len);
        *self.len = len;
    }
}

#[inline]
fn move_results(slots: &mut [Value], dest: usize, start: usize, copied: usize, clear_end: usize) {
    match copied {
        0 => {}
        1 => slots[dest] = slots[start],
        _ => slots.copy_within(start..start + copied, dest),
    }
    if dest + copied < clear_end {
        slots[dest + copied..clear_end].fill(Value::Nil);
    }
}
