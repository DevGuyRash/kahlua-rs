use kahlua_compiler::{Constant, Proto, opcode::*};

use super::{LoadedProto, LuaClosure, UpValue, Vm};
use crate::{
    Error, FnRef, TableRef, Value,
    value::{ProtoRef, UpRef},
};

impl Vm {
    pub(crate) fn allocate_closure(
        &mut self,
        proto: ProtoRef,
        env: TableRef,
        upvalues: Box<[UpRef]>,
    ) -> Result<FnRef, Error> {
        let closure = LuaClosure { proto, env, upvalues };
        let bytes = closure.allocation_size();
        self.heap.new_closure(closure, bytes)
    }

    pub(crate) fn load_proto(&mut self, proto: &Proto, chunk_name: &str, env: TableRef) -> Result<FnRef, Error> {
        // Every function of a chunk carries the same `Prototype.name` in Kahlua, so a stack trace
        // never mixes two names within one chunk.
        let name: Option<std::sync::Arc<str>> = (!chunk_name.is_empty()).then(|| chunk_name.into());
        let mut seen = std::collections::HashMap::new();
        let mut pending = vec![(proto, 0)];
        #[cfg(all(
            feature = "native-templates",
            target_arch = "x86_64",
            target_os = "linux",
            target_pointer_width = "64",
            not(miri)
        ))]
        let (mut native, native_capacity) = (
            super::threaded::templates::PendingCode::default(),
            self.code_arena.capacity(),
        );
        let root = loop {
            let (current, next) = pending.last_mut().expect("root prototype is pending");
            if let Some(child) = current.protos.get(*next) {
                *next += 1;
                if !seen.contains_key(&std::ptr::from_ref(child.as_ref())) {
                    pending.push((child.as_ref(), 0));
                }
                continue;
            }
            let (current, _) = pending.pop().unwrap();
            let checked = validate(current)?;
            let root = pending.is_empty();
            let constants = current
                .constants
                .iter()
                .map(|constant| {
                    Ok(match constant {
                        Constant::Nil => Value::Nil,
                        Constant::Bool(value) => Value::Bool(*value),
                        Constant::Number(value) => Value::Number(*value),
                        Constant::String(units) => Value::Str(self.heap.intern_units(units)?),
                    })
                })
                .collect::<Result<Box<[_]>, Error>>()?;
            let loaded = LoadedProto {
                source: name.clone().unwrap_or_else(|| current.source.clone()),
                code: super::decode::Program::load(checked, &constants, self.heap.limit.is_some()),
                constants,
                numeric_plans: if self.heap.limit.is_none() {
                    super::numeric::compile(current, self.dialect)
                } else {
                    Box::default()
                },
                children: current
                    .protos
                    .iter()
                    .map(|child| seen[&std::ptr::from_ref(child.as_ref())])
                    .collect(),
                lines: current.lines.clone().into_boxed_slice(),
                params: current.num_params.into(),
                vararg: current.is_vararg,
                registers: current.max_stack_size.into(),
                upvalues: current.num_upvalues.into(),
            };
            #[cfg(all(
                feature = "native-templates",
                target_arch = "x86_64",
                target_os = "linux",
                target_pointer_width = "64",
                not(miri)
            ))]
            let entries = native.stage(checked, &loaded, native_capacity);
            let bytes = loaded.allocation_size();
            let reference = self.heap.new_proto(loaded, bytes)?;
            #[cfg(all(
                feature = "native-templates",
                target_arch = "x86_64",
                target_os = "linux",
                target_pointer_width = "64",
                not(miri)
            ))]
            if let Some(entries) = entries {
                native.register(reference, entries);
            }
            if root {
                break reference;
            }
            seen.insert(std::ptr::from_ref(current), reference);
        };
        let upvalues = (0..proto.num_upvalues)
            .map(|_| self.heap.new_upvalue(UpValue::Closed(Value::Nil), 0))
            .collect::<Result<_, _>>()?;
        let closure = self.allocate_closure(root, env, upvalues)?;
        #[cfg(all(
            feature = "native-templates",
            target_arch = "x86_64",
            target_os = "linux",
            target_pointer_width = "64",
            not(miri)
        ))]
        self.code_arena.publish(native, &mut self.heap.protos);
        Ok(closure)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Validated<'a>(&'a Proto);

impl<'a> Validated<'a> {
    pub(super) fn proto(self) -> &'a Proto {
        self.0
    }
}

// Only executable words may be jump targets. SETLIST payloads and closure bindings are data.
fn validate(proto: &Proto) -> Result<Validated<'_>, Error> {
    let invalid = || Error::runtime("invalid bytecode");
    if proto.max_stack_size == 0 || proto.num_params > proto.max_stack_size || proto.code.is_empty() {
        return Err(invalid());
    }
    let registers = u32::from(proto.max_stack_size);
    let reg = |n| n < registers;
    let up = |n| n < u32::from(proto.num_upvalues);
    let konst = |n| (n as usize) < proto.constants.len();
    let rk = |n| if is_k(n) { konst(index_k(n)) } else { reg(n) };
    let mut executable = vec![false; proto.code.len()];
    let mut targets = Vec::new();
    let mut pc = 0;
    while let Some(&i) = proto.code.get(pc) {
        executable[pc] = true;
        pc += 1;
        let (opcode, a, b, c) = (op(i), a(i), b(i), c(i));
        let valid = match opcode {
            OP_MOVE => reg(a) && reg(b),
            OP_LOADK | OP_GETGLOBAL | OP_SETGLOBAL => reg(a) && konst(bx(i)),
            OP_LOADBOOL => {
                if c != 0 {
                    targets.push(pc + 1);
                }
                reg(a)
            }
            OP_LOADNIL => reg(a) && reg(b) && a <= b,
            OP_GETUPVAL | OP_SETUPVAL => reg(a) && up(b),
            OP_GETTABLE => reg(a) && reg(b) && rk(c),
            OP_SETTABLE => reg(a) && rk(b) && rk(c),
            OP_NEWTABLE => reg(a),
            OP_SELF => reg(a + 1) && reg(b) && rk(c),
            OP_ADD..=OP_POW => reg(a) && rk(b) && rk(c),
            // `-nil`, `-true` and `-false` reach OP_UNM with a constant-addressed B, because the
            // compiler forces a register only for a VK operand (parse.rs, `prefix`), exactly as
            // Kahlua's fork does. KahluaThread still reads that B as a register.
            OP_UNM => reg(a) && rk(b),
            OP_NOT | OP_LEN => reg(a) && reg(b),
            OP_CONCAT => reg(a) && reg(c) && b <= c,
            OP_JMP | OP_FORPREP | OP_FORLOOP => {
                targets.push(pc.checked_add_signed(sbx(i) as isize).ok_or_else(invalid)?);
                opcode == OP_JMP || reg(a + 3)
            }
            OP_EQ | OP_LT | OP_LE => {
                targets.push(pc + 1);
                rk(b) && rk(c)
            }
            OP_TEST | OP_TESTSET => {
                targets.push(pc + 1);
                reg(a) && (opcode == OP_TEST || reg(b))
            }
            OP_CALL | OP_TAILCALL => {
                reg(a) && (b == 0 || reg(a + b - 1)) && (opcode == OP_TAILCALL || c <= 1 || reg(a + c - 2))
            }
            OP_RETURN => (a <= registers) && (b <= 1 || reg(a + b - 2)),
            OP_TFORLOOP => {
                targets.push(pc + 1);
                c > 0 && reg(a + 2 + c)
            }
            OP_SETLIST => {
                if c == 0 {
                    let block = *proto.code.get(pc).ok_or_else(invalid)?;
                    if block == 0 {
                        return Err(invalid());
                    }
                    pc += 1;
                }
                reg(a + b)
            }
            OP_CLOSE => a <= registers,
            OP_CLOSURE => {
                let child = proto.protos.get(bx(i) as usize).ok_or_else(invalid)?;
                for _ in 0..child.num_upvalues {
                    let binding = *proto.code.get(pc).ok_or_else(invalid)?;
                    pc += 1;
                    let valid = match op(binding) {
                        OP_MOVE => reg(kahlua_compiler::opcode::b(binding)),
                        OP_GETUPVAL => up(kahlua_compiler::opcode::b(binding)),
                        _ => false,
                    };
                    if !valid {
                        return Err(invalid());
                    }
                }
                reg(a)
            }
            OP_VARARG => proto.is_vararg && reg(a) && (b <= 1 || reg(a + b - 2)),
            _ => false,
        };
        if !valid {
            return Err(invalid());
        }
    }
    if targets
        .into_iter()
        .any(|target| !executable.get(target).copied().unwrap_or(false))
    {
        return Err(invalid());
    }
    Ok(Validated(proto))
}
