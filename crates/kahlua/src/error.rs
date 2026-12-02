use std::fmt;

use crate::Value;

/// What stopped the program. Hosts switch on this instead of matching message text.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ErrorKind {
    /// A Lua error: `error`, a failed operation, or a value a script raised.
    #[default]
    Runtime,
    /// The compiler rejected the source.
    Syntax,
    /// An allocation would have passed the memory limit.
    Memory,
    /// The instruction limit ran out.
    InstructionLimit,
    /// The interrupt flag was raised.
    Interrupt,
    /// A call nested deeper than the VM allows.
    StackOverflow,
    /// A worker panicked, and the pool reported the panic as that worker's error.
    Panic,
    /// The runtime itself stopped the program: no `pcall` catches this, and the run ends with it.
    ///
    /// A Kahlua that checks an invariant of its own and finds it broken stops this way, and a lab wants to
    /// see exactly what would have stopped the game rather than a message a script could swallow.
    Halted,
}

/// A failure on its way out of the VM.
///
/// `message` is `None` only while a script's own non-string value is still unwinding; by the time
/// the error leaves the VM it holds that value rendered as Kahlua renders it, and `value` still
/// holds the value itself. `chunk` and `line` name the innermost Lua frame the error passed through,
/// so a host has the position without parsing the traceback. Both are `None` for an error that never
/// left a native.
///
/// The trace prefix is `error`'s second argument (`BaseLib.java:282–289`), owned as the UTF-16 units
/// Kahlua's `String` holds. A heap reference would not do: an error travels out of `Ctx::call`
/// unrooted, so a native that catches one, calls back into Lua and rethrows would render a freed
/// string.
#[derive(Clone, Debug)]
pub struct Error {
    pub kind: ErrorKind,
    pub chunk: Option<String>,
    pub line: Option<u32>,
    pub message: Option<String>,
    pub traceback: String,
    pub value: Value,
    pub(crate) trace_prefix: Option<Box<[u16]>>,
    /// Raised by the `error` function, directly or through `assert`, which calls it. A Kahlua that stops the
    /// program when such an error leaves a coroutine (`Dialect::coroutine_error_halts`) tells it apart from
    /// a failure the VM or any other native raised.
    pub(crate) by_error: bool,
}

impl Error {
    pub fn runtime(message: impl Into<String>) -> Self {
        Self::of(ErrorKind::Runtime, message)
    }

    pub(crate) fn of(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: Some(message.into()),
            ..Self::blank()
        }
    }

    pub fn raised(value: Value) -> Self {
        Self { value, ..Self::blank() }
    }

    fn blank() -> Self {
        Self {
            kind: ErrorKind::Runtime,
            chunk: None,
            line: None,
            message: None,
            traceback: String::new(),
            value: Value::Nil,
            trace_prefix: None,
            by_error: false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.message {
            Some(message) => f.write_str(message)?,
            // Only an error still in flight inside a native has no message yet.
            None => write!(f, "{:?}", self.value)?,
        }
        if !self.traceback.is_empty() {
            write!(f, "\n{}", self.traceback)?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}
