use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::mem::size_of;

use crate::{TableRef, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Key {
    Bool(bool),
    Number(u64),
    Str(crate::StrRef),
    Table(TableRef),
    Function(crate::FnRef),
    Thread(crate::CoRef),
    Userdata(crate::UdRef),
}

impl Key {
    fn new(value: Value) -> Option<Self> {
        Some(match value {
            Value::Nil => return None,
            Value::Bool(v) => Self::Bool(v),
            Value::Number(v) => Self::Number(if v.is_nan() { f64::NAN.to_bits() } else { v.to_bits() }),
            Value::Str(v) => Self::Str(v),
            Value::Table(v) => Self::Table(v),
            Value::Function(v) => Self::Function(v),
            Value::Thread(v) => Self::Thread(v),
            Value::Userdata(v) => Self::Userdata(v),
        })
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
    pub(crate) metatable: Option<TableRef>,
}

impl Table {
    pub fn rawget(&self, key: Value) -> Value {
        Key::new(key)
            .and_then(|key| self.positions.get(&key))
            .and_then(|&i| self.entries[i].pair)
            .map_or(Value::Nil, |(_, value)| value)
    }

    pub(crate) fn rawset(&mut self, key: Value, value: Value) {
        let index_key = Key::new(key).expect("heap rejects nil keys");
        if value.is_nil() {
            if let Some(i) = self.positions.remove(&index_key) {
                self.entries[i].pair = None;
                self.tombstones += 1;
                if self.tombstones > self.positions.len() {
                    self.entries.retain(|entry| entry.pair.is_some());
                    for (i, (key, _)) in self.entries.iter().filter_map(|entry| entry.pair).enumerate() {
                        *self.positions.get_mut(&Key::new(key).unwrap()).unwrap() = i;
                    }
                    self.tombstones = 0;
                    self.version += 1;
                }
            }
        } else if let Some(&i) = self.positions.get(&index_key) {
            self.entries[i].pair = Some((key, value));
        } else {
            self.serial += 1;
            self.positions.insert(index_key, self.entries.len());
            self.entries.push(Entry {
                serial: self.serial,
                pair: Some((key, value)),
            });
        }
    }

    pub(crate) fn allocation_size(&self) -> usize {
        self.entries.len() * size_of::<Entry>() + self.positions.len() * size_of::<(Key, usize)>()
    }

    pub(crate) fn insertion_cost(&self, key: Value, value: Value) -> usize {
        if !value.is_nil() && self.rawget(key).is_nil() {
            size_of::<Entry>() + size_of::<(Key, usize)>()
        } else {
            0
        }
    }

    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }

    pub fn len(&self) -> usize {
        let (mut low, mut high) = (0, 2 * self.positions.len());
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

    pub fn entries(&self) -> impl Iterator<Item = (Value, Value)> + '_ {
        self.entries.iter().filter_map(|entry| entry.pair)
    }

    pub fn next(&self, cursor: &mut TableCursor) -> Option<(Value, Value)> {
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
            table.rawset(n(key), n(key));
        }
        table.rawset(n(3), n(30));
        table.rawset(n(1), Value::Nil);
        table.rawset(n(1), n(10));
        assert_eq!(
            table.entries().collect::<Vec<_>>(),
            [(n(3), n(30)), (n(2), n(2)), (n(1), n(10))]
        );
    }

    #[test]
    fn cursor_crosses_compaction_even_if_its_last_key_is_removed() {
        let mut table = Table::default();
        for key in 1..=5 {
            table.rawset(n(key), n(key));
        }
        let mut cursor = TableCursor::default();
        assert_eq!(table.next(&mut cursor), Some((n(1), n(1))));
        assert_eq!(table.next(&mut cursor), Some((n(2), n(2))));
        for key in [1, 2, 4] {
            table.rawset(n(key), Value::Nil);
        }
        table.rawset(n(2), n(20));
        assert_eq!(table.next(&mut cursor), Some((n(3), n(3))));
        assert_eq!(table.next(&mut cursor), Some((n(5), n(5))));
        assert_eq!(table.next(&mut cursor), Some((n(2), n(20))));
        assert_eq!(table.next(&mut cursor), None);
    }

    #[test]
    fn length_follows_the_upstream_border_search() {
        let mut table = Table::default();
        for key in [1, 3, 4] {
            table.rawset(n(key), Value::Bool(true));
        }
        // KahluaUtil.java:323–336 with high=6 tries 3 (present), 5 (absent), 4 (present).
        assert_eq!(table.len(), 4);
        table.rawset(n(3), Value::Nil);
        // high=4 tries 2 (absent), 1 (present) and stops at the first hole.
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn keys_use_java_double_equality() {
        let mut table = Table::default();
        table.rawset(Value::Number(0.0), n(1));
        table.rawset(Value::Number(-0.0), n(2));
        table.rawset(Value::Number(f64::NAN), n(3));
        table.rawset(Value::Number(f64::from_bits(0xfff8_0000_0000_0012)), n(4));
        assert_eq!(table.rawget(Value::Number(0.0)), n(1));
        assert_eq!(table.rawget(Value::Number(-0.0)), n(2));
        assert_eq!(table.rawget(Value::Number(f64::NAN)), n(4));
        assert_eq!(table.rawget(Value::Nil), Value::Nil);
        assert_eq!(table.entries().count(), 3);
    }
}
