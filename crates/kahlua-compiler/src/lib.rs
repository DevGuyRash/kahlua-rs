//! The Kahlua2 Lua 5.1 compiler: a port of the LuaJ-derived compiler in Kahlua2 (`LexState`, `FuncState`,
//! `LuaCompiler`), which turns source text into the [`Proto`]s that `kahlua` executes.

#![forbid(unsafe_code)]

pub mod opcode;
mod proto;

pub use proto::{Constant, LocalVar, Proto};
