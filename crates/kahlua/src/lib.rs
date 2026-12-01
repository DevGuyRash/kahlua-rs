//! kahlua-rs: an unofficial Rust port of Kahlua2, the Lua 5.1 virtual machine for Java.

// The JIT tier's module (`vm/jit.rs`) is the one place with `unsafe` code, and only with the tier.
#![cfg_attr(not(jit), forbid(unsafe_code))]
#![cfg_attr(jit, deny(unsafe_code))]

mod clock;
mod dialect;
mod error;
mod gc;
mod heap;
mod java;
mod lua;
mod output;
pub mod pool;
pub mod runner;
mod stack;
pub mod stdlib;
mod string;
mod table;
mod value;
mod vm;

pub use clock::Clock;
pub use dialect::Dialect;
pub use error::{Error, ErrorKind};
pub use heap::Heap;
pub use kahlua_compiler::Proto;
pub use lua::{BytecodeLoader, Lua, Pin};
pub use pool::{Script, WorkerResult};
pub use stack::{LARGE_STACK, run_on_large_stack};
pub use string::LuaStr;
pub use table::{Table, TableCursor};
pub use value::{CoRef, FnRef, StrRef, TableRef, UdRef, Value, ValueType};
pub use vm::{Ctx, Jit, NativeFn, Ret};
