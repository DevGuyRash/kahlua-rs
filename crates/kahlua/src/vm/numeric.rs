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
const MAX_WORDS: usize = 64;
const ANALYSIS_BUDGET: usize = 192;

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
    fn native(self, vm: &Vm, closure: &LuaClosure, proto: &LoadedProto) -> Option<NativeCode> {
        let held = match self {
            Self::Global(i) => vm.heap.rawget(closure.env, proto.constants[i]),
            Self::Upvalue(i) => match *vm.heap.upvalues.get(closure.upvalues[i].into()) {
                UpValue::Closed(v) => v,
                UpValue::Open(co, i) => vm.stack_value(co, i),
            },
        };
        let Value::Function(f) = held else { return None };
        f.is_native().then(|| vm.heap.native(f).code)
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
    temps: usize,
    pc: usize,
    steps: usize,
}

struct Builder<'a> {
    proto: &'a Proto,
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
        if state.temps == MAX_TEMPS {
            return None;
        }
        let dest = MAX_ARGS + state.temps;
        state.temps += 1;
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
                        state.registers[a] = Slot::literal(Vm::raw_arithmetic(opcode, x, y));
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

pub(super) fn compile(proto: &Proto) -> Box<[NumericPlan]> {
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
            temps: 0,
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
                nodes: builder.nodes.into_boxed_slice(),
            });
        }
    }
    plans.into_boxed_slice()
}

impl LoadedProto {
    pub(super) fn numeric_result(&self, args: &[Value], vm: &Vm, closure: &LuaClosure) -> Option<(Value, usize)> {
        let arity = if self.vararg { args.len() } else { self.params };
        let plan = self.numeric_plans.iter().find(|p| p.arity == arity)?;
        if let Some(binding) = plan.select {
            if !matches!(binding.native(vm, closure, self)?, NativeCode::Select) {
                return None;
            }
        }
        let unary = if let Some(binding) = plan.unary {
            let NativeCode::UnaryMath { eval, .. } = binding.native(vm, closure, self)? else {
                return None;
            };
            Some(eval)
        } else {
            None
        };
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
                        Operation::Binary(opcode, rhs) => Vm::raw_arithmetic(opcode, input, rhs.read(&numbers)),
                        Operation::Negate => vm.dialect.negate(input),
                        Operation::UnaryMath => unary?(input),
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
