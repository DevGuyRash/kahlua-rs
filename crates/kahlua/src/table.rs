use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::mem::size_of;

use crate::{TableRef, Value, value::FieldKey};

/// Own non-nil fields stay valid until their key is written or the collector
/// can recycle a table or string index.
pub(crate) const FIELD_CACHE_SIZE: usize = 4096;

#[derive(Clone, Copy)]
#[repr(C, align(32))]
pub(crate) struct CachedField {
    identity: u64,
    value: Value,
    epoch: u32,
    #[cfg(debug_assertions)]
    generation: u32,
}

const _: () = assert!(
    size_of::<CachedField>() == 32
        && std::mem::offset_of!(CachedField, value) == 8
        && std::mem::offset_of!(CachedField, epoch) == 24
);

const EMPTY_FIELD: CachedField = CachedField {
    identity: u64::MAX,
    value: Value::Nil,
    epoch: 0,
    #[cfg(debug_assertions)]
    generation: 0,
};

pub(crate) struct FieldValues {
    entries: Box<[CachedField; FIELD_CACHE_SIZE]>,
    pub(crate) epoch: u32,
}

impl Default for FieldValues {
    fn default() -> Self {
        Self {
            entries: vec![EMPTY_FIELD; FIELD_CACHE_SIZE]
                .into_boxed_slice()
                .try_into()
                .ok()
                .expect("fixed cache length"),
            epoch: 1,
        }
    }
}

impl FieldValues {
    pub(crate) fn entries(&mut self) -> &mut [CachedField; FIELD_CACHE_SIZE] {
        &mut self.entries
    }

    pub(crate) fn clear(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.entries.fill(EMPTY_FIELD);
            self.epoch = 1;
        }
    }
}

impl CachedField {
    pub(crate) fn slot(entries: &mut [Self; FIELD_CACHE_SIZE], table: TableRef, key: FieldKey) -> &mut Self {
        &mut entries[((table.index.wrapping_mul(31) ^ key.0) as usize) % FIELD_CACHE_SIZE]
    }

    fn identity(table: TableRef, key: FieldKey) -> u64 {
        (u64::from(table.index) << 32) | u64::from(key.0)
    }

    pub(crate) fn read(&self, table: TableRef, key: FieldKey, epoch: u32) -> Option<Value> {
        if self.identity != Self::identity(table, key) || self.epoch != epoch {
            return None;
        }
        #[cfg(debug_assertions)]
        debug_assert_eq!(self.generation, table.generation);
        debug_assert!(!self.value.is_nil());
        Some(self.value)
    }

    pub(crate) fn write(&mut self, table: TableRef, key: FieldKey, value: Value, epoch: u32) {
        *self = Self {
            identity: Self::identity(table, key),
            value,
            epoch,
            #[cfg(debug_assertions)]
            generation: table.generation,
        };
    }
}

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
/// Its length is the highest occupied index rather than a border, so a nil below the length is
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

impl Place {
    pub(crate) fn slot(&self) -> Option<usize> {
        self.at
    }
}

/// An insertion-ordered cursor. The serial preserves its place if its last key is removed.
///
/// A cursor over a snapshot (`TableCursor::over_keys`) walks the keys its userdata holds instead, as the game's
/// `KahluaTableImpl.iterator` walks the keys it copied when it was made.
#[derive(Clone, Debug, Default)]
pub struct TableCursor {
    index: usize,
    version: u64,
    serial: u64,
    keys: bool,
}

impl TableCursor {
    /// A cursor over the keys its userdata holds, taken when `pairs` was called.
    pub(crate) fn over_keys() -> Self {
        Self {
            keys: true,
            ..Self::default()
        }
    }

    /// For a cursor over a snapshot, the position of the next key in it, advancing past it; `None` for a
    /// cursor over the live table.
    pub(crate) fn next_key(&mut self) -> Option<usize> {
        self.keys.then(|| {
            self.index += 1;
            self.index - 1
        })
    }
}

#[derive(Default)]
struct Ordered {
    entries: Vec<Entry>,
    positions: HashMap<Key, usize, BuildHasherDefault<TableHasher>>,
    tombstones: usize,
    version: u64,
    serial: u64,
}

/// Consecutive positive keys need neither stored keys nor insertion serials.
/// The first hole or mixed key promotes the sequence to the ordered map.
enum Storage {
    Sequence(Vec<Value>),
    Ordered(Ordered),
    Array(Box<Array>),
}

impl Default for Storage {
    fn default() -> Self {
        Self::Sequence(Vec::new())
    }
}

#[derive(Default)]
pub struct Table {
    storage: Storage,
    metatable: Option<TableRef>,
}

const ENTRY_BYTES: usize = size_of::<Entry>() + size_of::<(Key, usize)>();

impl Ordered {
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

    #[inline(always)]
    pub(crate) fn number(&self, number: f64) -> Value {
        if let Some(Some((Value::Number(stored), value))) =
            self.entries.get(Table::number_slot(number)).map(|entry| entry.pair)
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

    pub fn rawget(&self, key: Value) -> Value {
        Key::new(key)
            .and_then(|key| self.position(key))
            .and_then(|i| self.entries[i].pair)
            .map_or(Value::Nil, |(_, value)| value)
    }

    /// Tables built by the same constructor tend to put a field at the same insertion position.
    /// The hint carries only an offset. Checking the live key works across tables, compaction,
    /// and reuse of arena slots without invalidation or keeping heap objects alive.
    #[inline(always)]
    pub(crate) fn field(&self, key: FieldKey, hint: &mut usize) -> Value {
        if let Some(Some((Value::Str(stored), value))) = self.entries.get(*hint).map(|entry| entry.pair) {
            if FieldKey::from(stored) == key {
                return value;
            }
        }
        if self.positions.is_empty() {
            return Value::Nil;
        }
        self.indexed_field(key, hint)
    }

    #[inline(never)]
    fn indexed_field(&self, key: FieldKey, hint: &mut usize) -> Value {
        let key = Key {
            tag: 3,
            bits: u64::from(key.0),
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

    fn rawset_at(&mut self, place: Place, key: Value, value: Value) -> Result<(), BadSet> {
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

    fn len(&self) -> usize {
        if self.positions.is_empty() && self.tombstones == 0 {
            return self.entries.len();
        }
        let (mut low, mut high) = (0, 2 * (self.entries.len() - self.tombstones));
        while low < high {
            let middle = low + (high - low).div_ceil(2);
            if self.number(middle as f64).is_nil() {
                high = middle - 1;
            } else {
                low = middle;
            }
        }
        while !self.number((low + 1) as f64).is_nil() {
            low += 1;
        }
        low
    }

    fn next(&self, cursor: &mut TableCursor) -> Option<(Value, Value)> {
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

pub(crate) struct TableEdit<'a> {
    table: &'a mut Table,
    fields: &'a mut [CachedField; FIELD_CACHE_SIZE],
    reference: TableRef,
    epoch: u32,
}

impl std::ops::Deref for TableEdit<'_> {
    type Target = Table;

    fn deref(&self) -> &Table {
        self.table
    }
}

impl TableEdit<'_> {
    fn record(&mut self, key: Value, value: Value) {
        if let Value::Str(s) = key {
            let epoch = if value.is_nil() { 0 } else { self.epoch };
            CachedField::slot(self.fields, self.reference, s.into()).write(self.reference, s.into(), value, epoch);
        }
    }

    pub(crate) fn replace_at(&mut self, at: usize, key: Value, value: Value) -> bool {
        if self.table.replace_at(at, key, value) {
            self.record(key, value);
            true
        } else {
            false
        }
    }

    pub(crate) fn rawset_at(&mut self, place: Place, key: Value, value: Value) -> Result<(), BadSet> {
        self.table.rawset_at(place, key, value)?;
        self.record(key, value);
        Ok(())
    }
}

impl Table {
    pub(crate) fn edit<'a>(
        &'a mut self,
        fields: &'a mut [CachedField; FIELD_CACHE_SIZE],
        reference: TableRef,
        epoch: u32,
    ) -> TableEdit<'a> {
        TableEdit {
            table: self,
            fields,
            reference,
            epoch,
        }
    }

    /// Every integer in 1..=i32::MAX is represented exactly at an offset above
    /// 2^52. Its low bits give the index without a saturating float-to-int cast.
    /// Other keys can give any hint: the entry must still contain the original key.
    #[inline]
    pub(crate) fn number_slot(number: f64) -> usize {
        const BIAS: f64 = (1u64 << 52) as f64;
        ((number + BIAS).to_bits() as u32).wrapping_sub(1) as usize
    }

    pub(crate) fn next_integer(&self, previous: f64) -> Option<(Value, Value)> {
        let index = previous + 1.0;
        let value = self.number(index);
        (!value.is_nil()).then_some((Value::Number(index), value))
    }

    pub(crate) fn new_array() -> Self {
        Self {
            storage: Storage::Array(Box::new(Array::new())),
            metatable: None,
        }
    }

    pub fn is_array(&self) -> bool {
        matches!(self.storage, Storage::Array(_))
    }

    pub fn metatable(&self) -> Option<TableRef> {
        self.metatable
    }

    pub(crate) fn set_metatable(&mut self, metatable: Option<TableRef>) {
        self.metatable = metatable;
    }

    pub(crate) fn next_slot(&self) -> usize {
        match &self.storage {
            Storage::Sequence(values) => values.len(),
            Storage::Ordered(map) => map.entries.len(),
            Storage::Array(_) => 0,
        }
    }

    #[inline(always)]
    pub(crate) fn number(&self, n: f64) -> Value {
        match &self.storage {
            Storage::Sequence(values) => {
                let at = Self::number_slot(n);
                if let Some(&value) = values.get(at) {
                    if n == (at + 1) as f64 {
                        return value;
                    }
                }
                Value::Nil
            }
            Storage::Ordered(map) => map.number(n),
            Storage::Array(array) => array.rawget(Value::Number(n)),
        }
    }

    pub fn rawget(&self, key: Value) -> Value {
        if let Value::Number(n) = key {
            return self.number(n);
        }
        match &self.storage {
            Storage::Ordered(map) => map.rawget(key),
            _ => Value::Nil,
        }
    }

    pub(crate) fn sequence(&self) -> Option<&[Value]> {
        match &self.storage {
            Storage::Sequence(values) => Some(values),
            _ => None,
        }
    }

    /// The caller keeps the lookup key alive, and entries keep the stored
    /// keys alive. Their arena indices identify them throughout the lookup.
    #[inline(always)]
    pub(crate) fn field(&self, key: FieldKey, hint: &mut usize) -> Value {
        match &self.storage {
            Storage::Ordered(map) => map.field(key, hint),
            _ => Value::Nil,
        }
    }

    fn replace_at(&mut self, at: usize, key: Value, value: Value) -> bool {
        match &mut self.storage {
            Storage::Sequence(values) => {
                if let (Some(slot), Value::Number(n)) = (values.get_mut(at), key) {
                    if n == (at + 1) as f64 {
                        *slot = value;
                        return true;
                    }
                }
                false
            }
            Storage::Ordered(map) => map.replace_at(at, key, value),
            Storage::Array(_) => false,
        }
    }

    pub(crate) fn place(&self, key: Value) -> Place {
        let key = Key::new(key);
        let at = key.and_then(|k| match &self.storage {
            Storage::Sequence(values) => k.array_slot().filter(|&at| at < values.len()),
            Storage::Ordered(map) => map.position(k),
            Storage::Array(_) => None,
        });
        Place { key, at }
    }

    fn rawset_at(&mut self, place: Place, key: Value, value: Value) -> Result<(), BadSet> {
        match &mut self.storage {
            Storage::Ordered(map) => return map.rawset_at(place, key, value),
            Storage::Array(array) => return array.rawset(key, value),
            Storage::Sequence(values) => {
                let Some(k) = place.key else { return Err(BadSet::NilKey) };
                if value.is_nil() {
                    if place.at.is_none() {
                        return Ok(());
                    }
                } else if let Some(at) = place.at {
                    values[at] = value;
                    return Ok(());
                } else if k.array_slot() == Some(values.len()) {
                    values.push(value);
                    return Ok(());
                }
                // A hole or out-of-order insertion needs explicit keys and
                // insertion serials. Existing cursors already count from one.
                let mut map = Ordered {
                    serial: values.len() as u64,
                    ..Ordered::default()
                };
                map.entries.extend(values.drain(..).enumerate().map(|(i, v)| Entry {
                    serial: i as u64 + 1,
                    pair: Some((Value::Number((i + 1) as f64), v)),
                }));
                map.rawset_at(place, key, value)?;
                self.storage = Storage::Ordered(map);
            }
        }
        Ok(())
    }

    pub(crate) fn allocation_size(&self) -> usize {
        match &self.storage {
            // Reserve each dense key's indexing charge at insertion. Promotion
            // on deletion must succeed even when the memory limit is full.
            Storage::Sequence(values) => values.len() * ENTRY_BYTES,
            Storage::Ordered(map) => {
                map.entries.len() * size_of::<Entry>()
                    + (map.entries.len() - map.tombstones) * size_of::<(Key, usize)>()
            }
            Storage::Array(array) => array.allocation_size(),
        }
    }

    pub(crate) fn insertion_cost(&self, place: &Place, key: Value, value: Value) -> usize {
        if let Storage::Array(array) = &self.storage {
            return array
                .growth(key, value)
                .map_or(0, |slots| (slots - array.data.len()) * size_of::<Value>());
        }
        if !value.is_nil() && place.at.is_none() {
            ENTRY_BYTES
        } else {
            0
        }
    }

    #[cfg(test)]
    pub(crate) fn rawset(&mut self, key: Value, value: Value) -> Result<(), BadSet> {
        self.rawset_at(self.place(key), key, value)
    }

    #[cfg(test)]
    pub(crate) fn cost(&self, key: Value, value: Value) -> usize {
        self.insertion_cost(&self.place(key), key, value)
    }

    pub fn is_empty(&self) -> bool {
        match &self.storage {
            Storage::Sequence(values) => values.is_empty(),
            Storage::Ordered(map) => map.entries.len() == map.tombstones,
            Storage::Array(array) => array.len == 0,
        }
    }

    /// How many entries the table holds: `KahluaTableImpl.size()`, its map's size.
    pub fn count(&self) -> usize {
        match &self.storage {
            Storage::Sequence(values) => values.len(),
            Storage::Ordered(map) => map.entries.len() - map.tombstones,
            Storage::Array(array) => array.data.iter().filter(|value| !value.is_nil()).count(),
        }
    }

    pub fn len(&self) -> usize {
        match &self.storage {
            Storage::Sequence(values) => values.len(),
            Storage::Ordered(map) => map.len(),
            Storage::Array(array) => array.len,
        }
    }

    pub fn entries(&self) -> impl Iterator<Item = (Value, Value)> + '_ {
        let (dense, ordered, array) = match &self.storage {
            Storage::Sequence(v) => (v.as_slice(), &[][..], None),
            Storage::Ordered(map) => (&[][..], map.entries.as_slice(), None),
            Storage::Array(a) => (&[][..], &[][..], Some(&**a)),
        };
        dense
            .iter()
            .enumerate()
            .map(|(i, &v)| (Value::Number((i + 1) as f64), v))
            .chain(ordered.iter().filter_map(|e| e.pair))
            .chain(array.into_iter().flat_map(Array::entries))
    }

    pub fn next(&self, cursor: &mut TableCursor) -> Option<(Value, Value)> {
        match &self.storage {
            Storage::Sequence(values) => {
                let value = *values.get(cursor.index)?;
                cursor.index += 1;
                cursor.serial = cursor.index as u64;
                Some((Value::Number(cursor.index as f64), value))
            }
            Storage::Ordered(map) => map.next(cursor),
            Storage::Array(array) => {
                while cursor.index < array.len {
                    cursor.index += 1;
                    let value = array.data[cursor.index - 1];
                    if !value.is_nil() {
                        return Some((Value::Number(cursor.index as f64), value));
                    }
                }
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_cache_discards_old_entries_when_the_epoch_wraps() {
        let mut fields = FieldValues::default();
        let table = TableRef {
            index: 0,
            #[cfg(debug_assertions)]
            generation: 0,
        };
        let key = FieldKey(1);
        let epoch = fields.epoch;
        CachedField::slot(fields.entries(), table, key).write(table, key, Value::Number(42.0), epoch);
        fields.epoch = u32::MAX;
        fields.clear();
        assert_eq!(fields.epoch, epoch);
        assert_eq!(
            CachedField::slot(fields.entries(), table, key).read(table, key, epoch),
            None
        );
    }

    #[test]
    fn field_cache_tracks_replacement_raw_writes_and_deletion() {
        let mut lua = crate::Lua::new_bare();
        let read = lua.load("local t,k = ...; return t[k]", "read field").unwrap();
        let table = lua.create_table().unwrap();
        let key = Value::Str(lua.heap_mut().intern("cached field").unwrap());
        let args = [Value::Table(table), key];

        lua.heap_mut().rawset(table, key, Value::Number(10.0)).unwrap();
        assert_eq!(lua.call(read, &args).unwrap(), [Value::Number(10.0)]);

        let heap = lua.heap_mut();
        let epoch = heap.field_values.epoch;
        let mut edit = heap
            .tables
            .get_mut(table.into())
            .edit(heap.field_values.entries(), table, epoch);
        let at = edit.place(key).slot().unwrap();
        assert!(edit.replace_at(at, key, Value::Number(20.0)));
        assert_eq!(lua.call(read, &args).unwrap(), [Value::Number(20.0)]);

        lua.heap_mut().rawset(table, key, Value::Number(30.0)).unwrap();
        assert_eq!(lua.call(read, &args).unwrap(), [Value::Number(30.0)]);

        lua.set_dialect(crate::Dialect {
            metatable_reads: true,
            ..lua.dialect()
        });
        let meta = lua.create_table().unwrap();
        lua.heap_mut().rawset(meta, key, Value::Number(40.0)).unwrap();
        lua.heap_mut().set_metatable(table, Some(meta));
        lua.heap_mut().rawset(table, key, Value::Nil).unwrap();
        assert_eq!(lua.call(read, &args).unwrap(), [Value::Number(40.0)]);
    }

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
