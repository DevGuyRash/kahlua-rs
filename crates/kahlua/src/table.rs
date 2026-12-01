use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::mem::size_of;

use crate::{TableRef, Value};

/// Why a `rawset` was refused. The caller renders it, since Kahlua's wording quotes the key.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum BadSet {
    /// A nil key. Kahlua's `ConcurrentHashMap` throws a `NullPointerException` here; an array
    /// reports it as an invalid key, as every other non-number does.
    NilKey,
    /// `KahluaArray.rawset`: `KahluaUtil.fail("Invalid table key: " + key)`.
    InvalidKey,
    /// `KahluaArray.rawset`: `KahluaUtil.fail("Index out of range: " + index)`.
    IndexOutOfRange(i32),
    /// The array could not grow. Kahlua's `new Object[2 * index - 1]` throws here too.
    OutOfMemory,
}

/// A table key: Kahlua's own key identity, flattened to a type tag and sixty-four bits.
///
/// Two keys are then one comparison apart and hashing one is one round of mixing, where an enum of
/// a reference per type costs the index a branch on the type for both. A reference's arena index
/// identifies it on its own (a function's carries the bit that tells a native from a closure), and
/// a key the collector has freed cannot be in a live table, since it traces every table's keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    tag: u64,
    bits: u64,
}

impl Key {
    fn array_slot(self) -> Option<usize> {
        if self.tag != 2 {
            return None;
        }
        let number = f64::from_bits(self.bits);
        let index = number as i32;
        (index > 0 && f64::from(index) == number).then(|| index as usize - 1)
    }

    fn new(value: Value) -> Option<Self> {
        let (tag, bits) = match value {
            Value::Nil => return None,
            Value::Bool(v) => (1, u64::from(v)),
            // Java's `Double.equals`: 0.0 and -0.0 are different keys, and every NaN is one key.
            Value::Number(v) => (2, if v.is_nan() { f64::NAN.to_bits() } else { v.to_bits() }),
            Value::Str(v) => (3, u64::from(v.index)),
            Value::Table(v) => (4, u64::from(v.index)),
            Value::Function(v) => (5, u64::from(v.index)),
            Value::Thread(v) => (6, u64::from(v.index)),
            Value::Userdata(v) => (7, u64::from(v.index)),
        };
        Some(Self { tag, bits })
    }
}

impl std::hash::Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // The tag is small, so spread it over the whole word before the hasher's own round of
        // mixing, rather than paying a second round for it.
        state.write_u64(self.bits ^ self.tag.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    }
}

#[derive(Default)]
struct TableHasher(u64);

impl Hasher for TableHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.mix(u64::from(byte));
        }
    }

    fn write_u64(&mut self, n: u64) {
        self.mix(n);
    }

    fn write_u32(&mut self, n: u32) {
        self.mix(u64::from(n));
    }

    fn write_usize(&mut self, n: usize) {
        self.mix(n as u64);
    }

    fn finish(&self) -> u64 {
        let hash = (self.0 ^ (self.0 >> 33)).wrapping_mul(0xff51_afd7_ed55_8ccd);
        hash ^ (hash >> 33)
    }
}

impl TableHasher {
    fn mix(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

struct Entry {
    serial: u64,
    pair: Option<(Value, Value)>,
}

/// Kahlua's `KahluaArray`: a table that holds only its `1..=len` indices, in a Java `Object[]`.
/// `table.newarray` returns one.
///
/// Its length is the highest index ever assigned rather than a border, so a nil below the length is
/// a hole the length keeps. Upstream recomputes the length lazily, on the next `len()`; this
/// recomputes it in the one `rawset` that can shorten it, which is the same work and leaves no
/// stale length for `rawset` and `rawget` to read.
struct Array {
    /// `t[i]` is `data[i - 1]`, with `Nil` for Java's null. Everything from `len` on is nil, since
    /// only a non-nil value raises `len`.
    data: Vec<Value>,
    len: usize,
}

impl Array {
    /// `new KahluaArray()` starts with sixteen slots.
    fn new() -> Self {
        Self {
            data: vec![Value::Nil; 16],
            len: 0,
        }
    }

    /// `KahluaArray.getKeyIndex`: `Double.intValue()` of a number key, and -1 for anything else,
    /// which is the value `rawset` reports as an invalid key. Rust's `as` conversion truncates
    /// towards zero and clamps out-of-range values exactly as `Double.intValue` does.
    fn key_index(key: Value) -> i32 {
        match key {
            Value::Number(number) => number as i32,
            _ => -1,
        }
    }

    /// The slots `2 * index - 1` long an array must be to hold `index`, or `None` when it already is.
    fn growth(&self, key: Value, value: Value) -> Option<usize> {
        let index = Self::key_index(key);
        let index = (index >= 1 && !value.is_nil()).then_some(index as usize)?;
        (index > self.data.len()).then(|| index.saturating_mul(2) - 1)
    }

    fn rawget(&self, key: Value) -> Value {
        let index = Self::key_index(key);
        if index < 1 || index as usize > self.len {
            return Value::Nil;
        }
        self.data[index as usize - 1]
    }

    fn rawset(&mut self, key: Value, value: Value) -> Result<(), BadSet> {
        let index = Self::key_index(key);
        if index == -1 {
            return Err(BadSet::InvalidKey);
        }
        if index <= 0 {
            return Err(BadSet::IndexOutOfRange(index));
        }
        let index = index as usize;
        if index >= self.len {
            if value.is_nil() {
                // Past the end there is nothing to clear; at the end, clearing it shortens the array
                // to the highest index still holding a value.
                if index == self.len {
                    self.data[index - 1] = Value::Nil;
                    self.len = self.data[..index - 1]
                        .iter()
                        .rposition(|held| !held.is_nil())
                        .map_or(0, |at| at + 1);
                }
                return Ok(());
            }
            if let Some(slots) = self.growth(key, value) {
                self.data
                    .try_reserve(slots - self.data.len())
                    .map_err(|_| BadSet::OutOfMemory)?;
                self.data.resize(slots, Value::Nil);
            }
            self.len = index;
        }
        self.data[index - 1] = value;
        Ok(())
    }

    fn entries(&self) -> impl Iterator<Item = (Value, Value)> + '_ {
        self.data[..self.len]
            .iter()
            .enumerate()
            .filter(|(_, held)| !held.is_nil())
            .map(|(at, &held)| (Value::Number((at + 1) as f64), held))
    }

    fn allocation_size(&self) -> usize {
        self.data.len() * size_of::<Value>()
    }
}

/// Where a key sits in a table, and whether it is a key a table can hold at all.
pub(crate) struct Place {
    key: Option<Key>,
    at: Option<usize>,
}

/// An insertion-ordered cursor. The serial preserves its place if its last key is removed.
#[derive(Clone, Debug, Default)]
pub struct TableCursor {
    index: usize,
    version: u64,
    serial: u64,
}

#[derive(Default)]
pub struct Table {
    entries: Vec<Entry>,
    positions: HashMap<Key, usize, BuildHasherDefault<TableHasher>>,
    tombstones: usize,
    version: u64,
    serial: u64,
    /// Kahlua's array-backed table, for the one `table.newarray` returns. Boxed, so a hash table
    /// pays one pointer for it rather than the array's own fields.
    array: Option<Box<Array>>,
    pub(crate) metatable: Option<TableRef>,
}

impl Table {
    /// A `KahluaArray` rather than a `KahluaTableImpl`.
    pub(crate) fn new_array() -> Self {
        Self {
            array: Some(Box::new(Array::new())),
            ..Self::default()
        }
    }

    pub fn is_array(&self) -> bool {
        self.array.is_some()
    }

    /// A sequential integer key already has an index in the insertion-ordered entries. Only
    /// keys stored elsewhere need a hash entry. Reinserted keys can occur in either location.
    fn position(&self, key: Key) -> Option<usize> {
        if let Some(at) = key.array_slot() {
            if let Some(Some((Value::Number(stored), _))) = self.entries.get(at).map(|entry| entry.pair) {
                if stored.to_bits() == key.bits {
                    return Some(at);
                }
            }
        }
        self.positions.get(&key).copied()
    }

    /// Every integer in 1..=i32::MAX is represented exactly at an offset above
    /// 2^52. Its low bits give the index without a saturating float-to-int cast.
    /// Other keys can give any hint: the entry must still contain the original key.
    #[inline]
    pub(crate) fn number_slot(number: f64) -> usize {
        const BIAS: f64 = (1u64 << 52) as f64;
        ((number + BIAS).to_bits() as u32).wrapping_sub(1) as usize
    }

    #[inline(always)]
    pub(crate) fn number(&self, number: f64) -> Value {
        if self.entries.is_empty() {
            return self
                .array
                .as_deref()
                .map_or(Value::Nil, |a| a.rawget(Value::Number(number)));
        }
        if let Some(Some((Value::Number(stored), value))) =
            self.entries.get(Self::number_slot(number)).map(|entry| entry.pair)
        {
            if stored.to_bits() == number.to_bits() {
                return value;
            }
        }
        if self.positions.is_empty() {
            return Value::Nil;
        }
        self.indexed_number(number)
    }

    #[inline(never)]
    fn indexed_number(&self, number: f64) -> Value {
        let key = Key::new(Value::Number(number)).unwrap();
        self.positions
            .get(&key)
            .and_then(|&i| self.entries[i].pair)
            .map_or(Value::Nil, |(_, v)| v)
    }

    pub(crate) fn next_integer(&self, previous: f64) -> Option<(Value, Value)> {
        let index = previous + 1.0;
        let value = self.number(index);
        (!value.is_nil()).then_some((Value::Number(index), value))
    }

    pub fn rawget(&self, key: Value) -> Value {
        if let Value::Number(n) = key {
            return self.number(n);
        }
        if let Some(array) = &self.array {
            return array.rawget(key);
        }
        Key::new(key)
            .and_then(|key| self.position(key))
            .and_then(|i| self.entries[i].pair)
            .map_or(Value::Nil, |(_, value)| value)
    }

    /// Tables built by the same constructor tend to put a field at the same insertion position.
    /// The hint carries only an offset. Checking the live key works across tables, compaction,
    /// and reuse of arena slots without invalidation or keeping heap objects alive.
    #[inline(always)]
    pub(crate) fn field(&self, key: crate::StrRef, hint: &mut usize) -> Value {
        if let Some(Some((Value::Str(stored), value))) = self.entries.get(*hint).map(|entry| entry.pair) {
            if stored == key {
                return value;
            }
        }
        if self.positions.is_empty() {
            return Value::Nil;
        }
        self.indexed_field(key, hint)
    }

    #[inline(never)]
    fn indexed_field(&self, key: crate::StrRef, hint: &mut usize) -> Value {
        let key = Key {
            tag: 3,
            bits: u64::from(key.index),
        };
        if let Some(&at) = self.positions.get(&key) {
            *hint = at;
            return self.entries[at].pair.unwrap().1;
        }
        Value::Nil
    }

    /// An existing field can be overwritten without indexing the table again, charging an
    /// allocation, or consulting __newindex. The caller uses the normal assignment for a miss.
    pub(crate) fn replace_at(&mut self, at: usize, key: Value, value: Value) -> bool {
        if let Some(Some((stored, held))) = self.entries.get_mut(at).map(|entry| entry.pair.as_mut()) {
            if *stored == key {
                *held = value;
                return true;
            }
        }
        false
    }

    /// Where a key sits now, found once and handed to [`Self::insertion_cost`] and
    /// [`Self::rawset_at`] so that one write costs one probe. Charging for the write happens in
    /// between and leaves the table alone, so the position stays good.
    pub(crate) fn place(&self, key: Value) -> Place {
        let key = Key::new(key);
        let at = match (&self.array, key) {
            (Some(_), _) | (_, None) => None,
            (None, Some(key)) => self.position(key),
        };
        Place { key, at }
    }

    /// Finds the place and writes in one step, and the same for the charge. The heap charges for a
    /// write between the two, so it calls them separately; these tests do not.
    #[cfg(test)]
    pub(crate) fn rawset(&mut self, key: Value, value: Value) -> Result<(), BadSet> {
        self.rawset_at(self.place(key), key, value)
    }

    #[cfg(test)]
    pub(crate) fn cost(&self, key: Value, value: Value) -> usize {
        self.insertion_cost(&self.place(key), key, value)
    }

    pub(crate) fn rawset_at(&mut self, place: Place, key: Value, value: Value) -> Result<(), BadSet> {
        if let Some(array) = &mut self.array {
            return array.rawset(key, value);
        }
        let Some(index_key) = place.key else {
            return Err(BadSet::NilKey);
        };
        if value.is_nil() {
            if let Some(i) = place.at {
                if index_key.array_slot() != Some(i) {
                    self.positions.remove(&index_key);
                }
                self.entries[i].pair = None;
                self.tombstones += 1;
                if self.tombstones > self.entries.len() - self.tombstones {
                    self.entries.retain(|entry| entry.pair.is_some());
                    self.positions.clear();
                    for (i, (key, _)) in self.entries.iter().filter_map(|entry| entry.pair).enumerate() {
                        let key = Key::new(key).unwrap();
                        if key.array_slot() != Some(i) {
                            self.positions.insert(key, i);
                        }
                    }
                    self.tombstones = 0;
                    self.version += 1;
                }
            }
        } else if let Some(i) = place.at {
            self.entries[i].pair = Some((key, value));
        } else {
            self.serial += 1;
            if index_key.array_slot() != Some(self.entries.len()) {
                self.positions.insert(index_key, self.entries.len());
            }
            self.entries.push(Entry {
                serial: self.serial,
                pair: Some((key, value)),
            });
        }
        Ok(())
    }

    pub(crate) fn allocation_size(&self) -> usize {
        match &self.array {
            Some(array) => array.allocation_size(),
            // Compaction can move a key off its natural index. Reserve its indexing charge at
            // insertion so removing a key can never require a new memory-limit check.
            None => {
                self.entries.len() * size_of::<Entry>()
                    + (self.entries.len() - self.tombstones) * size_of::<(Key, usize)>()
            }
        }
    }

    /// What a `rawset` at this place is about to allocate, charged before it runs so a memory limit
    /// bounds the table rather than the allocator.
    pub(crate) fn insertion_cost(&self, place: &Place, key: Value, value: Value) -> usize {
        if let Some(array) = &self.array {
            return array
                .growth(key, value)
                .map_or(0, |slots| (slots - array.data.len()) * size_of::<Value>());
        }
        if !value.is_nil() && place.at.is_none() {
            size_of::<Entry>() + size_of::<(Key, usize)>()
        } else {
            0
        }
    }

    pub fn is_empty(&self) -> bool {
        match &self.array {
            Some(array) => array.len == 0,
            None => self.entries.len() == self.tombstones,
        }
    }

    /// `#t`: the array's own length, else `KahluaUtil.len`'s border search.
    pub fn len(&self) -> usize {
        if let Some(array) = &self.array {
            return array.len;
        }
        if self.positions.is_empty() && self.tombstones == 0 {
            return self.entries.len();
        }
        let (mut low, mut high) = (0, 2 * (self.entries.len() - self.tombstones));
        while low < high {
            let middle = low + (high - low).div_ceil(2);
            if self.rawget(Value::Number(middle as f64)).is_nil() {
                high = middle - 1;
            } else {
                low = middle;
            }
        }
        while !self.rawget(Value::Number((low + 1) as f64)).is_nil() {
            low += 1;
        }
        low
    }

    pub fn metatable(&self) -> Option<TableRef> {
        self.metatable
    }

    /// Every live key and value. Exactly one of the two sources holds anything: an array table has
    /// no hash entries, and a hash table has no array.
    pub fn entries(&self) -> impl Iterator<Item = (Value, Value)> + '_ {
        let array = self.array.iter().flat_map(|array| array.entries());
        array.chain(self.entries.iter().filter_map(|entry| entry.pair))
    }

    pub fn next(&self, cursor: &mut TableCursor) -> Option<(Value, Value)> {
        if let Some(array) = &self.array {
            // KahluaArray's iterator walks 1..len(), skipping the holes, and reads the length again
            // at every step, so an array that grows while it runs carries on into the new entries.
            while cursor.index < array.len {
                cursor.index += 1;
                let value = array.data[cursor.index - 1];
                if !value.is_nil() {
                    return Some((Value::Number(cursor.index as f64), value));
                }
            }
            return None;
        }
        if cursor.version != self.version {
            cursor.index = self.entries.partition_point(|entry| entry.serial <= cursor.serial);
            cursor.version = self.version;
        }
        while let Some(entry) = self.entries.get(cursor.index) {
            cursor.index += 1;
            cursor.serial = entry.serial;
            if entry.pair.is_some() {
                return entry.pair;
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(n: u32) -> Value {
        Value::Number(f64::from(n))
    }

    #[test]
    fn insertion_removal_and_reinsertion_order() {
        let mut table = Table::default();
        for key in [1, 3, 2] {
            table.rawset(n(key), n(key)).unwrap();
        }
        table.rawset(n(3), n(30)).unwrap();
        table.rawset(n(1), Value::Nil).unwrap();
        table.rawset(n(1), n(10)).unwrap();
        assert_eq!(
            table.entries().collect::<Vec<_>>(),
            [(n(3), n(30)), (n(2), n(2)), (n(1), n(10))]
        );
    }

    #[test]
    fn cursor_crosses_compaction_even_if_its_last_key_is_removed() {
        let mut table = Table::default();
        for key in 1..=5 {
            table.rawset(n(key), n(key)).unwrap();
        }
        let mut cursor = TableCursor::default();
        assert_eq!(table.next(&mut cursor), Some((n(1), n(1))));
        assert_eq!(table.next(&mut cursor), Some((n(2), n(2))));
        for key in [1, 2, 4] {
            table.rawset(n(key), Value::Nil).unwrap();
        }
        table.rawset(n(2), n(20)).unwrap();
        assert_eq!(table.next(&mut cursor), Some((n(3), n(3))));
        assert_eq!(table.next(&mut cursor), Some((n(5), n(5))));
        assert_eq!(table.next(&mut cursor), Some((n(2), n(20))));
        assert_eq!(table.next(&mut cursor), None);
    }

    #[test]
    fn length_follows_the_upstream_border_search() {
        let mut table = Table::default();
        for key in [1, 3, 4] {
            table.rawset(n(key), Value::Bool(true)).unwrap();
        }
        // KahluaUtil.java:323–336 with high=6 tries 3 (present), 5 (absent), 4 (present).
        assert_eq!(table.len(), 4);
        table.rawset(n(3), Value::Nil).unwrap();
        // high=4 tries 2 (absent), 1 (present) and stops at the first hole.
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn keys_use_java_double_equality() {
        let mut table = Table::default();
        table.rawset(Value::Number(0.0), n(1)).unwrap();
        table.rawset(Value::Number(-0.0), n(2)).unwrap();
        table.rawset(Value::Number(f64::NAN), n(3)).unwrap();
        table
            .rawset(Value::Number(f64::from_bits(0xfff8_0000_0000_0012)), n(4))
            .unwrap();
        assert_eq!(table.rawget(Value::Number(0.0)), n(1));
        assert_eq!(table.rawget(Value::Number(-0.0)), n(2));
        assert_eq!(table.rawget(Value::Number(f64::NAN)), n(4));
        assert_eq!(table.rawget(Value::Nil), Value::Nil);
        assert_eq!(table.entries().count(), 3);
    }

    /// KahluaArray.java:85–112, worked through by hand: the length is the highest assigned index, a
    /// nil at the end shortens it to the next value below, and a nil anywhere else is a hole.
    #[test]
    fn an_array_length_is_its_highest_assigned_index() {
        let mut array = Table::new_array();
        assert_eq!(array.len(), 0);
        assert!(array.is_empty());
        array.rawset(n(10), n(1)).unwrap();
        assert_eq!(array.len(), 10);
        array.rawset(n(10), Value::Nil).unwrap();
        assert_eq!(array.len(), 0);
        array.rawset(n(1), n(1)).unwrap();
        array.rawset(n(2), n(2)).unwrap();
        assert_eq!(array.len(), 2);
        // A nil below the end leaves the length where it is, and leaves the hole.
        array.rawset(n(1), Value::Nil).unwrap();
        assert_eq!(array.len(), 2);
        assert_eq!(array.rawget(n(1)), Value::Nil);
        assert_eq!(array.entries().collect::<Vec<_>>(), [(n(2), n(2))]);
        array.rawset(n(2), Value::Nil).unwrap();
        assert_eq!(array.len(), 0);
        // A nil past the end is dropped: no growth, no error, no length.
        array.rawset(n(1000), Value::Nil).unwrap();
        assert_eq!(array.len(), 0);
        assert_eq!(array.allocation_size(), 16 * size_of::<Value>());
    }

    /// `rawget` reads through `Double.intValue()`, so a fractional key truncates towards zero and
    /// any other key reads as absent rather than failing.
    #[test]
    fn an_array_reads_every_key_but_sets_only_its_own_indices() {
        let mut array = Table::new_array();
        array.rawset(n(1), n(40)).unwrap();
        assert_eq!(array.rawget(Value::Number(1.75)), n(40));
        assert_eq!(array.rawget(Value::Bool(true)), Value::Nil);
        assert_eq!(array.rawget(Value::Nil), Value::Nil);
        assert_eq!(array.rawget(Value::Number(-3.0)), Value::Nil);
        // getKeyIndex gives -1 for a non-number, and `rawset` reports that as an invalid key.
        assert_eq!(array.rawset(Value::Bool(true), n(1)), Err(BadSet::InvalidKey));
        assert_eq!(array.rawset(Value::Nil, n(1)), Err(BadSet::InvalidKey));
        // -1 is the one index that collides with that marker, so Kahlua calls it an invalid key too.
        assert_eq!(array.rawset(Value::Number(-1.0), n(1)), Err(BadSet::InvalidKey));
        assert_eq!(array.rawset(Value::Number(0.0), n(1)), Err(BadSet::IndexOutOfRange(0)));
        assert_eq!(
            array.rawset(Value::Number(-2.5), n(1)),
            Err(BadSet::IndexOutOfRange(-2))
        );
    }

    /// KahluaArray.java:31–67: 1..len(), the holes skipped, and nothing once it has run out.
    #[test]
    fn an_array_iterates_its_indices_in_order_and_skips_the_holes() {
        let mut array = Table::new_array();
        for key in [1, 2, 3, 4] {
            array.rawset(n(key), n(key * 10)).unwrap();
        }
        array.rawset(n(2), Value::Nil).unwrap();
        let mut cursor = TableCursor::default();
        assert_eq!(array.next(&mut cursor), Some((n(1), n(10))));
        assert_eq!(array.next(&mut cursor), Some((n(3), n(30))));
        assert_eq!(array.next(&mut cursor), Some((n(4), n(40))));
        assert_eq!(array.next(&mut cursor), None);
        // The iterator re-reads the length, so what the array grows by now is still walked.
        array.rawset(n(5), n(50)).unwrap();
        assert_eq!(array.next(&mut cursor), Some((n(5), n(50))));
        assert_eq!(array.next(&mut cursor), None);
    }

    /// `new Object[2 * index - 1]`, copied from the sixteen an array starts with.
    #[test]
    fn an_array_grows_to_twice_the_index_it_was_given() {
        let mut array = Table::new_array();
        assert_eq!(array.cost(n(16), n(1)), 0);
        assert_eq!(array.cost(n(17), n(1)), 17 * size_of::<Value>());
        // A nil never grows the array, whatever index it is given.
        assert_eq!(array.cost(n(400), Value::Nil), 0);
        array.rawset(n(400), n(1)).unwrap();
        assert_eq!(array.allocation_size(), 799 * size_of::<Value>());
        assert_eq!(array.cost(n(400), n(2)), 0);
    }
}
