use crate::{Table, TableRef, Value, heap::Arena};

const SIZE: usize = 8;

#[repr(C, align(32))]
#[derive(Clone, Copy)]
struct View {
    index: u32,
    #[cfg(debug_assertions)]
    generation: u32,
    values: *const Value,
    len: usize,
}

/// The batch has exclusive access to the arena. A view borrows one sequence's
/// initialized values until that sequence is edited or the batch ends.
pub(super) struct TableReads<'a> {
    arena: &'a mut Arena<Table>,
    valid: u8,
    views: [std::mem::MaybeUninit<View>; SIZE],
}

impl<'a> TableReads<'a> {
    pub(super) fn new(arena: &'a mut Arena<Table>) -> Self {
        Self {
            arena,
            valid: 0,
            views: [std::mem::MaybeUninit::uninit(); SIZE],
        }
    }

    pub(super) fn arena(&self) -> &Arena<Table> {
        self.arena
    }

    pub(super) fn insert(&mut self, table: Table) -> crate::heap::Handle {
        self.arena.insert(table)
    }

    pub(super) fn writing(&mut self, table: TableRef) -> &mut Table {
        self.valid &= !(1 << (table.index as usize % SIZE));
        self.arena.get_mut(table.into())
    }

    pub(super) fn number(&mut self, table: TableRef, n: f64) -> Option<Value> {
        let slot = table.index as usize % SIZE;
        let bit = 1 << slot;
        let hit = self.valid & bit != 0 && {
            debug_assert_ne!(self.valid & bit, 0);
            // SAFETY: a bit is set only after this slot is initialized and
            // cleared before the backing sequence can be mutated.
            let view = unsafe { self.views[slot].assume_init_ref() };
            let matches = view.index == table.index;
            #[cfg(debug_assertions)]
            if matches {
                debug_assert_eq!(view.generation, table.generation);
            }
            matches
        };
        if !hit {
            let values = self.arena.get(table.into()).sequence()?;
            self.views[slot].write(View {
                index: table.index,
                #[cfg(debug_assertions)]
                generation: table.generation,
                values: values.as_ptr(),
                len: values.len(),
            });
            self.valid |= bit;
        }
        debug_assert_ne!(self.valid & bit, 0);
        // SAFETY: the hit check or the write above initialized this exact slot.
        let view = unsafe { self.views[slot].assume_init_ref() };
        debug_assert_eq!(self.arena.get(table.into()).sequence().unwrap().as_ptr(), view.values);
        debug_assert_eq!(self.arena.get(table.into()).sequence().unwrap().len(), view.len);
        let at = Table::number_slot(n);
        if at >= view.len || n != (at + 1) as f64 {
            return None;
        }
        // SAFETY: writing invalidates the slot before editing this table.
        // Insertion may move arena slots, and each live sequence keeps its
        // separately allocated buffer. No table is swept in the batch.
        // The slot identifies the initialized sequence and at is in bounds.
        Some(unsafe { *view.values.add(at) })
    }

    #[cfg(all(
        feature = "native-templates",
        target_arch = "x86_64",
        target_os = "linux",
        target_pointer_width = "64",
        not(miri)
    ))]
    pub(super) const LAYOUT: [usize; 5] = [
        std::mem::offset_of!(Self, valid),
        std::mem::offset_of!(Self, views),
        std::mem::offset_of!(View, index),
        std::mem::offset_of!(View, values),
        std::mem::offset_of!(View, len),
    ];
}
const _: () = assert!(size_of::<View>() == 32 || cfg!(not(target_pointer_width = "64")));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_views_survive_arena_growth_and_expire_on_edit() {
        let mut arena = Arena::default();
        let mut reads = TableReads::new(&mut arena);
        let mut a = Table::default();
        let mut b = Table::default();
        let key = Value::Number(1.0);
        a.rawset(key, Value::Number(10.0)).unwrap();
        b.rawset(key, Value::Number(20.0)).unwrap();
        let a: TableRef = reads.insert(a).into();
        let b: TableRef = reads.insert(b).into();
        assert_eq!(reads.number(a, 1.0), Some(Value::Number(10.0)));
        assert_eq!(reads.number(b, 1.0), Some(Value::Number(20.0)));
        for _ in 0..64 {
            reads.insert(Table::default());
        }
        assert_eq!(reads.number(a, 1.0), Some(Value::Number(10.0)));
        assert_eq!(reads.number(b, 1.0), Some(Value::Number(20.0)));
        reads.writing(a).rawset(Value::Bool(true), Value::Number(30.0)).unwrap();
        // Check invalidation before attempting to read a buffer the edit freed.
        assert_eq!(reads.valid, 1 << (b.index as usize % SIZE));
        assert_eq!(reads.number(a, 1.0), None);
        assert_eq!(reads.number(b, 1.0), Some(Value::Number(20.0)));
    }
}
