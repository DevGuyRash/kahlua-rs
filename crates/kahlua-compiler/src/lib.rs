//! The Kahlua2 Lua 5.1 compiler: a port of the LuaJ-derived compiler in Kahlua2 (`LexState`, `FuncState`,
//! `LuaCompiler`), which turns source text into the [`Proto`]s that `kahlua` executes.
//!
//! The source is walked as UTF-16 code units, because the Java lexer reads Java `char`s from a `Reader`. A string
//! constant is a sequence of UTF-16 units, built the way Kahlua builds it: the lexer gathers the literal into a
//! byte buffer, cutting each unit to a byte, and decodes those bytes as UTF-8 (`LexState.newstring`), so `\200`
//! is the replacement character and `\195\169` is U+00E9.

#![forbid(unsafe_code)]

use std::sync::Arc;

mod chunk;
mod lex;
mod num;
pub mod opcode;
mod parse;
mod proto;

pub use chunk::{dump, load_binary};
pub use proto::{Constant, LocalVar, Proto};

/// A compile error, carrying the message exactly as Kahlua's `LexState` formats it: `chunk:line: message` and, when
/// a token is at fault, `` near `token` ``. A failed internal invariant carries Kahlua's `compiler assert failed`.
///
/// [`Self::chunk`] and [`Self::line`] are the position that message already names, kept apart so a host has it
/// without parsing the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileError {
    message: String,
    chunk: Option<String>,
    line: Option<u32>,
    token_index_error: bool,
}

impl CompileError {
    /// A failure with no place in a source: a malformed binary chunk, or a compiler invariant.
    pub(crate) fn new(message: String) -> Self {
        Self {
            message,
            chunk: None,
            line: None,
            token_index_error: false,
        }
    }

    /// A failure at a line of a chunk, as `LexState.lexerror` reports it.
    pub(crate) fn at(chunk: &str, line: u32, message: String) -> Self {
        Self {
            message,
            chunk: Some(chunk.to_owned()),
            line: Some(line),
            token_index_error: false,
        }
    }

    pub(crate) fn token_index(index: i32, len: usize) -> Self {
        Self {
            token_index_error: true,
            ..Self::new(format!("Index {index} out of bounds for length {len}"))
        }
    }

    // The runner's require propagates this JVM failure through pcall, which names its class.
    #[doc(hidden)]
    pub fn is_token_index_error(&self) -> bool {
        self.token_index_error
    }

    /// The whole message as Kahlua's `KahluaException` carries it, position and all.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The chunk the error is in, which is the chunk name the compiler was given. `None` for a failure with no
    /// place in a source.
    pub fn chunk(&self) -> Option<&str> {
        self.chunk.as_deref()
    }

    /// The line the error is on, counted from one. `None` for a failure with no place in a source.
    pub fn line(&self) -> Option<u32> {
        self.line
    }

    /// The message, consuming the error.
    pub fn into_message(self) -> String {
        self.message
    }
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CompileError {}

/// Whether `source` compiles, which is what `luac5.1 -p` answers, and the first error if it does not.
///
/// The chunk is thrown away, so a static check costs no `Proto`.
pub fn check_syntax(source: &str, chunk_name: &str) -> Result<(), CompileError> {
    compile(source, chunk_name).map(|_| ())
}

/// The globals a chunk reads and writes, named as its `GETGLOBAL` and `SETGLOBAL` instructions name them.
///
/// A name read and written both ways is in both sets. Locals and upvalues are in neither: the compiler has
/// already resolved them to registers and upvalue slots, so only a global is left to name.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Globals {
    pub reads: std::collections::BTreeSet<String>,
    pub writes: std::collections::BTreeSet<String>,
}

/// [`Globals`] over a chunk and every function nested in it.
pub fn globals(proto: &Proto) -> Globals {
    let mut found = Globals::default();
    let mut pending = vec![proto];
    while let Some(proto) = pending.pop() {
        let mut code = proto.code.iter().copied();
        while let Some(instruction) = code.next() {
            let opcode = opcode::op(instruction);
            // A SETLIST whose C is 0 keeps its batch number in the next word, which is data: decoded as an
            // instruction, a batch number such as 517 reads as a GETGLOBAL.
            if opcode == opcode::OP_SETLIST && opcode::c(instruction) == 0 {
                code.next();
                continue;
            }
            if opcode != opcode::OP_GETGLOBAL && opcode != opcode::OP_SETGLOBAL {
                continue;
            }
            // The operand always addresses a string constant: the compiler emits these two only for a name.
            let Some(Constant::String(units)) = proto.constants.get(opcode::bx(instruction) as usize) else {
                continue;
            };
            let name = String::from_utf16_lossy(units);
            if opcode == opcode::OP_GETGLOBAL {
                found.reads.insert(name);
            } else {
                found.writes.insert(name);
            }
        }
        pending.extend(proto.protos.iter().map(Arc::as_ref));
    }
    found
}

/// Compile `source` under `chunk_name`, as Kahlua's `LuaCompiler.loadstring(source, name, env)` does with a name
/// given: `chunk_name` is both the prototype's name and the prefix of compile and runtime error positions.
pub fn compile(source: &str, chunk_name: &str) -> Result<Proto, CompileError> {
    let units: Vec<u16> = source.encode_utf16().collect();
    compile_units(&units, chunk_name)
}

/// Compile source held as UTF-16 code units, as a Lua string in the virtual machine is. `compile` is this over a
/// `&str`; this entry point is what `loadstring` needs, because a Lua string need not be valid Unicode.
pub fn compile_units(source: &[u16], chunk_name: &str) -> Result<Proto, CompileError> {
    compile_units_with_names(source, Some(chunk_name), false)
}

/// Compile `source` with no name, as Kahlua's `loadstring(source)` does: the prototype is named `stdin`, while
/// compile errors are positioned in `[string "<the first 80 characters of the source>"]`.
pub fn compile_anonymous(source: &str) -> Result<Proto, CompileError> {
    let units: Vec<u16> = source.encode_utf16().collect();
    compile_anonymous_units(&units)
}

/// [`compile_anonymous`] over UTF-16 code units.
pub fn compile_anonymous_units(source: &[u16]) -> Result<Proto, CompileError> {
    compile_units_with_names(source, None, false)
}

/// Compile a named or anonymous chunk, optionally naming nested prototypes as the game's compiler does.
#[doc(hidden)]
pub fn compile_units_with_names(
    source: &[u16],
    chunk_name: Option<&str>,
    token_function_names: bool,
) -> Result<Proto, CompileError> {
    match chunk_name {
        Some(name) => parse::compile(source, name, name, token_function_names),
        None => parse::compile(source, "stdin", &anonymous_chunk_name(source), token_function_names),
    }
}

/// `"[string \"" + trim(source, MAXSRC) + "\"]"`, as `LexState.compile` builds it for a nameless chunk. Kahlua
/// counts UTF-16 units and keeps newlines, unlike Lua 5.1, which cuts the name at the first line break.
fn anonymous_chunk_name(source: &[u16]) -> String {
    const MAXSRC: usize = 80;
    let mut name = String::from("[string \"");
    if source.len() > MAXSRC {
        name.push_str(&lex::units_to_string(&source[..MAXSRC - 3]));
        name.push_str("...");
    } else {
        name.push_str(&lex::units_to_string(source));
    }
    name.push_str("\"]");
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_names_use_the_current_and_lookahead_text_slots() {
        // These spellings come from the game's decoration and lexer recordings.
        for (source, expected) in [
            ("local function inner() end; return inner", Some("inner")),
            ("return function() end", None),
            ("local callback = function() end; return callback", Some("callback")),
            ("local count = 5; return function() end", Some("count")),
            ("local name = [[a\r\nb]]; return function() end", Some("a\nb")),
            (
                "local function take(_) end; return {take 'looked', slot = function() end}",
                Some("looked"),
            ),
            ("return {slot = function() end}", None),
            ("local name = ''; return function() end", Some("")),
        ] {
            let units: Vec<_> = source.encode_utf16().collect();
            let proto = compile_units_with_names(&units, Some("source.lua"), true).unwrap();
            let child = proto.protos.last().unwrap();
            let name = child.name.as_ref().unwrap().as_deref();
            assert_eq!(
                name,
                expected.map(|name| name.encode_utf16().collect::<Vec<_>>()).as_deref()
            );
        }
    }

    #[test]
    fn a_smart_quote_outside_a_string_reports_the_jvm_bounds_error() {
        let error = compile("x = “hi”", "bad.lua").unwrap_err();
        assert!(error.is_token_index_error());
        assert_eq!(error.message(), "Index 7963 out of bounds for length 31");
    }

    #[test]
    fn an_anonymous_chunk_is_named_stdin_and_positioned_by_its_text() {
        let p = compile_anonymous("return 1").unwrap();
        assert_eq!(&*p.source, "stdin");
        let e = compile_anonymous("return +").unwrap_err();
        assert_eq!(e.message(), "[string \"return +\"]:1: unexpected symbol near `+`");
    }

    #[test]
    fn a_long_anonymous_chunk_name_is_cut_to_eighty_units() {
        let src = "+".repeat(100);
        let e = compile_anonymous(&src).unwrap_err();
        let expected = format!("[string \"{}...\"]:1: unexpected symbol near `+`", "+".repeat(77));
        assert_eq!(e.message(), expected);
    }
}
