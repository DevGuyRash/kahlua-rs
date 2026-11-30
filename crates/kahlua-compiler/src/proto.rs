//! Compiled functions, as Kahlua2's `se.krka.kahlua.vm.Prototype` holds them.

use std::sync::Arc;

/// A constant in a function's constant table. Strings are UTF-16 code units, as a Java `String` holds them.
#[derive(Clone, Debug, PartialEq)]
pub enum Constant {
    Nil,
    Bool(bool),
    Number(f64),
    String(Arc<[u16]>),
}

/// A local variable's name and the instructions over which it is live (for debug information).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalVar {
    pub name: Arc<[u16]>,
    pub start_pc: u32,
    pub end_pc: u32,
}

/// One compiled function: Kahlua2's `Prototype` (`code`, `constants`, `prototypes`, `numParams`, `isVararg`, `name`,
/// `lines`, `numUpvalues`, `maxStacksize`), plus the debug information a Lua 5.1 binary chunk carries.
#[derive(Clone, Debug, PartialEq)]
pub struct Proto {
    /// The chunk's name (Kahlua's `Prototype.name`): what error positions and stack traces print.
    pub source: Arc<str>,
    pub line_defined: u32,
    pub last_line_defined: u32,
    pub num_upvalues: u8,
    pub num_params: u8,
    pub is_vararg: bool,
    pub max_stack_size: u8,
    pub code: Vec<u32>,
    pub constants: Vec<Constant>,
    pub protos: Vec<Arc<Proto>>,
    /// The source line of each instruction (`lines[pc]`).
    pub lines: Vec<u32>,
    pub local_vars: Vec<LocalVar>,
    pub upvalue_names: Vec<Arc<[u16]>>,
}
