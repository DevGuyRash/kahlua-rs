use kahlua_compiler::opcode::*;

use super::{
    ReturnTo, Vm,
    execute::{Args, CallStyle, Flow},
};
use kahlua_java::{MAX_NUMBER_TEXT, strict, tonumber, write_number};

use crate::{Error, StrRef, TableRef, Value, ValueType};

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

pub(crate) enum Lookup {
    Value(Value),
    Call(Value),
}

impl Vm {
    pub(crate) fn metatable(&self, value: Value) -> Option<TableRef> {
        match value {
            Value::Table(table) => self.heap.table(table).metatable(),
            Value::Nil => None,
            // One class metatable per object, as `__classmetatables` gives it, before the type's own.
            Value::Userdata(user) => self
                .heap
                .userdata_metatable(user)
                .or(self.metatables[value.kind() as usize]),
            _ => self.metatables[value.kind() as usize],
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

    /// `name` in `value`'s metatable, read as Kahlua reads a table (`Heap::get`), or nil without one.
    pub(crate) fn meta(&self, value: Value, name: Name) -> Result<Value, Error> {
        match self.metatable(value) {
            Some(table) => self.heap.get(table, Value::Str(self.name(name))),
            None => Ok(Value::Nil),
        }
    }

    /// `table[name]` as Kahlua's own `KahluaTable.rawget` reads it (`Heap::get`): through the metatable where the
    /// dialect reads through it. A name never interned is a key no table holds, but its read still walks the
    /// chain (`Heap::get_absent`).
    pub(crate) fn named_get(&self, table: TableRef, name: &str) -> Result<Value, Error> {
        match self.heap.find_string(name) {
            Some(name) => self.heap.get(table, Value::Str(name)),
            None => self.heap.get_absent(table),
        }
    }

    pub(crate) fn named_rawget(&self, table: TableRef, name: &str) -> Value {
        self.heap
            .find_string(name)
            .map_or(Value::Nil, |name| self.heap.rawget(table, Value::Str(name)))
    }

    fn binary_meta(&self, lhs: Value, rhs: Value, name: Name) -> Result<Value, Error> {
        let first = self.meta(lhs, name)?;
        if first.is_nil() {
            self.meta(rhs, name)
        } else {
            Ok(first)
        }
    }

    pub(super) fn find_index(&self, object: Value, key: Value) -> Result<Lookup, Error> {
        let mut current = object;
        for _ in 0..MAX_INDEX_RECURSION {
            if let Value::Table(table) = current {
                let value = self.heap.get(table, key)?;
                if !value.is_nil() {
                    return Ok(Lookup::Value(value));
                }
            }
            match self.meta(current, Name::Index)? {
                Value::Nil if matches!(current, Value::Table(_)) => return Ok(Lookup::Value(Value::Nil)),
                Value::Nil => {
                    let mut message = Vec::new();
                    if self.dialect.java_error_messages {
                        message.extend("attempted index: ".encode_utf16());
                        self.heap.append_java_units(&mut message, key, false);
                        message.extend(" of non-table: ".encode_utf16());
                    } else {
                        message.extend("attempted index of non-table: ".encode_utf16());
                    }
                    self.heap.append_java_units(&mut message, current, false);
                    return Err(Error::runtime_units(message));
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
            let meta = self.meta(current, Name::NewIndex)?;
            if let Value::Table(table) = current {
                if meta.is_nil() || !self.heap.get(table, key)?.is_nil() {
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

    pub(super) fn meta_call(&mut self, fun: Value, args: [Value; 3], to: ReturnTo) -> Result<(), Error> {
        self.start_call(fun, Args::Slice(&args), to, CallStyle::Direct)
    }

    pub(crate) fn raw_number(&self, value: Value) -> Option<f64> {
        match value {
            Value::Number(n) => Some(n),
            Value::Str(s) => self.string_to_number(s),
            _ => None,
        }
    }

    /// `KahluaUtil.tonumber(s)`: Java's `Double.valueOf` over the string's own code units, then Kahlua's
    /// fallback for a string ending in `nan` or `inf`.
    pub(crate) fn string_to_number(&self, string: StrRef) -> Option<f64> {
        let units: Vec<u16> = self.heap.string(string).units().collect();
        tonumber(&units, 10)
    }

    pub(crate) fn raw_string(&mut self, value: Value) -> Result<Option<crate::StrRef>, Error> {
        match value {
            Value::Str(s) => Ok(Some(s)),
            Value::Number(n) => self.number_string(n).map(Some),
            _ => Ok(None),
        }
    }

    /// A number's text, interned. `tostring` and concatenation take every number through here, so
    /// it renders into a buffer on the stack: nothing is allocated unless the text is new.
    pub(crate) fn number_string(&mut self, number: f64) -> Result<crate::StrRef, Error> {
        let mut text = [0u8; MAX_NUMBER_TEXT];
        let len = write_number(number, &mut text);
        let mut units = [0u16; MAX_NUMBER_TEXT];
        for (unit, &byte) in units.iter_mut().zip(&text[..len]) {
            *unit = u16::from(byte);
        }
        self.heap.intern_units(&units[..len])
    }

    /// KahluaThread.java:1013–1061. The interpreter loop runs this inline when both operands are
    /// already numbers, which is the common case.
    pub(super) fn raw_arithmetic(opcode: u32, x: f64, y: f64) -> f64 {
        match opcode {
            OP_ADD => x + y,
            OP_SUB => x - y,
            OP_MUL => x * y,
            OP_DIV => x / y,
            OP_MOD if y == 0.0 => f64::NAN,
            OP_MOD => x - f64::from((x / y) as i32) * y,
            // `Platform.pow` is `Math.pow`, which is not Rust's `powf`: it differs in the last bit,
            // and it answers NaN for a magnitude of one raised to an infinity.
            OP_POW => strict::pow(x, y),
            _ => unreachable!("only OP_ADD..=OP_POW reach arithmetic"),
        }
    }

    /// Arithmetic on operands that are not both numbers: Kahlua's string coercion, else the
    /// metamethod.
    pub(super) fn arithmetic(&mut self, opcode: u32, lhs: Value, rhs: Value, dest: usize) -> Result<Flow, Error> {
        if let (Some(x), Some(y)) = (self.raw_number(lhs), self.raw_number(rhs)) {
            self.set(
                dest,
                Value::Number(self.dialect.boxed(Self::raw_arithmetic(opcode, x, y))),
            );
            return Ok(Flow::Same);
        }
        let name = ARITHMETIC[(opcode - OP_ADD) as usize];
        let fun = self.binary_meta(lhs, rhs, name)?;
        if fun.is_nil() {
            let message = format!("{} not defined for operands", name.text());
            return Err(if self.dialect.java_error_messages {
                self.named_lua_error(&format!("{message} in "))
            } else {
                Error::runtime(message)
            });
        }
        self.meta_call(
            fun,
            [lhs, rhs, Value::Nil],
            ReturnTo::One((dest - self.frame().base) as u8),
        )?;
        Ok(Flow::Frame)
    }

    pub(super) fn compare_numbers(opcode: u32, lhs: f64, rhs: f64) -> bool {
        match opcode {
            OP_EQ => lhs == rhs,
            OP_LT => lhs < rhs,
            OP_LE => lhs <= rhs,
            _ => unreachable!(),
        }
    }

    /// The comparison when no metamethod is needed, or `None` when one is.
    pub(super) fn raw_compare(&self, opcode: u32, lhs: Value, rhs: Value) -> Option<bool> {
        match (lhs, rhs) {
            (Value::Number(x), Value::Number(y)) => Some(Self::compare_numbers(opcode, x, y)),
            (Value::Str(x), Value::Str(y)) => Some(if opcode == OP_EQ {
                x == y
            } else {
                let ordering = self.heap.string(x).compare(self.heap.string(y));
                ordering.is_lt() || (opcode == OP_LE && ordering.is_eq())
            }),
            _ if opcode == OP_EQ && lhs == rhs => Some(true),
            _ => None,
        }
    }

    /// A comparison through a metamethod. `None` means a frame was pushed and `deliver` will decide;
    /// `Some` is the result of the one case Kahlua settles without calling: a missing `__eq`.
    pub(super) fn compare_meta(
        &mut self,
        opcode: u32,
        mut lhs: Value,
        mut rhs: Value,
        skip_if: bool,
    ) -> Result<Option<bool>, Error> {
        let name = COMPARISON[(opcode - OP_EQ) as usize];
        let mut fun = self.comparison_meta(lhs, rhs, name)?;
        let mut invert = false;
        if fun.is_nil() && opcode == OP_LE {
            fun = self.comparison_meta(lhs, rhs, Name::Lt)?;
            std::mem::swap(&mut lhs, &mut rhs);
            invert = true;
        }
        if !fun.is_nil() {
            self.meta_call(fun, [lhs, rhs, Value::Nil], ReturnTo::Compare { invert, skip_if })?;
            return Ok(None);
        }
        if opcode != OP_EQ {
            return Err(Error::runtime(format!("{} not defined for operand", name.text())));
        }
        Ok(Some(false))
    }

    fn comparison_meta(&self, lhs: Value, rhs: Value, name: Name) -> Result<Value, Error> {
        let left = self.meta(lhs, name)?;
        Ok(if left == self.meta(rhs, name)? {
            left
        } else {
            Value::Nil
        })
    }

    pub(super) fn concat(
        &mut self,
        dest: usize,
        first: usize,
        mut next: usize,
        mut result: Value,
    ) -> Result<Flow, Error> {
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
            return Ok(Flow::Same);
        } else {
            let left = self.get(next - 1);
            let fun = self.binary_meta(left, result, Name::Concat)?;
            if fun.is_nil() {
                let mut message: Vec<u16> = "__concat not defined for operands: ".encode_utf16().collect();
                self.heap.append_java_units(&mut message, left, false);
                message.extend(" and ".encode_utf16());
                self.heap.append_java_units(&mut message, result, false);
                return Err(Error::runtime_units(message));
            }
            self.meta_call(
                fun,
                [left, result, Value::Nil],
                ReturnTo::Concat {
                    dest: (dest - self.frame().base) as u8,
                    first: (first - self.frame().base) as u8,
                    next: (next - 1 - self.frame().base) as u8,
                },
            )?;
        }
        Ok(Flow::Frame)
    }

    fn raw_concat(value: Value) -> bool {
        matches!(value, Value::Str(_) | Value::Number(_))
    }

    /// An upper bound, in bytes, on the buffer [`Self::join`] will build.
    fn join_bytes(&self, next: usize, upper: usize, result: Value) -> usize {
        self.stack[next..upper]
            .iter()
            .copied()
            .chain([result])
            .map(|value| match value {
                Value::Str(string) => self.heap.string(string).len(),
                _ => MAX_NUMBER_TEXT,
            })
            .sum::<usize>()
            * size_of::<u16>()
    }

    /// Folds a run of strings and numbers into one interned string, as Kahlua's `StringBuffer` does.
    fn join(&mut self, next: usize, upper: usize, result: Value, units: usize) -> Result<crate::StrRef, Error> {
        let mut buffer = Vec::with_capacity(units);
        for value in self.stack[next..upper].iter().copied().chain([result]) {
            match value {
                Value::Str(string) => buffer.extend(self.heap.string(string).units()),
                Value::Number(number) => {
                    let mut text = [0u8; MAX_NUMBER_TEXT];
                    let written = write_number(number, &mut text);
                    buffer.extend(text[..written].iter().map(|&byte| u16::from(byte)));
                }
                _ => unreachable!("only strings and numbers fold without a metamethod"),
            }
        }
        self.heap.intern_units(&buffer)
    }

    /// The `ClassCastException` a Kahlua site raises when it casts `value` to `expected`.
    ///
    /// A nil never gets here: `(KahluaTable) null` is a null in Java, so a site that is handed one fails at the
    /// first method it calls on it instead, with that call's own message (`crate::java`).
    pub(crate) fn cast_error(&self, value: Value, expected: &str) -> Error {
        use crate::java::class;
        let class = match value {
            Value::Nil => return Error::runtime("null"),
            Value::Bool(_) => class::BOOLEAN,
            Value::Number(_) => class::DOUBLE,
            Value::Str(_) => class::STRING,
            Value::Table(t) if self.heap.table(t).is_array() => class::KAHLUA_ARRAY,
            Value::Table(_) => class::KAHLUA_TABLE_IMPL,
            Value::Function(f) if !f.is_native() => class::LUA_CLOSURE,
            Value::Function(f) => self
                .heap
                .native(f)
                .java_identity
                .map_or(class::JAVA_FUNCTION, |identity| identity.class()),
            Value::Thread(_) => class::COROUTINE,
            Value::Userdata(_) => class::OBJECT,
        };
        Error::java(
            crate::error::JavaException::ClassCast,
            crate::java::cast(class, expected),
        )
    }
}
