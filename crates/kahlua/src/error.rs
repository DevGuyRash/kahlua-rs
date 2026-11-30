use std::fmt;

use crate::Value;

/// Errors keep an explicitly thrown Lua value and the Kahlua stack trace.
///
/// The trace prefix is `error`'s second argument (`BaseLib.java:282–289`), owned as the UTF-16 units
/// Kahlua's `String` holds. A heap reference would not do: an error travels out of `Ctx::call`
/// unrooted, so a native that catches one, calls back into Lua and rethrows would render a freed
/// string.
#[derive(Clone, Debug)]
pub struct Error {
    pub value: Value,
    pub trace: String,
    pub(crate) message: Option<String>,
    pub(crate) trace_prefix: Option<Box<[u16]>>,
}

impl Error {
    pub fn runtime(message: impl Into<String>) -> Self {
        Self {
            value: Value::Nil,
            message: Some(message.into()),
            trace: String::new(),
            trace_prefix: None,
        }
    }

    pub fn raised(value: Value) -> Self {
        Self {
            value,
            message: None,
            trace: String::new(),
            trace_prefix: None,
        }
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(message) = &self.message {
            f.write_str(message)?;
        } else {
            write!(f, "{:?}", self.value)?;
        }
        if !self.trace.is_empty() {
            write!(f, "\n{}", self.trace)?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}
