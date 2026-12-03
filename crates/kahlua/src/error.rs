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

/// The exception class Kahlua exposes at a protected-call boundary.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) enum JavaException {
    #[default]
    Runtime,
    Kahlua,
    NullPointer,
    ClassCast,
    ArrayIndex,
    StringIndex,
    IllegalArgument,
}

impl JavaException {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Runtime => "java.lang.RuntimeException",
            Self::Kahlua => "se.krka.kahlua.vm.KahluaException",
            Self::NullPointer => "java.lang.NullPointerException",
            Self::ClassCast => "java.lang.ClassCastException",
            Self::ArrayIndex => "java.lang.ArrayIndexOutOfBoundsException",
            Self::StringIndex => "java.lang.StringIndexOutOfBoundsException",
            Self::IllegalArgument => "java.lang.IllegalArgumentException",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct DiagnosticText {
    pub message: Option<Box<[u16]>>,
    pub trace: Vec<u16>,
    pub prefix: Option<Box<[u16]>>,
    pub message_projected: bool,
    pub trace_projected: bool,
}

/// A failure on its way out of the VM.
///
/// When an error returns from `Lua::call`, `message` contains its display text and `value` contains
/// what a protected caller receives. An error caught by `pcall` also exposes its text message
/// when a host reads the exception userdata. While unwinding, a message can be held as UTF-16
/// units or as the value a script raised. `chunk` and `line` identify the source of the innermost
/// Lua frame the error passed through. Both are `None` for an error that never left a native.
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
    pub(crate) text: Option<Box<DiagnosticText>>,
    /// Raised by the `error` function, including through the Lua implementation of `assert`.
    /// The game distinguishes this path when the error leaves a resumed coroutine.
    pub(crate) by_error: bool,
    pub(crate) exception: JavaException,
}

impl Error {
    // The fields of a retained pcall error at c859bcf. Host display metadata is not a Lua charge.
    pub(crate) const USERDATA_BYTES: usize = size_of::<(
        ErrorKind,
        Option<String>,
        Option<u32>,
        Option<String>,
        String,
        Value,
        Option<Box<[u16]>>,
        bool,
    )>();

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

    pub(crate) fn java(exception: JavaException, message: impl Into<String>) -> Self {
        Self {
            exception,
            ..Self::runtime(message)
        }
    }

    pub(crate) fn runtime_units(units: Vec<u16>) -> Self {
        let mut error = Self::blank();
        error.set_message_units(units);
        error
    }

    pub(crate) fn set_message_units(&mut self, units: Vec<u16>) {
        self.message = None;
        let text = self.text_mut();
        text.message = Some(units.into_boxed_slice());
        text.message_projected = false;
    }

    pub(crate) fn message_units(&self) -> Option<&[u16]> {
        let text = self.text.as_ref()?;
        let units = text.message.as_deref()?;
        if text.message_projected {
            let message = self.message.as_deref()?;
            let projected =
                char::decode_utf16(units.iter().copied()).map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER));
            if !projected.eq(message.chars()) {
                return None;
            }
        }
        Some(units)
    }

    pub(crate) fn traceback_units(&self) -> &[u16] {
        self.text.as_ref().map_or(&[], |text| text.trace.as_slice())
    }

    pub(crate) fn display_trace(&self) -> String {
        let Some(text) = &self.text else {
            return self.traceback.clone();
        };
        let mut trace = String::from_utf16_lossy(text.prefix.as_deref().unwrap_or_default());
        trace.push_str(&String::from_utf16_lossy(&text.trace));
        trace
    }

    /// Keep the public message readable on a caught exception while retaining any unpaired units.
    pub(crate) fn project_message(&mut self) {
        if self.text.as_ref().is_some_and(|text| !text.message_projected) {
            if let Some(message) = self.message_units() {
                match String::from_utf16(message) {
                    Ok(message) => {
                        self.message = Some(message);
                        self.text_mut().message = None;
                    }
                    Err(_) => {
                        self.message = Some(String::from_utf16_lossy(message));
                        self.text_mut().message_projected = true;
                    }
                }
            }
        }
    }

    /// Expose Rust text without giving up the original Java code units if this is rethrown.
    pub(crate) fn project_to_host(mut self) -> Self {
        self.project_message();
        if self.text.as_ref().is_some_and(|text| !text.trace_projected) {
            self.traceback = self.display_trace();
            self.text_mut().trace_projected = true;
        }
        self
    }

    /// A host may replace either public field before returning the error to Lua.
    pub(crate) fn accept_host_fields(&mut self) {
        if self.text.as_ref().is_some_and(|text| text.message_projected) {
            if self.message_units().is_some() {
                self.message = None;
            } else {
                self.text_mut().message = None;
            }
            self.text_mut().message_projected = false;
        }
        if self.text.as_ref().is_some_and(|text| text.trace_projected) {
            let same = self.traceback == self.display_trace();
            let traceback = std::mem::take(&mut self.traceback);
            let text = self.text_mut();
            text.trace_projected = false;
            if !same {
                text.prefix = None;
                text.trace = traceback.encode_utf16().collect();
            }
        } else if !self.traceback.is_empty() {
            let traceback = std::mem::take(&mut self.traceback);
            self.text_mut().trace.splice(..0, traceback.encode_utf16());
        }
    }

    pub(crate) fn text_mut(&mut self) -> &mut DiagnosticText {
        self.text.get_or_insert_with(Box::default)
    }

    pub fn raised(value: Value) -> Self {
        Self {
            exception: JavaException::Kahlua,
            value,
            ..Self::blank()
        }
    }

    fn blank() -> Self {
        Self {
            kind: ErrorKind::Runtime,
            chunk: None,
            line: None,
            message: None,
            traceback: String::new(),
            value: Value::Nil,
            text: None,
            by_error: false,
            exception: JavaException::Runtime,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.message, self.message_units()) {
            (Some(message), _) => f.write_str(message)?,
            (_, Some(units)) => f.write_str(&String::from_utf16_lossy(units))?,
            _ => write!(f, "{:?}", self.value)?,
        }
        if !self.traceback.is_empty() {
            write!(f, "\n{}", self.traceback)?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}
