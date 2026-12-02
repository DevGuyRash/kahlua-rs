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
    /// Negating zero answers positive zero, so `1 / -0` is `inf` rather than `-inf`.
    ///
    /// Upstream answers negative zero, as Java's `-0.0` does. A compiler that folds `-0.0` in a constant
    /// still folds it, so a literal `-0.0` and a negated variable need not be the same number.
    pub negation_of_zero_is_positive: bool,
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
    /// An error raised by `error` (or by `assert`, which calls it) that leaves a coroutine resumed inside a
    /// protected call stops the program, with "Internal Kahlua error - coroutine changed in pcall", instead
    /// of being handed back by the resume.
    ///
    /// Upstream hands it back: `coroutine.resume` answers `false` and the message. In the game's Kahlua such
    /// an error reaches the `pcall` below it with the coroutine still switched, so `pcall` finds its own
    /// bookkeeping changed and raises that assertion, which nothing catches ([`crate::ErrorKind::Halted`]).
    /// An error the VM raises (arithmetic, indexing, a call of nil) or any other native raises is handed back
    /// as upstream hands it back: run against the game's jar, twenty cases split exactly that way.
    pub coroutine_error_halts: bool,
}

impl Dialect {
    /// Unary minus, as the state's dialect answers it: a dialect whose negation of zero is positive
    /// (`Dialect::negation_of_zero_is_positive`) answers `0.0` where Java answers `-0.0`.
    pub(crate) fn negate(self, number: f64) -> f64 {
        if self.negation_of_zero_is_positive && number == 0.0 {
            return 0.0;
        }
        -number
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
        // The heap owns the tables, and a key is refused where a table is written, so it carries that one
        // behaviour itself rather than reaching back for the whole set.
        self.vm.heap.nil_key_ignored = dialect.nil_key_ignored;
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
                negation_of_zero_is_positive: false,
                nil_key_ignored: false,
                tolerant_date_format: false,
                coroutine_error_halts: false,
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
