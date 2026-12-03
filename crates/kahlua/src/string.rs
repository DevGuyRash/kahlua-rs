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

    pub(crate) fn compare(&self, other: &Self) -> std::cmp::Ordering {
        match (&self.units, &other.units) {
            (Units::Latin1(left), Units::Latin1(right)) => left.cmp(right),
            (Units::Utf16(left), Units::Utf16(right)) => left.cmp(right),
            _ => self.units().cmp(other.units()),
        }
    }

    /// Java String.indexOf(String, int), with positions in UTF-16 code units.
    pub(crate) fn index_of(
        &self,
        target: &Self,
        from: usize,
        poll: impl Fn() -> Result<(), crate::Error>,
    ) -> Result<Option<usize>, crate::Error> {
        let from = from.min(self.len());
        if target.is_empty() {
            return Ok(Some(from));
        }
        let offset = match (&self.units, &target.units) {
            (Units::Latin1(s), Units::Latin1(t)) => find_units(&s[from..], t, t[0], poll, |a, b| a == b)?,
            (Units::Utf16(s), Units::Utf16(t)) => find_units(&s[from..], t, t[0], poll, |a, b| a == b)?,
            (Units::Utf16(s), Units::Latin1(t)) => find_units(&s[from..], t, u16::from(t[0]), poll, |a, b| {
                a.iter().zip(b).all(|(&x, &y)| x == u16::from(y))
            })?,
            // A UTF-16 backing contains at least one unit that cannot occur in a Latin-1 string.
            (Units::Latin1(_), Units::Utf16(_)) => None,
        };
        Ok(offset.map(|i| from + i))
    }

    /// Whether this string is exactly these units.
    ///
    /// The interner compares every string it probes, so the representation is chosen once here
    /// rather than once per unit, which [`Self::units`] cannot do.
    pub(crate) fn is(&self, units: impl Iterator<Item = u16>) -> bool {
        fn same<T: Copy>(held: &[T], units: impl Iterator<Item = u16>, widen: impl Fn(T) -> u16) -> bool {
            let mut held = held.iter();
            for unit in units {
                if held.next().copied().map(&widen) != Some(unit) {
                    return false;
                }
            }
            held.next().is_none()
        }
        match &self.units {
            Units::Latin1(bytes) => same(bytes, units, u16::from),
            Units::Utf16(own) => same(own, units, |unit| unit),
        }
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

    /// FNV-1a over the units, then a final mix.
    ///
    /// The interner masks the hash down to its table size, and FNV's low bits depend only on the low
    /// bits of each unit. Without the mix, strings that differ only in the high byte of a unit, as
    /// UTF-16 text does, all land in one slot and degrade linear probing to a scan.
    pub(crate) fn hash(units: impl Iterator<Item = u16>) -> u64 {
        let hash = units.fold(0xcbf2_9ce4_8422_2325, |hash, unit| {
            (hash ^ u64::from(unit)).wrapping_mul(0x100_0000_01b3)
        });
        let hash = (hash ^ (hash >> 33)).wrapping_mul(0xff51_afd7_ed55_8ccd);
        hash ^ (hash >> 33)
    }
}

fn find_units<S: PartialEq, T>(
    source: &[S],
    target: &[T],
    first: S,
    poll: impl Fn() -> Result<(), crate::Error>,
    equal: impl Fn(&[S], &[T]) -> bool,
) -> Result<Option<usize>, crate::Error> {
    const BLOCK: usize = 256;
    let Some(last) = source.len().checked_sub(target.len()) else {
        return Ok(None);
    };
    if source.len() <= BLOCK {
        return Ok(source
            .windows(target.len())
            .position(|s| s[0] == first && equal(s, target)));
    }
    // A block of candidate starts can compare at most BLOCK * BLOCK prefix units.
    // Compare a long suffix in pieces of the same size so a single candidate can be interrupted.
    let (prefix, rest) = target.split_at(target.len().min(BLOCK));
    for start in (0..=last).step_by(BLOCK) {
        if start != 0 {
            poll()?;
        }
        let end = start + (last - start).min(BLOCK - 1);
        let candidates = &source[start..=end];
        if !candidates.contains(&first) {
            continue;
        }
        'candidate: for (i, unit) in candidates.iter().enumerate() {
            if *unit != first {
                continue;
            }
            let pos = start + i;
            let (head, tail) = source[pos..pos + target.len()].split_at(prefix.len());
            if !equal(head, prefix) {
                continue;
            }
            for (a, b) in tail.chunks(BLOCK * BLOCK).zip(rest.chunks(BLOCK * BLOCK)) {
                poll()?;
                if !equal(a, b) {
                    continue 'candidate;
                }
            }
            return Ok(Some(pos));
        }
    }
    Ok(None)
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
            if string.hash == hash && string.is(units.clone()) {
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
    fn literal_find_observes_interrupts_between_candidates_and_within_a_long_match() {
        let mut heap = Heap::default();
        let source = heap.intern(&format!("{}b", "a".repeat(300_000))).unwrap();
        let suffix = heap.intern("b").unwrap();
        for needle in [suffix, source] {
            let polled_once = std::cell::Cell::new(false);
            let result = heap.string(source).index_of(heap.string(needle), 0, || {
                if polled_once.replace(true) {
                    Err(crate::Error::of(crate::ErrorKind::Interrupt, "interrupted"))
                } else {
                    Ok(())
                }
            });
            assert_eq!(result.unwrap_err().kind, crate::ErrorKind::Interrupt);
        }
    }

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
    fn the_hash_spreads_the_bits_the_interner_masks_with() {
        // 256 one-unit strings differing only in the high byte. Over 256 slots, the birthday
        // problem puts about 162 of them in distinct slots; FNV without a final mix puts all 256
        // in one, because its low bits never see the high byte.
        let slots: std::collections::HashSet<u64> = (0..256u16)
            .map(|high| LuaStr::hash([0x0041 | (high << 8)].into_iter()) & 0xff)
            .collect();
        assert!(slots.len() > 128, "only {} of 256 low bytes differ", slots.len());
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
