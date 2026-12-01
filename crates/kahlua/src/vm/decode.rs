//! The execution form of a validated word. Keep the original word for the slow path and
//! payloads, but select common operand modes once, before the prototype runs.
use kahlua_compiler::opcode::*;

use super::threaded::{
    ADD_RR, CALL_ONE, CALL_RESULT, DIV_RR, FIELD, Handler, MUL_RR, SLOW, SUB_RR, TABLE_NEXT, TAIL_RESULT, pair, step,
};

#[derive(Clone, Copy)]
pub(super) struct Instruction {
    pub(super) run: Handler,
    pub(super) slow: bool,
    pub(super) a: u8,
    pub(super) b: u8,
    pub(super) c: u8,
    pub(super) word: u32,
}

impl Instruction {
    fn compile(proto: &kahlua_compiler::Proto) -> Box<[Self]> {
        let words = &proto.code;
        let mut out: Box<[_]> = words.iter().copied().map(Self::new).collect();
        for (pc, words) in words.windows(2).enumerate() {
            if let Some(run) = pair_handler(kind(words[0]), kind(words[1])) {
                out[pc].run = run;
            }
        }
        Self::call_tops(proto, &mut out);
        out
    }

    /// Upper bound on non-nil registers just before a call. A fixed-result
    /// call clears the rest of its frame. Re-entered blocks and closes start
    /// with a full frame, as a callback can have written through an open slot.
    fn call_tops(proto: &kahlua_compiler::Proto, code: &mut [Self]) {
        let mut incoming = vec![false; code.len()];
        let mut pc = 0;
        while pc < code.len() {
            let word = code[pc].word;
            pc += 1;
            match op(word) {
                OP_JMP | OP_FORLOOP | OP_FORPREP => incoming[pc.wrapping_add_signed(sbx(word) as isize)] = true,
                OP_EQ | OP_LT | OP_LE | OP_TEST | OP_TESTSET | OP_TFORLOOP => incoming[pc + 1] = true,
                OP_LOADBOOL if c(word) != 0 => incoming[pc + 1] = true,
                OP_SETLIST if c(word) == 0 => pc += 1,
                OP_CLOSURE => pc += proto.protos[bx(word) as usize].num_upvalues as usize,
                _ => {}
            }
        }
        let full = proto.max_stack_size;
        // The original word retains all operands. A direct call can use C for
        // its clearing bound, and a generic iterator can use B.
        let mut high = proto.num_params;
        let mut pc = 0;
        while pc < code.len() {
            if incoming[pc] {
                high = full;
            }
            let inst = &mut code[pc];
            let word = inst.word;
            pc += 1;
            match op(word) {
                OP_CALL => {
                    inst.c = high;
                    high = if c(word) == 0 {
                        full
                    } else {
                        (a(word) + c(word) - 1) as u8
                    };
                }
                OP_CLOSE | OP_SETUPVAL => high = full,
                OP_CLOSURE => {
                    high = full;
                    pc += proto.protos[bx(word) as usize].num_upvalues as usize;
                }
                OP_SETLIST => pc += usize::from(c(word) == 0),
                OP_SETTABLE | OP_SETGLOBAL | OP_JMP | OP_LT | OP_LE | OP_EQ | OP_TEST | OP_RETURN | OP_TAILCALL => {}
                OP_TFORLOOP => {
                    inst.b = high;
                    high = full;
                }
                OP_FORLOOP | OP_FORPREP | OP_VARARG => high = full,
                OP_SELF => high = high.max(inst.a + 2),
                OP_LOADNIL => {}
                _ => high = high.max(inst.a + 1),
            }
        }
    }

    pub(super) fn new(word: u32) -> Self {
        let kind = kind(word);
        macro_rules! handler {
            ($($opcode:ident),+) => {
                match kind { $($opcode => step::<$opcode> as Handler,)+ _ => step::<SLOW> }
            }
        }
        let run = handler!(
            OP_MOVE,
            OP_LOADK,
            OP_LOADBOOL,
            OP_LOADNIL,
            OP_NOT,
            OP_TESTSET,
            OP_TEST,
            OP_UNM,
            OP_LEN,
            OP_SETTABLE,
            OP_NEWTABLE,
            OP_SETUPVAL,
            OP_GETUPVAL,
            OP_EQ,
            OP_LT,
            OP_LE,
            OP_FORPREP,
            OP_FORLOOP,
            OP_JMP,
            OP_GETGLOBAL,
            OP_SELF,
            ADD_RR,
            SUB_RR,
            MUL_RR,
            DIV_RR,
            OP_ADD,
            OP_SUB,
            OP_MUL,
            OP_DIV,
            OP_MOD,
            OP_POW,
            TABLE_NEXT,
            CALL_ONE,
            CALL_RESULT,
            TAIL_RESULT,
            FIELD,
            OP_GETTABLE
        );
        Self {
            run,
            slow: kind == SLOW,
            a: a(word) as u8,
            b: b(word) as u8,
            c: c(word) as u8,
            word,
        }
    }
}

fn kind(i: u32) -> u32 {
    match op(i) {
        n @ OP_ADD..=OP_DIV if !is_k(b(i)) && !is_k(c(i)) => ADD_RR + n - OP_ADD,
        OP_GETTABLE if is_k(c(i)) => FIELD,
        OP_CALL if c(i) == 2 && b(i) > 0 && b(i) < 256 => CALL_ONE,
        OP_TFORLOOP => TABLE_NEXT,
        OP_CALL => CALL_RESULT,
        OP_TAILCALL => TAIL_RESULT,
        OP_RETURN | OP_CLOSURE | OP_CLOSE | OP_CONCAT | OP_SETGLOBAL | OP_SETLIST | OP_VARARG => SLOW,
        n => n,
    }
}

// Fuse common loads, arithmetic, call setup and branches. The second word
// retains its own handler for branches that enter the pair in the middle.
fn pair_handler(first: u32, second: u32) -> Option<Handler> {
    macro_rules! follow {
        ($first:ident; $($second:ident),+) => {
            match second { $($second => Some(pair::<$first,$second> as Handler),)+ _ => None }
        };
    }
    match first {
        FIELD => {
            follow!(FIELD; FIELD, OP_GETTABLE, OP_TEST, OP_TESTSET, OP_LT, OP_LE, OP_EQ, SUB_RR, ADD_RR, OP_MOVE, CALL_ONE, SLOW)
        }
        OP_GETTABLE => follow!(OP_GETTABLE; OP_TEST, OP_TESTSET, FIELD, SUB_RR, OP_LT, OP_LE, OP_EQ, CALL_ONE, SLOW),
        OP_GETUPVAL => follow!(OP_GETUPVAL; FIELD, OP_MOVE, OP_LOADK, OP_GETTABLE, CALL_ONE, SLOW),
        OP_GETGLOBAL => follow!(OP_GETGLOBAL; FIELD, OP_MOVE, OP_LOADK, CALL_ONE, SLOW),
        OP_MOVE => follow!(OP_MOVE; OP_MOVE, FIELD, OP_LOADK, CALL_ONE, SLOW),
        OP_LOADK => follow!(OP_LOADK; OP_LOADK, OP_MOVE, OP_SETTABLE, CALL_ONE, SLOW),
        ADD_RR => follow!(ADD_RR; ADD_RR, SUB_RR, MUL_RR, DIV_RR, OP_LT, OP_LE, CALL_ONE, SLOW),
        SUB_RR => follow!(SUB_RR; ADD_RR, SUB_RR, MUL_RR, DIV_RR, OP_LT, OP_LE, CALL_ONE, SLOW),
        MUL_RR => follow!(MUL_RR; ADD_RR, SUB_RR, MUL_RR, DIV_RR, OP_LT, OP_LE, CALL_ONE, SLOW),
        DIV_RR => follow!(DIV_RR; ADD_RR, SUB_RR, MUL_RR, DIV_RR, OP_LT, OP_LE, CALL_ONE, SLOW),
        TABLE_NEXT => follow!(TABLE_NEXT; OP_JMP),
        OP_TEST => follow!(OP_TEST; OP_JMP),
        OP_TESTSET => follow!(OP_TESTSET; OP_JMP),
        OP_LT => follow!(OP_LT; OP_JMP),
        OP_LE => follow!(OP_LE; OP_JMP),
        OP_EQ => follow!(OP_EQ; OP_JMP),
        _ => None,
    }
}

pub(super) enum Program {
    Packed(Box<[u32]>),
    Threaded(Box<[Instruction]>),
}

impl Program {
    pub(super) fn load(proto: &kahlua_compiler::Proto, limited: bool) -> Self {
        if limited {
            Self::Packed(proto.code.clone().into_boxed_slice())
        } else {
            Self::Threaded(Instruction::compile(proto))
        }
    }

    pub(super) fn len(&self) -> usize {
        match self {
            Self::Packed(w) => w.len(),
            Self::Threaded(w) => w.len(),
        }
    }

    pub(super) fn bytes(&self) -> usize {
        match self {
            Self::Packed(w) => size_of_val(&**w),
            Self::Threaded(w) => size_of_val(&**w),
        }
    }

    pub(super) fn word(&self, i: usize) -> Option<u32> {
        match self {
            Self::Packed(w) => w.get(i).copied(),
            Self::Threaded(w) => w.get(i).map(|x| x.word),
        }
    }
}
