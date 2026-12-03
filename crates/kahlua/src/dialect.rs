use crate::Lua;

/// The behaviours one Kahlua may differ from another in, each named for what it does and each defaulting to
/// upstream Kahlua2's own answer.
///
/// A Kahlua that a game embeds is Kahlua2 with its own patches, and a port that means to run that game's
/// scripts has to answer as the embedded one does. Rather than a flag per game, a state carries the
/// behaviours themselves: a profile sets the ones its install was measured to have
/// (`tests/parity/expected/*.pz.txt` against the same probes' `*.kahlua2.txt`), and everything else stays
/// upstream. [`Default`] is upstream, so `Dialect { nil_key_ignored: true, ..Dialect::default() }` says
/// exactly what differs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Dialect {
    /// Every number the VM computes is boxed through Kahlua's `KahluaUtil.toDouble`, which in the game's Kahlua
    /// goes through `BoxedStaticValues`, whose cache answers `-0.0` with its cached `0.0`. So arithmetic
    /// results, unary minus, the math library's results and `tonumber`'s are never `-0` there; a constant the
    /// compiler folded, and a value a function only passes along, keep their sign.
    ///
    /// Upstream boxes with `Double.valueOf`, which keeps `-0.0`.
    pub boxed_zero_is_positive: bool,
    /// A write with a nil key is ignored, and `rawset` answers the table.
    ///
    /// Upstream refuses it: Kahlua's own table throws for a nil key, and this port raises
    /// "table index is nil".
    pub nil_key_ignored: bool,
    /// A date format that ends before `os.date` has read its first two characters is formatted as it
    /// stands, so `os.date("!")` answers the empty string and `os.date("!%")` answers `%`.
    ///
    /// Upstream reads two characters to look for `*t` whatever the length, and so fails on a shorter format
    /// with the JVM's own index error.
    pub tolerant_date_format: bool,
    /// Use the game's failure paths when an explicit `error` leaves a resumed coroutine. The saved
    /// protected continuation determines whether the assertion concerns coroutine identity or frame depth.
    /// The Java diagnostics also model a logger failure before handback and a null closure on the surviving
    /// native frame after a tail resume. A coroutine identity failure is [`crate::ErrorKind::Halted`].
    pub coroutine_error_halts: bool,
    /// A read of a key a table lacks is answered by its metatable's read of the same key, and so on up the
    /// chain, before any `__index`: the game's `KahluaTableImpl.rawget`. The VM's reads, `rawget`, the
    /// length operator and the library functions that read a table all go through it, and so do the lookups
    /// of a metamethod in a metatable. Upstream reads the table alone.
    pub metatable_reads: bool,
    /// `pairs` copies the table's keys when it is called and reads each key's value as it reaches it: the
    /// game's `KahluaTableImpl.iterator`. A key deleted during the loop still comes, with a nil value, a key
    /// added is never reached, and a table empty at the call yields nothing. Upstream walks the live table.
    pub pairs_snapshot: bool,
    /// A table turned into text names itself by its `Type` field when that is a string: the game's
    /// `KahluaTableImpl.toString`, so a class instance reads "ISButton 0x…" in a message. Upstream says "table".
    pub typed_table_names: bool,
    /// `tostring` calls a table's own `tostring` field when it is a function, converts what that or a
    /// `__tostring` returns as Java's `String.valueOf` does (`3` is "3.0", nil is "null"), and writes any other
    /// table as its name and identity followed by its entries, "{ k=v, k=v }": the game's `KahluaUtil.tostring`.
    /// Upstream casts a `__tostring` result to a string and writes a table as its name and identity.
    pub tostring_writes_entries: bool,
    /// Nested functions take their prototype name from the current token's text slot, as in the game's
    /// `LexState.body` and `FuncState` constructor.
    pub token_function_names: bool,
    /// Protected calls report Java exception classes and direct native calls wrap their exceptions, as in
    /// the game's `KahluaThread.pcall(int)` and `KahluaThread.call(int)`.
    pub java_error_messages: bool,
}

impl Dialect {
    pub(crate) fn compile_source(
        self,
        source: &str,
        name: Option<&str>,
    ) -> Result<kahlua_compiler::Proto, kahlua_compiler::CompileError> {
        self.compile_units(&source.encode_utf16().collect::<Vec<_>>(), name)
    }

    pub(crate) fn compile_units(
        self,
        source: &[u16],
        name: Option<&str>,
    ) -> Result<kahlua_compiler::Proto, kahlua_compiler::CompileError> {
        kahlua_compiler::compile_units_with_names(source, name, self.token_function_names)
    }

    /// A number as the state's dialect boxes it: a dialect that boxes zero as positive
    /// (`Dialect::boxed_zero_is_positive`) answers `0.0` where Java computed `-0.0`.
    pub(crate) fn boxed(self, number: f64) -> f64 {
        number + self.zero_addend()
    }

    /// What `boxed` adds: `0.0` turns `-0.0` into `0.0` and changes no other number, while `-0.0` changes
    /// none at all, so boxing is one addition either way. A quiet NaN keeps its payload through it, and every
    /// NaN arithmetic makes is quiet.
    pub(crate) fn zero_addend(self) -> f64 {
        if self.boxed_zero_is_positive { 0.0 } else { -0.0 }
    }

    /// Unary minus, as the state's dialect boxes its result.
    pub(crate) fn negate(self, number: f64) -> f64 {
        self.boxed(-number)
    }
}

impl Lua {
    /// The behaviours this state answers with.
    pub fn dialect(&self) -> Dialect {
        self.vm.dialect
    }

    /// Sets them. A profile calls this once, before anything runs.
    pub fn set_dialect(&mut self, dialect: Dialect) {
        self.vm.dialect = dialect;
        // The heap owns the tables, and a key is refused where a table is written and a read answered where it
        // is read, so it carries those behaviours itself rather than reaching back for the whole set.
        self.vm.heap.nil_key_ignored = dialect.nil_key_ignored;
        self.vm.heap.metatable_reads = dialect.metatable_reads;
        self.vm.heap.typed_table_names = dialect.typed_table_names;
        self.vm.heap.java_error_messages = dialect.java_error_messages;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_dialect_is_upstreams_and_a_state_starts_with_it() {
        assert_eq!(
            Dialect::default(),
            Dialect {
                boxed_zero_is_positive: false,
                nil_key_ignored: false,
                tolerant_date_format: false,
                coroutine_error_halts: false,
                metatable_reads: false,
                pairs_snapshot: false,
                typed_table_names: false,
                tostring_writes_entries: false,
                token_function_names: false,
                java_error_messages: false,
            }
        );
        assert_eq!(Lua::new_bare().dialect(), Dialect::default());
    }

    #[test]
    fn setting_a_dialect_reaches_the_heap_as_well() {
        let mut lua = Lua::new_bare();
        lua.set_dialect(Dialect {
            nil_key_ignored: true,
            ..Dialect::default()
        });
        assert!(lua.dialect().nil_key_ignored);
        let table = lua.create_table().expect("a table");
        lua.heap_mut()
            .rawset(table, crate::Value::Nil, crate::Value::Number(1.0))
            .expect("a nil key is ignored, not refused");
        assert!(lua.heap().table(table).is_empty());
    }
}
