use kahlua_compiler::opcode::*;

use super::{
    ReturnTo, Vm,
    execute::{Args, CallStyle},
};
use crate::{
    Error, TableRef, Value, ValueType,
    number::{MAX_NUMBER_UNITS, number_to_string, parse_number},
};

const MAX_INDEX_RECURSION: usize = 100;

macro_rules! names {
    ($($variant:ident => $text:literal),+ $(,)?) => {
        /// The keys the VM itself looks up. The state interns them once and holds them, so a
        /// metamethod lookup costs a metatable read and one raw get, not a hash and a probe.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub(crate) enum Name {
            $($variant),+
        }

        impl Name {
            pub(crate) const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub(crate) const fn text(self) -> &'static str {
                match self {
                    $(Self::$variant => $text),+
                }
            }
        }
    };
}

names! {
    Index => "__index",
    NewIndex => "__newindex",
    Call => "__call",
    Add => "__add",
    Sub => "__sub",
    Mul => "__mul",
    Div => "__div",
    Mod => "__mod",
    Pow => "__pow",
    Unm => "__unm",
    Concat => "__concat",
    Len => "__len",
    Eq => "__eq",
    Lt => "__lt",
    Le => "__le",
    ToString => "__tostring",
    Metatable => "__metatable",
    ClassMetatables => "__classmetatables",
}

/// The metamethod of each opcode in `OP_ADD..=OP_POW`, and of each in `OP_EQ..=OP_LE`.
const ARITHMETIC: [Name; 6] = [Name::Add, Name::Sub, Name::Mul, Name::Div, Name::Mod, Name::Pow];
const COMPARISON: [Name; 3] = [Name::Eq, Name::Lt, Name::Le];

pub(super) enum Lookup {
    Value(Value),
    Call(Value),
}

impl Vm {
    pub(crate) fn metatable(&self, value: Value) -> Option<TableRef> {
        match value {
            Value::Table(table) => self.heap.table(table).metatable(),
            Value::Nil => None,
            // KahluaThread.java:1161–1163 looks a non-table object's metatable up in the
            // environment's `__classmetatables`, keyed by its Java class; a host userdata is keyed
            // by the class name it was created with.
            Value::Userdata(reference) => self
                .heap
                .userdata_class(reference)
                .and_then(|class| self.class_metatable(class))
                .or(self.metatables[value.kind() as usize]),
            _ => self.metatables[value.kind() as usize],
        }
    }

    fn class_metatable(&self, class: crate::StrRef) -> Option<TableRef> {
        let classes = self
            .heap
            .rawget(self.environment(), Value::Str(self.name(Name::ClassMetatables)));
        match classes {
            Value::Table(classes) => match self.heap.rawget(classes, Value::Str(class)) {
                Value::Table(metatable) => Some(metatable),
                _ => None,
            },
            _ => None,
        }
    }

    /// The environment's `__classmetatables`, made on demand as `KahluaUtil.getClassMetatables` does.
    pub(crate) fn class_metatables(&mut self) -> Result<TableRef, Error> {
        let env = self.environment();
        let key = Value::Str(self.name(Name::ClassMetatables));
        if let Value::Table(table) = self.heap.rawget(env, key) {
            return Ok(table);
        }
        let table = self.heap.new_table()?;
        self.heap.rawset(env, key, Value::Table(table))?;
        Ok(table)
    }

    pub(crate) fn set_type_metatable(&mut self, kind: ValueType, table: Option<TableRef>) {
        self.metatables[kind as usize] = table;
    }

    pub(crate) fn name(&self, name: Name) -> crate::StrRef {
        self.names[name as usize]
    }

    pub(crate) fn meta(&self, value: Value, name: Name) -> Value {
        self.metatable(value)
            .map_or(Value::Nil, |table| self.heap.rawget(table, Value::Str(self.name(name))))
    }

    pub(crate) fn named_rawget(&self, table: TableRef, name: &str) -> Value {
        self.heap
            .find_string(name)
            .map_or(Value::Nil, |name| self.heap.rawget(table, Value::Str(name)))
    }

    fn binary_meta(&self, lhs: Value, rhs: Value, name: Name) -> Value {
        let first = self.meta(lhs, name);
        if first.is_nil() { self.meta(rhs, name) } else { first }
    }

    pub(super) fn find_index(&self, object: Value, key: Value) -> Result<Lookup, Error> {
        let mut current = object;
        for _ in 0..MAX_INDEX_RECURSION {
            if let Value::Table(table) = current {
                let value = self.heap.rawget(table, key);
                if !value.is_nil() {
                    return Ok(Lookup::Value(value));
                }
            }
            match self.meta(current, Name::Index) {
                Value::Nil if matches!(current, Value::Table(_)) => return Ok(Lookup::Value(Value::Nil)),
                Value::Nil => {
                    return Err(Error::runtime(format!(
                        "attempted index of non-table: {}",
                        self.java_string(current, false)
                    )));
                }
                fun @ Value::Function(_) => return Ok(Lookup::Call(fun)),
                next => current = next,
            }
        }
        Err(Error::runtime("loop in gettable"))
    }

    pub(super) fn find_newindex(&mut self, object: Value, key: Value, value: Value) -> Result<Option<Value>, Error> {
        let mut current = object;
        for _ in 0..MAX_INDEX_RECURSION {
            let meta = self.meta(current, Name::NewIndex);
            if let Value::Table(table) = current {
                if meta.is_nil() || !self.heap.rawget(table, key).is_nil() {
                    self.heap.rawset(table, key, value)?;
                    return Ok(None);
                }
            }
            match meta {
                Value::Nil => return Err(Error::runtime("attempted index of non-table")),
                fun @ Value::Function(_) => return Ok(Some(fun)),
                next => current = next,
            }
        }
        Err(Error::runtime("loop in settable"))
    }

    pub(super) fn get_index(&mut self, object: Value, key: Value, dest: usize) -> Result<(), Error> {
        match self.find_index(object, key)? {
            Lookup::Value(value) => {
                self.set(dest, value);
                Ok(())
            }
            Lookup::Call(fun) => self.meta_call(fun, [object, key, Value::Nil], ReturnTo::One(dest)),
        }
    }

    pub(super) fn set_index(&mut self, object: Value, key: Value, value: Value) -> Result<(), Error> {
        if let Some(fun) = self.find_newindex(object, key, value)? {
            self.meta_call(fun, [object, key, value], ReturnTo::Discard)?;
        }
        Ok(())
    }

    pub(super) fn meta_call(&mut self, fun: Value, args: [Value; 3], to: ReturnTo) -> Result<(), Error> {
        self.start_call(fun, Args::Slice(&args), to, CallStyle::Direct)
    }

    pub(crate) fn raw_number(&self, value: Value) -> Option<f64> {
        match value {
            Value::Number(n) => Some(n),
            Value::Str(s) => parse_number(&self.heap.string(s).to_utf8_lossy(), 10),
            _ => None,
        }
    }

    pub(crate) fn raw_string(&mut self, value: Value) -> Result<Option<crate::StrRef>, Error> {
        match value {
            Value::Str(s) => Ok(Some(s)),
            Value::Number(n) => self.heap.intern(&number_to_string(n)).map(Some),
            _ => Ok(None),
        }
    }

    pub(super) fn arithmetic(&mut self, opcode: u32, lhs: Value, rhs: Value, dest: usize) -> Result<(), Error> {
        if let (Some(x), Some(y)) = (self.raw_number(lhs), self.raw_number(rhs)) {
            let value = match opcode {
                OP_ADD => x + y,
                OP_SUB => x - y,
                OP_MUL => x * y,
                OP_DIV => x / y,
                OP_MOD if y == 0.0 => f64::NAN,
                OP_MOD => x - f64::from((x / y) as i32) * y,
                OP_POW => {
                    if x.abs() == 1.0 && (y.is_infinite() || y.is_nan()) {
                        f64::NAN
                    } else {
                        x.powf(y)
                    }
                }
                _ => unreachable!(),
            };
            self.set(dest, Value::Number(value));
        } else {
            let name = ARITHMETIC[(opcode - OP_ADD) as usize];
            let fun = self.binary_meta(lhs, rhs, name);
            if fun.is_nil() {
                return Err(Error::runtime(format!("{} not defined for operands", name.text())));
            }
            self.meta_call(fun, [lhs, rhs, Value::Nil], ReturnTo::One(dest))?;
        }
        Ok(())
    }

    pub(super) fn compare(&mut self, opcode: u32, mut lhs: Value, mut rhs: Value, skip_if: bool) -> Result<(), Error> {
        let comparison = match (lhs, rhs) {
            (Value::Number(x), Value::Number(y)) => Some(match opcode {
                OP_EQ => x == y,
                OP_LT => x < y,
                _ => x <= y,
            }),
            (Value::Str(x), Value::Str(y)) => Some(if opcode == OP_EQ {
                x == y
            } else {
                let ordering = self.heap.string(x).units().cmp(self.heap.string(y).units());
                ordering.is_lt() || (opcode == OP_LE && ordering.is_eq())
            }),
            _ if opcode == OP_EQ && lhs == rhs => Some(true),
            _ => None,
        };

        if let Some(result) = comparison {
            if result == skip_if {
                self.advance(1);
            }
            return Ok(());
        }

        let name = COMPARISON[(opcode - OP_EQ) as usize];
        let mut fun = self.comparison_meta(lhs, rhs, name);
        let mut invert = false;
        if fun.is_nil() && opcode == OP_LE {
            fun = self.comparison_meta(lhs, rhs, Name::Lt);
            std::mem::swap(&mut lhs, &mut rhs);
            invert = true;
        }
        if !fun.is_nil() {
            self.meta_call(fun, [lhs, rhs, Value::Nil], ReturnTo::Compare { invert, skip_if })?;
        } else if opcode != OP_EQ {
            return Err(Error::runtime(format!("{} not defined for operand", name.text())));
        } else if !skip_if {
            self.advance(1);
        }
        Ok(())
    }

    fn comparison_meta(&self, lhs: Value, rhs: Value, name: Name) -> Value {
        let left = self.meta(lhs, name);
        if left == self.meta(rhs, name) { left } else { Value::Nil }
    }

    pub(super) fn concat(
        &mut self,
        dest: usize,
        first: usize,
        mut next: usize,
        mut result: Value,
    ) -> Result<(), Error> {
        if next > first && Self::raw_concat(result) {
            let upper = next;
            while next > first && Self::raw_concat(self.get(next - 1)) {
                next -= 1;
            }
            if next < upper {
                // The join buffer is real allocation sized by Lua input, so a memory limit has to
                // bound it before it is built: under a limit L, `s = s .. s` with `#s` near L/2
                // would otherwise build about 2L bytes of uncharged scratch before failing.
                let bytes = self.join_bytes(next, upper, result);
                self.heap.charge(bytes)?;
                let joined = self.join(next, upper, result, bytes / size_of::<u16>());
                self.heap.release(bytes);
                result = Value::Str(joined?);
            }
        }
        if next == first {
            self.set(dest, result);
        } else {
            let left = self.get(next - 1);
            let fun = self.binary_meta(left, result, Name::Concat);
            if fun.is_nil() {
                return Err(Error::runtime(format!(
                    "__concat not defined for operands: {} and {}",
                    self.java_string(left, false),
                    self.java_string(result, false)
                )));
            }
            self.meta_call(
                fun,
                [left, result, Value::Nil],
                ReturnTo::Concat {
                    dest,
                    first,
                    next: next - 1,
                },
            )?;
        }
        Ok(())
    }

    fn raw_concat(value: Value) -> bool {
        matches!(value, Value::Str(_) | Value::Number(_))
    }

    /// An upper bound, in bytes, on the buffer [`Self::join`] will build.
    fn join_bytes(&self, next: usize, upper: usize, result: Value) -> usize {
        self.active().stack[next..upper]
            .iter()
            .copied()
            .chain([result])
            .map(|value| match value {
                Value::Str(string) => self.heap.string(string).len(),
                _ => MAX_NUMBER_UNITS,
            })
            .sum::<usize>()
            * size_of::<u16>()
    }

    /// Folds a run of strings and numbers into one interned string, as Kahlua's `StringBuffer` does.
    fn join(&mut self, next: usize, upper: usize, result: Value, units: usize) -> Result<crate::StrRef, Error> {
        let mut buffer = Vec::with_capacity(units);
        for value in self.active().stack[next..upper].iter().copied().chain([result]) {
            match value {
                Value::Str(string) => buffer.extend(self.heap.string(string).units()),
                Value::Number(number) => buffer.extend(number_to_string(number).encode_utf16()),
                _ => unreachable!("only strings and numbers fold without a metamethod"),
            }
        }
        self.heap.intern_units(&buffer)
    }

    pub(crate) fn java_string(&self, value: Value, lua_nil: bool) -> String {
        match value {
            Value::Nil => if lua_nil { "nil" } else { "null" }.into(),
            Value::Str(s) => self.heap.string(s).to_utf8_lossy(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) if n.is_nan() => "NaN".into(),
            Value::Number(n) if n.is_infinite() => if n.is_sign_negative() { "-Infinity" } else { "Infinity" }.into(),
            Value::Number(n) if n.fract() == 0.0 && n.abs() < 1e7 => format!("{n:.1}"),
            Value::Number(n) => number_to_string(n),
            Value::Table(t) => format!("table 0x{}", t.index),
            Value::Function(f) if f.is_native() => self.heap.native(f).name.to_string(),
            Value::Function(f) => {
                let proto = self.heap.protos.get(self.heap.closure(f).proto.into());
                if let Some(line) = proto.lines.first() {
                    format!("function {}:{line}", proto.source)
                } else {
                    format!("function[{}]", f.index)
                }
            }
            Value::Thread(t) => format!("se.krka.kahlua.vm.Coroutine@{:x}", t.index),
            Value::Userdata(u) => format!("userdata 0x{}", u.index),
        }
    }

    pub(crate) fn cast_error(&self, value: Value, expected: &str) -> Error {
        let class = match value {
            Value::Nil => return Error::runtime("null"),
            Value::Bool(_) => "java.lang.Boolean",
            Value::Number(_) => "java.lang.Double",
            Value::Str(_) => "java.lang.String",
            Value::Table(_) => "se.krka.kahlua.j2se.KahluaTableImpl",
            Value::Function(f) if !f.is_native() => "se.krka.kahlua.vm.LuaClosure",
            Value::Function(_) => "se.krka.kahlua.vm.JavaFunction",
            Value::Thread(_) => "se.krka.kahlua.vm.Coroutine",
            Value::Userdata(_) => "java.lang.Object",
        };
        Error::runtime(format!("{class} cannot be cast to {expected}"))
    }
}
