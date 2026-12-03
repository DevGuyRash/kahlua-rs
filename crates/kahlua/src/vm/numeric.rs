//! Specialize short numeric functions for direct calls. At each
//! arity the parameter and vararg registers are known. Interpret moves, constant loop bounds,
//! and branches on known values once, leaving arithmetic and comparisons on the caller's values.
//! Any unsupported operation or unbounded path leaves the function on the bytecode interpreter.

use kahlua_compiler::{Constant, Proto, opcode::*};

use super::{LoadedProto, LuaClosure, NativeCode, UpValue, Vm};
use crate::Value;

const MAX_ARGS: usize = 4;
const MAX_TEMPS: usize = 12;
pub(super) const MAX_REGISTERS: usize = 32;
const MAX_WORDS: usize = 96;
const ANALYSIS_BUDGET: usize = 384;

#[derive(Clone, Copy)]
enum Number {
    Register(u8),
    Literal(f64),
}

impl Number {
    fn read(self, args: &[f64; MAX_ARGS + MAX_TEMPS]) -> f64 {
        match self {
            Self::Register(index) => args[index as usize],
            Self::Literal(n) => n,
        }
    }
}

#[derive(Clone, Copy)]
enum Slot {
    Number(Number),
    Nil,
    Bool(bool),
    Callable(Binding),
    Count,
}

impl Slot {
    fn literal(n: f64) -> Self {
        Self::Number(Number::Literal(n))
    }

    fn as_literal(self) -> Option<f64> {
        match self {
            Self::Number(Number::Literal(n)) => Some(n),
            _ => None,
        }
    }

    fn number(self) -> Option<Number> {
        match self {
            Self::Number(n) => Some(n),
            _ => None,
        }
    }

    fn truthy(self) -> bool {
        !matches!(self, Self::Nil | Self::Bool(false))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Binding {
    Global(usize),
    Upvalue(usize),
}

impl Binding {
    fn native(
        self,
        held: &Bindings<'_>,
        proto: &LoadedProto,
        hint: &std::cell::Cell<usize>,
        open: &impl Fn(crate::CoRef, usize) -> Option<Value>,
    ) -> Option<NativeCode> {
        let value = match self {
            Self::Global(i) => {
                let table = held.tables.get(held.closure.env.into());
                match proto.constants[i] {
                    Value::Str(key) => {
                        let mut at = hint.get();
                        let value = table.field(key.into(), &mut at);
                        hint.set(at);
                        value
                    }
                    key => table.rawget(key),
                }
            }
            Self::Upvalue(i) => match *held.upvalues.get(held.closure.upvalues[i].into()) {
                UpValue::Closed(v) => v,
                UpValue::Open(co, i) => open(co, i)?,
            },
        };
        let Value::Function(f) = value else { return None };
        f.is_native().then(|| held.natives.get(f.arena_handle()).code)
    }
}

#[derive(Clone, Copy)]
enum Operation {
    Binary(u32, Number),
    Negate,
    UnaryMath,
}

enum Node {
    Calculate {
        op: Operation,
        input: Number,
        dest: usize,
        next: usize,
    },
    Compare {
        opcode: u32,
        lhs: Number,
        rhs: Number,
        yes: usize,
        no: usize,
    },
    Return {
        value: Slot,
        steps: usize,
    },
}

pub(super) struct NumericPlan {
    arity: usize,
    /// The callable identities the specialized bytecode assumes. Both are checked at each call.
    select: Option<Binding>,
    unary: Option<Binding>,
    nodes: Box<[Node]>,
    select_slot: std::cell::Cell<usize>,
    unary_slot: std::cell::Cell<usize>,
    choice: Option<Choice>,
}

/// Two-argument selection needs only a comparison and the original arguments.
struct Choice {
    opcode: u32,
    reversed: bool,
    yes: (usize, usize),
    no: (usize, usize),
}

impl Choice {
    fn from_nodes(nodes: &[Node]) -> Option<Self> {
        let Node::Compare {
            opcode,
            lhs: Number::Register(left),
            rhs: Number::Register(right),
            yes,
            no,
        } = *nodes.last()?
        else {
            return None;
        };
        let reversed = match (left, right) {
            (0, 1) => false,
            (1, 0) => true,
            _ => return None,
        };
        let result = |at: usize| match nodes[at] {
            Node::Return {
                value: Slot::Number(Number::Register(r @ 0..=1)),
                steps,
            } => Some((r as usize, steps)),
            _ => None,
        };
        Some(Self {
            opcode,
            reversed,
            yes: result(yes)?,
            no: result(no)?,
        })
    }

    fn run(&self, args: &[Value]) -> Option<(Value, usize)> {
        let [Value::Number(x), Value::Number(y), ..] = *args else {
            return None;
        };
        let (x, y) = if self.reversed { (y, x) } else { (x, y) };
        let (source, steps) = if Vm::compare_numbers(self.opcode, x, y) {
            self.yes
        } else {
            self.no
        };
        Some((args[source], steps))
    }
}

impl NumericPlan {
    pub(super) fn bytes(&self) -> usize {
        size_of_val(&*self.nodes)
    }
}

#[derive(Clone, Copy)]
struct State {
    registers: [Slot; MAX_REGISTERS],
    top: usize,
    pc: usize,
    steps: usize,
}

struct Builder<'a> {
    proto: &'a Proto,
    /// What literal arithmetic folds to here is what the VM would compute at run time, boxed as it boxes it.
    dialect: crate::Dialect,
    arity: usize,
    select: Option<Binding>,
    unary: Option<Binding>,
    nodes: Vec<Node>,
    fuel: usize,
    reads: Vec<Binding>,
}

impl Builder<'_> {
    fn constant(&self, index: usize) -> Option<Slot> {
        Some(match self.proto.constants.get(index)? {
            Constant::Number(n) => Slot::literal(*n),
            Constant::Bool(b) => Slot::Bool(*b),
            Constant::Nil => Slot::Nil,
            Constant::String(s) if s.first() == Some(&u16::from(b'#')) => Slot::Count,
            _ => return None,
        })
    }

    fn operand(&self, state: &State, operand: u32) -> Option<Slot> {
        if is_k(operand) {
            self.constant(index_k(operand) as usize)
        } else {
            state.registers.get(operand as usize).copied()
        }
    }

    fn calculation(
        &mut self,
        mut state: State,
        depth: usize,
        a: usize,
        op: Operation,
        input: Number,
        tail: bool,
    ) -> Option<usize> {
        // A temporary stays live only while a Lua register still refers to it.
        // Both operands of this node are read before its result is written.
        state.registers[a] = Slot::Nil;
        let mut used = 0u32;
        for slot in &state.registers[..self.proto.max_stack_size as usize] {
            if let Slot::Number(Number::Register(index)) = *slot {
                used |= 1 << index;
            }
        }
        let temp = (used >> MAX_ARGS).trailing_ones() as usize;
        if temp >= MAX_TEMPS {
            return None;
        }
        let dest = MAX_ARGS + temp;
        let result = Slot::Number(Number::Register(dest as u8));
        state.registers[a] = result;
        let next = if tail {
            self.nodes.push(Node::Return {
                value: result,
                steps: state.steps,
            });
            self.nodes.len() - 1
        } else {
            self.path(state, depth)?
        };
        self.nodes.push(Node::Calculate { op, input, dest, next });
        Some(self.nodes.len() - 1)
    }

    fn path(&mut self, mut state: State, depth: usize) -> Option<usize> {
        loop {
            self.fuel = self.fuel.checked_sub(1)?;
            let &word = self.proto.code.get(state.pc)?;
            let (opcode, a, b, c) = (op(word), a(word) as usize, b(word) as usize, c(word) as usize);
            state.pc += 1;
            state.steps += 1;
            match opcode {
                OP_LOADK => state.registers[a] = self.constant(bx(word) as usize)?,
                OP_LOADBOOL => {
                    state.registers[a] = Slot::Bool(b != 0);
                    state.pc += usize::from(c != 0);
                }
                OP_LOADNIL => state.registers[a..=b].fill(Slot::Nil),
                OP_MOVE => state.registers[a] = state.registers[b],
                OP_NOT => state.registers[a] = Slot::Bool(!state.registers[b].truthy()),
                OP_GETUPVAL | OP_GETGLOBAL => {
                    let binding = if opcode == OP_GETUPVAL {
                        Binding::Upvalue(b)
                    } else {
                        Binding::Global(bx(word) as usize)
                    };
                    if !self.reads.contains(&binding) {
                        if self.reads.len() == 2 {
                            return None;
                        }
                        self.reads.push(binding);
                    }
                    state.registers[a] = Slot::Callable(binding);
                }
                OP_VARARG => {
                    let params = self.proto.num_params as usize;
                    let available = self.arity - params;
                    let count = b.checked_sub(1).unwrap_or(available);
                    let dest = state.registers.get_mut(a..a + count)?;
                    for (i, value) in dest.iter_mut().enumerate() {
                        *value = if i < available {
                            Slot::Number(Number::Register((params + i) as u8))
                        } else {
                            Slot::Nil
                        };
                    }
                    if b == 0 {
                        state.top = a + count;
                    }
                }
                OP_CALL | OP_TAILCALL => {
                    let tail = opcode == OP_TAILCALL;
                    if !tail && c != 2 {
                        return None;
                    }
                    let end = if b == 0 { state.top } else { a + b };
                    let args = state.registers.get(a + 1..end)?;
                    let Slot::Callable(binding) = state.registers[a] else {
                        return None;
                    };
                    let count = matches!(args.first()?, Slot::Count);
                    if self.select != Some(binding) && !count {
                        if self.unary.is_some_and(|old| old != binding) {
                            return None;
                        }
                        self.unary = Some(binding);
                        let input = args.first()?.number()?;
                        state.registers[a + 1..].fill(Slot::Nil);
                        state.top = self.proto.max_stack_size as usize;
                        return self.calculation(state, depth, a, Operation::UnaryMath, input, tail);
                    }
                    if tail || self.select.is_some_and(|old| old != binding) || self.unary == Some(binding) {
                        return None;
                    }
                    self.select = Some(binding);
                    let result = match args.first()? {
                        Slot::Count => Slot::literal((args.len() - 1) as f64),
                        index => {
                            let count = crate::stdlib::base::select_suffix(index.as_literal()?, args.len());
                            args.get(args.len() - count).copied().unwrap_or(Slot::Nil)
                        }
                    };
                    state.registers[a] = result;
                    state.registers[a + 1..].fill(Slot::Nil);
                    state.top = self.proto.max_stack_size as usize;
                }
                OP_TEST => state.pc += usize::from(state.registers[a].truthy() == (c == 0)),
                OP_TESTSET => {
                    if state.registers[b].truthy() != (c == 0) {
                        state.registers[a] = state.registers[b];
                    } else {
                        state.pc += 1;
                    }
                }
                OP_ADD..=OP_POW => {
                    let lhs = self.operand(&state, b as u32)?.number()?;
                    let rhs = self.operand(&state, c as u32)?.number()?;
                    if let (Number::Literal(x), Number::Literal(y)) = (lhs, rhs) {
                        state.registers[a] = Slot::literal(self.dialect.boxed(Vm::raw_arithmetic(opcode, x, y)));
                    } else {
                        return self.calculation(state, depth, a, Operation::Binary(opcode, rhs), lhs, false);
                    }
                }
                OP_UNM => {
                    let input = state.registers.get(b)?.number()?;
                    return self.calculation(state, depth, a, Operation::Negate, input, false);
                }
                OP_EQ | OP_LT | OP_LE => {
                    let lhs = self.operand(&state, b as u32)?.number()?;
                    let rhs = self.operand(&state, c as u32)?.number()?;
                    if let (Number::Literal(x), Number::Literal(y)) = (lhs, rhs) {
                        state.pc += usize::from(Vm::compare_numbers(opcode, x, y) == (a == 0));
                    } else {
                        if depth >= MAX_ARGS {
                            return None;
                        }
                        let mut yes = state;
                        yes.pc += usize::from(a == 0);
                        state.pc += usize::from(a != 0);
                        let yes = self.path(yes, depth + 1)?;
                        let no = self.path(state, depth + 1)?;
                        self.nodes.push(Node::Compare {
                            opcode,
                            lhs,
                            rhs,
                            yes,
                            no,
                        });
                        return Some(self.nodes.len() - 1);
                    }
                }
                OP_FORPREP => {
                    state.registers[a] =
                        Slot::literal(state.registers[a].as_literal()? - state.registers[a + 2].as_literal()?);
                    state.pc = state.pc.checked_add_signed(sbx(word) as isize)?;
                }
                OP_FORLOOP => {
                    let step = state.registers[a + 2].as_literal()?;
                    let index = state.registers[a].as_literal()? + step;
                    let limit = state.registers[a + 1].as_literal()?;
                    if (step > 0.0 && index <= limit) || (step <= 0.0 && index >= limit) {
                        state.registers[a] = Slot::literal(index);
                        state.registers[a + 3] = Slot::literal(index);
                        state.pc = state.pc.checked_add_signed(sbx(word) as isize)?;
                    } else {
                        state.registers[a..].fill(Slot::Nil);
                    }
                }
                OP_JMP => state.pc = state.pc.checked_add_signed(sbx(word) as isize)?,
                OP_RETURN if b == 2 => {
                    let value = *state.registers.get(a)?;
                    if matches!(value, Slot::Callable(_) | Slot::Count) {
                        return None;
                    }
                    self.nodes.push(Node::Return {
                        value,
                        steps: state.steps,
                    });
                    return Some(self.nodes.len() - 1);
                }
                _ => return None,
            }
        }
    }
}

pub(super) fn compile(proto: &Proto, dialect: crate::Dialect) -> Box<[NumericPlan]> {
    let registers = proto.max_stack_size as usize;
    let params = proto.num_params as usize;
    if registers > MAX_REGISTERS
        || params > MAX_ARGS
        || proto.code.len() > MAX_WORDS
        || !proto
            .code
            .iter()
            .any(|&i| matches!(op(i), OP_EQ | OP_LT | OP_LE | OP_ADD..=OP_UNM))
    {
        return Box::default();
    }
    let mut plans = Vec::new();
    let largest = if proto.is_vararg { MAX_ARGS } else { params };
    for arity in params..=largest {
        let mut builder = Builder {
            proto,
            dialect,
            arity,
            nodes: Vec::new(),
            fuel: ANALYSIS_BUDGET,
            select: None,
            unary: None,
            reads: Vec::new(),
        };
        let mut state = State {
            registers: [Slot::Nil; MAX_REGISTERS],
            top: registers,
            pc: 0,
            steps: 0,
        };
        for (index, slot) in state.registers[..params].iter_mut().enumerate() {
            *slot = Slot::Number(Number::Register(index as u8));
        }
        if builder.path(state, 0).is_some()
            && builder.nodes.len() > 1
            && builder
                .reads
                .iter()
                .all(|&binding| builder.select == Some(binding) || builder.unary == Some(binding))
        {
            plans.push(NumericPlan {
                arity,
                select: builder.select,
                unary: builder.unary,
                choice: if arity == 2 {
                    Choice::from_nodes(&builder.nodes)
                } else {
                    None
                },
                select_slot: Default::default(),
                unary_slot: Default::default(),
                nodes: builder.nodes.into_boxed_slice(),
            });
        }
    }
    plans.into_boxed_slice()
}

pub(super) struct Bindings<'a> {
    pub(super) closure: &'a LuaClosure,
    pub(super) tables: &'a crate::heap::Arena<crate::Table>,
    pub(super) natives: &'a crate::heap::Arena<super::NativeClosure>,
    pub(super) upvalues: &'a crate::heap::Arena<UpValue>,
}

impl LoadedProto {
    // Keep literal decoding off the numeric call handlers' hot paths.
    #[inline(never)]
    fn literal_result(&self) -> Option<(Value, usize)> {
        let load = self.constant_return?.get();
        let value = if op(load) == OP_LOADK {
            self.constants[bx(load) as usize]
        } else {
            Value::Bool(b(load) != 0)
        };
        Some((value, 2))
    }

    pub(super) fn evaluate(
        &self,
        args: &[Value],
        dialect: crate::Dialect,
        held: Bindings<'_>,
        open: impl Fn(crate::CoRef, usize) -> Option<Value>,
    ) -> Option<(Value, usize)> {
        let arity = if self.vararg { args.len() } else { self.params };
        let Some(plan) = self.numeric_plans.iter().find(|p| p.arity == arity) else {
            return self.literal_result();
        };
        if let Some(binding) = plan.select {
            if !matches!(
                binding.native(&held, self, &plan.select_slot, &open)?,
                NativeCode::Select
            ) {
                return None;
            }
        }
        let unary = if let Some(binding) = plan.unary {
            let NativeCode::UnaryMath { eval, .. } = binding.native(&held, self, &plan.unary_slot, &open)? else {
                return None;
            };
            Some(eval)
        } else {
            None
        };
        if let Some(choice) = &plan.choice {
            return choice.run(args);
        }
        let mut numbers = [0.0; MAX_ARGS + MAX_TEMPS];
        for (dst, &v) in numbers.iter_mut().zip(args.get(..arity)?) {
            let Value::Number(n) = v else { return None };
            *dst = n;
        }
        let mut node = plan.nodes.last()?;
        loop {
            match *node {
                Node::Calculate { op, input, dest, next } => {
                    let input = input.read(&numbers);
                    numbers[dest] = match op {
                        Operation::Binary(opcode, rhs) => {
                            dialect.boxed(Vm::raw_arithmetic(opcode, input, rhs.read(&numbers)))
                        }
                        Operation::Negate => dialect.negate(input),
                        Operation::UnaryMath => dialect.boxed(unary?(input)),
                    };
                    node = &plan.nodes[next];
                }
                Node::Compare {
                    opcode,
                    lhs,
                    rhs,
                    yes,
                    no,
                } => {
                    node = &plan.nodes[if Vm::compare_numbers(opcode, lhs.read(&numbers), rhs.read(&numbers)) {
                        yes
                    } else {
                        no
                    }];
                }
                Node::Return { value, steps } => {
                    let value = match value {
                        Slot::Number(n) => Value::Number(n.read(&numbers)),
                        Slot::Bool(b) => Value::Bool(b),
                        Slot::Nil => Value::Nil,
                        _ => unreachable!(),
                    };
                    return Some((value, steps));
                }
            }
        }
    }
}
