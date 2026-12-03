//! The texts of the Java exceptions that escape Kahlua into a Lua program's hands.
//!
//! Kahlua's libraries cast and dereference without checking, so a program that passes the wrong type often gets
//! a `ClassCastException` or a `NullPointerException` instead of a Lua message, and `pcall` hands it the JVM's
//! own text. Both texts are fixed for a given call site, so this port writes them down site by site:
//!
//! * a failed cast carries the modern form the JVM has written since JDK 9, with the module and class loader of
//!   both classes: `class java.lang.Double cannot be cast to class se.krka.kahlua.vm.KahluaTable (java.lang.Double
//!   is in module java.base of loader 'bootstrap'; se.krka.kahlua.vm.KahluaTable is in unnamed module of loader
//!   'app')`, and the joint form `(A and B are in ...)` when both are in one module;
//! * a null dereference carries a JEP 358 message, which names the method that was to be called and where the
//!   null came from: a slot of the failing method's own frame, by the name its bytecode gives it, or the call
//!   whose result was null.
//!
//! Every text here was taken from a real JVM: from the recorded reference output in `tests/parity/expected`, or
//! by running the matching call through upstream Kahlua2 on OpenJDK 27. Kahlua2 compiled without `-g` has no
//! local variable names, so its slots read `<parameter1>` and `<localN>`; the names are the JDK's own fallback
//! and the numbers are the slots of the library method that failed.
//!
//! Note that a null never fails a cast in Java: `(KahluaTable) null` is a null. So a nil argument is not a cast
//! error but reaches the first method the library calls on it, and each site names that method here.

use crate::{Dialect, Error, error::JavaException};

/// A class Kahlua casts to or from, as the JVM names it.
pub(crate) mod class {
    pub(crate) const BOOLEAN: &str = "java.lang.Boolean";
    pub(crate) const DOUBLE: &str = "java.lang.Double";
    pub(crate) const OBJECT: &str = "java.lang.Object";
    pub(crate) const STRING: &str = "java.lang.String";
    pub(crate) const COROUTINE: &str = "se.krka.kahlua.vm.Coroutine";
    pub(crate) const JAVA_FUNCTION: &str = "se.krka.kahlua.vm.JavaFunction";
    pub(crate) const KAHLUA_ARRAY: &str = "se.krka.kahlua.vm.KahluaArray";
    pub(crate) const KAHLUA_TABLE: &str = "se.krka.kahlua.vm.KahluaTable";
    pub(crate) const KAHLUA_TABLE_IMPL: &str = "se.krka.kahlua.j2se.KahluaTableImpl";
    pub(crate) const LUA_CLOSURE: &str = "se.krka.kahlua.vm.LuaClosure";
}

/// The methods a Kahlua site is about to call when it finds a null.
pub(crate) const DOUBLE_VALUE: &str = "java.lang.Double.doubleValue()";
pub(crate) const INT_VALUE: &str = "java.lang.Double.intValue()";
pub(crate) const TABLE_LEN: &str = "se.krka.kahlua.vm.KahluaTable.len()";
pub(crate) const TABLE_RAWGET: &str = "se.krka.kahlua.vm.KahluaTable.rawget(Object)";
pub(crate) const TABLE_RAWSET: &str = "se.krka.kahlua.vm.KahluaTable.rawset(Object, Object)";
pub(crate) const TABLE_WIPE: &str = "se.krka.kahlua.vm.KahluaTable.wipe()";
pub(crate) const TABLE_IS_EMPTY: &str = "se.krka.kahlua.vm.KahluaTable.isEmpty()";
/// Not qualified, as the JVM writes this one.
pub(crate) const STRING_LENGTH: &str = "String.length()";
pub(crate) const STRING_LOWER: &str = "String.toLowerCase()";

/// Where a null came from, as the `because` clause of a JEP 358 message names it.
pub(crate) enum Null {
    /// A slot of the failing method's own frame, by the name its bytecode gives it.
    Slot(&'static str),
    /// The call whose result was null.
    Result(&'static str),
    /// A slot with a name in the game's local-variable table.
    NamedSlot(&'static str, &'static str),
}

/// The first parameter of a static method, which is how `KahluaUtil.fromDouble(Object)` holds its argument.
pub(crate) const PARAMETER1: &str = "<parameter1>";
/// The table argument of a library method that is an instance method, as `BaseLib`'s are and `TableLib`'s
/// `wipe` and `isempty`: its frame holds `this`, the call frame and the argument count first.
pub(crate) const METHOD_TABLE: &str = "<local3>";
/// The same for a static one, as the rest of `TableLib` is, whose frame has one slot fewer.
pub(crate) const STATIC_TABLE: &str = "<local2>";
/// `classpath` in `BaseLib.bytecodeloader`, read out of the `package` table.
pub(crate) const LOADER_CLASSPATH: &str = "<local4>";
/// `firstDouble` and `lastDouble` in `TableLib.concat`.
pub(crate) const CONCAT_FIRST: &str = "<local5>";
pub(crate) const CONCAT_LAST: &str = "<local6>";
/// `in`, the parameter of `FloatingDecimal.readJavaFormatString`, which the JDK does compile with names.
pub(crate) const FLOATING_DECIMAL_IN: &str = "in";
/// `KahluaUtil.rawTonumber`, whose result Kahlua reaches through without a check, so a value that is neither
/// a number nor a numeric string makes `intValue()` fail on the null it returned.
pub(crate) const RAW_TONUMBER: &str = "se.krka.kahlua.vm.KahluaUtil.rawTonumber(Object)";

/// The module and class loader the JVM reports a class in. Every class in these messages is either the
/// platform's, which `java.base` exports and the bootstrap loader loads, or one of Kahlua's own, which the
/// application loader loads into the unnamed module.
fn module_of(class: &str) -> &'static str {
    if class.starts_with("java.") {
        "module java.base of loader 'bootstrap'"
    } else {
        "unnamed module of loader 'app'"
    }
}

/// `ClassCastException`'s own message for a failed cast of `from` to `to`.
pub(crate) fn cast(from: &str, to: &str) -> String {
    let (here, there) = (module_of(from), module_of(to));
    if here == there {
        format!("class {from} cannot be cast to class {to} ({from} and {to} are in {here})")
    } else {
        format!("class {from} cannot be cast to class {to} ({from} is in {here}; {to} is in {there})")
    }
}

/// The `NullPointerException` JEP 358 writes when `method` was to be called on a null from `null`.
pub(crate) fn invoke(method: &str, null: Null) -> Error {
    invoke_with(Dialect::default(), method, null)
}

pub(crate) fn invoke_with(dialect: Dialect, method: &str, null: Null) -> Error {
    let because = match null {
        Null::Slot(slot) => format!("\"{slot}\""),
        Null::NamedSlot(upstream, game) => {
            let slot = if dialect.java_error_messages { game } else { upstream };
            format!("\"{slot}\"")
        }
        Null::Result(call) => format!("the return value of \"{call}\""),
    };
    Error::java(
        JavaException::NullPointer,
        format!("Cannot invoke \"{method}\" because {because} is null"),
    )
}

/// `KahluaUtil.fromDouble(null)`: `((Double) o).doubleValue()` on a null, which is where a library lands when
/// a number it needs is missing or a table field holds none.
pub(crate) fn from_double_null(dialect: Dialect) -> Error {
    invoke_with(dialect, DOUBLE_VALUE, Null::NamedSlot(PARAMETER1, "o"))
}

/// `KahluaUtil.tonumber(null, radix)`: at radix 10 the string goes to `Double.valueOf` and on into
/// `FloatingDecimal.readJavaFormatString`; at any other radix `Integer.parseInt` refuses it and the
/// `NumberFormatException` handler calls `toLowerCase` on the same null.
pub(crate) fn tonumber_null(dialect: Dialect, radix: i32) -> Error {
    if radix == 10 {
        invoke(STRING_LENGTH, Null::Slot(FLOATING_DECIMAL_IN))
    } else {
        invoke_with(dialect, STRING_LOWER, Null::NamedSlot(PARAMETER1, "s"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pair here was cast in a real JVM (OpenJDK 27) with Kahlua2's classes on the class path.
    #[test]
    fn a_cast_message_carries_both_classes_modules_and_loaders() {
        assert_eq!(
            cast(class::DOUBLE, class::KAHLUA_TABLE),
            "class java.lang.Double cannot be cast to class se.krka.kahlua.vm.KahluaTable (java.lang.Double is \
             in module java.base of loader 'bootstrap'; se.krka.kahlua.vm.KahluaTable is in unnamed module of \
             loader 'app')"
        );
        assert_eq!(
            cast(class::STRING, class::DOUBLE),
            "class java.lang.String cannot be cast to class java.lang.Double (java.lang.String and \
             java.lang.Double are in module java.base of loader 'bootstrap')"
        );
        assert_eq!(
            cast(class::DOUBLE, class::STRING),
            "class java.lang.Double cannot be cast to class java.lang.String (java.lang.Double and \
             java.lang.String are in module java.base of loader 'bootstrap')"
        );
        assert_eq!(
            cast(class::BOOLEAN, class::DOUBLE),
            "class java.lang.Boolean cannot be cast to class java.lang.Double (java.lang.Boolean and \
             java.lang.Double are in module java.base of loader 'bootstrap')"
        );
        assert_eq!(
            cast(class::KAHLUA_TABLE_IMPL, class::STRING),
            "class se.krka.kahlua.j2se.KahluaTableImpl cannot be cast to class java.lang.String \
             (se.krka.kahlua.j2se.KahluaTableImpl is in unnamed module of loader 'app'; java.lang.String is in \
             module java.base of loader 'bootstrap')"
        );
        assert_eq!(
            cast(class::COROUTINE, class::KAHLUA_TABLE),
            "class se.krka.kahlua.vm.Coroutine cannot be cast to class se.krka.kahlua.vm.KahluaTable \
             (se.krka.kahlua.vm.Coroutine and se.krka.kahlua.vm.KahluaTable are in unnamed module of loader \
             'app')"
        );
        assert_eq!(
            cast(class::OBJECT, class::KAHLUA_TABLE),
            "class java.lang.Object cannot be cast to class se.krka.kahlua.vm.KahluaTable (java.lang.Object is \
             in module java.base of loader 'bootstrap'; se.krka.kahlua.vm.KahluaTable is in unnamed module of \
             loader 'app')"
        );
        assert_eq!(
            cast(class::DOUBLE, class::COROUTINE),
            "class java.lang.Double cannot be cast to class se.krka.kahlua.vm.Coroutine (java.lang.Double is in \
             module java.base of loader 'bootstrap'; se.krka.kahlua.vm.Coroutine is in unnamed module of loader \
             'app')"
        );
    }

    /// And every message here was raised by a real upstream Kahlua2, at the site the name gives.
    #[test]
    fn a_null_message_names_the_method_and_where_the_null_came_from() {
        // `select("x", "a")`, `string.rep("x")`, `os.time({})`, `for _ = 1, nil do end`.
        assert_eq!(
            from_double_null(Dialect::default()).message.as_deref(),
            Some("Cannot invoke \"java.lang.Double.doubleValue()\" because \"<parameter1>\" is null")
        );
        // `table.insert({}, "x", 1)`, `table.remove({1}, "x")`.
        assert_eq!(
            invoke(INT_VALUE, Null::Result(RAW_TONUMBER)).message.as_deref(),
            Some(
                "Cannot invoke \"java.lang.Double.intValue()\" because the return value of \
                 \"se.krka.kahlua.vm.KahluaUtil.rawTonumber(Object)\" is null"
            )
        );
        // `tonumber(nil, 10)` and `tonumber(nil, 16)`.
        assert_eq!(
            tonumber_null(Dialect::default(), 10).message.as_deref(),
            Some("Cannot invoke \"String.length()\" because \"in\" is null")
        );
        assert_eq!(
            tonumber_null(Dialect::default(), 16).message.as_deref(),
            Some("Cannot invoke \"String.toLowerCase()\" because \"<parameter1>\" is null")
        );
        // `unpack(nil)` and `table.concat(nil)`.
        assert_eq!(
            invoke(TABLE_LEN, Null::Slot(METHOD_TABLE)).message.as_deref(),
            Some("Cannot invoke \"se.krka.kahlua.vm.KahluaTable.len()\" because \"<local3>\" is null")
        );
        assert_eq!(
            invoke(TABLE_LEN, Null::Slot(STATIC_TABLE)).message.as_deref(),
            Some("Cannot invoke \"se.krka.kahlua.vm.KahluaTable.len()\" because \"<local2>\" is null")
        );
        // `unpack(nil, 1, 2)`, `rawget(nil, 1)` and `rawset(nil, 1, 2)`.
        assert_eq!(
            invoke(TABLE_RAWGET, Null::Slot(METHOD_TABLE)).message.as_deref(),
            Some("Cannot invoke \"se.krka.kahlua.vm.KahluaTable.rawget(Object)\" because \"<local3>\" is null")
        );
        assert_eq!(
            invoke(TABLE_RAWSET, Null::Slot(METHOD_TABLE)).message.as_deref(),
            Some(
                "Cannot invoke \"se.krka.kahlua.vm.KahluaTable.rawset(Object, Object)\" because \"<local3>\" is \
                 null"
            )
        );
        // `table.concat({1, 2}, ",", "x")` and `table.concat({1, 2}, ",", 1, "x")`.
        assert_eq!(
            invoke(INT_VALUE, Null::Slot(CONCAT_FIRST)).message.as_deref(),
            Some("Cannot invoke \"java.lang.Double.intValue()\" because \"<local5>\" is null")
        );
        assert_eq!(
            invoke(INT_VALUE, Null::Slot(CONCAT_LAST)).message.as_deref(),
            Some("Cannot invoke \"java.lang.Double.intValue()\" because \"<local6>\" is null")
        );
        // `bytecodeloader("m")` with a `package` table that has no `classpath`.
        assert_eq!(
            invoke(STRING_LENGTH, Null::Slot(LOADER_CLASSPATH)).message.as_deref(),
            Some("Cannot invoke \"String.length()\" because \"<local4>\" is null")
        );
    }
}
