use crate::heap::Arena;
use crate::value::StrRef;

#[derive(Debug)]
enum Units {
    Latin1(Box<[u8]>),
    Utf16(Box<[u16]>),
}

#[derive(Debug)]
pub struct LuaStr {
    units: Units,
    hash: u64,
}

impl LuaStr {
    pub(crate) fn new(units: &[u16], hash: u64) -> Self {
        let units = if units.iter().all(|&unit| unit < 256) {
            Units::Latin1(units.iter().map(|&unit| unit as u8).collect())
        } else {
            Units::Utf16(units.into())
        };
        Self { units, hash }
    }

    pub fn len(&self) -> usize {
        match &self.units {
            Units::Latin1(bytes) => bytes.len(),
            Units::Utf16(units) => units.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn units(&self) -> impl ExactSizeIterator<Item = u16> + DoubleEndedIterator + '_ {
        (0..self.len()).map(|i| match &self.units {
            Units::Latin1(bytes) => u16::from(bytes[i]),
            Units::Utf16(units) => units[i],
        })
    }

    pub fn to_utf8_lossy(&self) -> String {
        char::decode_utf16(self.units())
            .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect()
    }

    pub(crate) fn payload_size(&self) -> usize {
        match &self.units {
            Units::Latin1(units) => units.len(),
            Units::Utf16(units) => units.len() * 2,
        }
    }

    pub(crate) fn allocation_size(units: &[u16]) -> usize {
        units.len() * if units.iter().all(|&unit| unit < 256) { 1 } else { 2 }
    }

    pub(crate) fn hash(units: impl Iterator<Item = u16>) -> u64 {
        units.fold(0xcbf2_9ce4_8422_2325, |hash, unit| {
            (hash ^ u64::from(unit)).wrapping_mul(0x100_0000_01b3)
        })
    }
}

#[derive(Default)]
pub(crate) struct Interner {
    slots: Vec<Option<StrRef>>,
    len: usize,
}

impl Interner {
    pub fn find(&self, arena: &Arena<LuaStr>, units: impl Iterator<Item = u16> + Clone, hash: u64) -> Option<StrRef> {
        if self.slots.is_empty() {
            return None;
        }
        let mask = self.slots.len() - 1;
        let mut i = hash as usize & mask;
        while let Some(reference) = self.slots[i] {
            let string = arena.get(reference.into());
            if string.hash == hash && string.units().eq(units.clone()) {
                return Some(reference);
            }
            i = (i + 1) & mask;
        }
        None
    }

    pub fn insert(&mut self, arena: &Arena<LuaStr>, reference: StrRef, hash: u64) {
        if self.len * 2 >= self.slots.len() {
            let capacity = (self.slots.len() * 2).max(16);
            let old = std::mem::replace(&mut self.slots, vec![None; capacity]);
            self.len = 0;
            for reference in old.into_iter().flatten() {
                self.place(reference, arena.get(reference.into()).hash);
            }
        }
        self.place(reference, hash);
    }

    fn place(&mut self, reference: StrRef, hash: u64) {
        let mask = self.slots.len() - 1;
        let mut i = hash as usize & mask;
        while self.slots[i].is_some() {
            i = (i + 1) & mask;
        }
        self.slots[i] = Some(reference);
        self.len += 1;
    }

    pub fn sweep(&mut self, arena: &Arena<LuaStr>) {
        if self.len == arena.len() {
            return;
        }
        self.slots = vec![None; arena.len().saturating_mul(2).next_power_of_two().max(16)];
        self.len = 0;
        for (handle, string) in arena.live() {
            self.place(handle.into(), string.hash);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Heap;

    #[test]
    fn interning_compact_storage_and_utf16_units() {
        let mut heap = Heap::default();
        let latin = heap.intern("café").unwrap();
        assert_eq!(heap.intern_units(&[99, 97, 102, 233]).unwrap(), latin);
        assert!(matches!(heap.string(latin).units, Units::Latin1(_)));
        let duck = heap.intern("🦆").unwrap();
        assert_eq!(heap.string(duck).units().collect::<Vec<_>>(), [0xd83e, 0xdd86]);
        assert!(matches!(heap.string(duck).units, Units::Utf16(_)));
        let surrogate = heap.intern_units(&[0xd800]).unwrap();
        assert_eq!(heap.string(surrogate).len(), 1);
        assert_eq!(heap.string(surrogate).to_utf8_lossy(), "�");
        assert_ne!(surrogate, heap.intern("�").unwrap());
    }

    #[test]
    fn interning_survives_table_growth() {
        let mut heap = Heap::default();
        let refs: Vec<_> = (0..300).map(|i| heap.intern(&format!("entry {i}")).unwrap()).collect();
        for (i, expected) in refs.into_iter().enumerate() {
            assert_eq!(heap.intern(&format!("entry {i}")).unwrap(), expected);
        }
    }
}
