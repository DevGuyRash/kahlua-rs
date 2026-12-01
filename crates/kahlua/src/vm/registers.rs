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
        match copied {
            0 => {}
            1 => self[dest] = self[start],
            _ => self.copy_within(start..start + copied, dest),
        }
        // Resizing already nilled everything past the old length.
        let stale = len.min(old_len);
        if stale > dest + copied {
            self[dest + copied..stale].fill(Value::Nil);
        }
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

    pub(super) fn bank(&mut self, base: usize) -> (&mut [Value], &mut Bank, &mut [Value]) {
        if base + BANK_SIZE > self.values.len() {
            self.values.resize(base + BANK_SIZE, Value::Nil);
        }
        let (prefix, held) = self.values.split_at_mut(base);
        let (bank, rest) = held.split_first_chunk_mut::<BANK_SIZE>().unwrap();
        (prefix, bank, rest)
    }
}
