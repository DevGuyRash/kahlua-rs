//! Select operand modes once when loading a validated prototype. Slow paths
//! recover the original instruction, and embedded data words stay verbatim.
use kahlua_compiler::opcode::*;

use super::threaded::{
    ADD_RR, CALL_ONE, CALL_RESULT, DIV_RR, FIELD, Handler, MUL_RR, SLOW, SUB_RR, TABLE_NEXT, TAIL_RESULT,
    compare_handler, end_of_program, pair, read_handler, step,
};

#[repr(u8)]
#[derive(Clone, Copy, Eq, PartialEq)]
enum Form {
    Original,
    Slow,
    StringField,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Instruction {
    pub(super) run: Handler,
    form: Form,
    pub(super) a: u8,
    pub(super) b: u8,
    pub(super) c: u8,
    /// Original bytecode, or the interned key for a resolved string field.
    payload: u32,
}

impl Instruction {
    fn compile(proto: &kahlua_compiler::Proto, constants: &[crate::Value]) -> Box<[Self]> {
        let words = &proto.code;
        let mut out: Vec<_> = words.iter().copied().map(Self::new).collect();
        for (pc, words) in words.windows(2).enumerate() {
            if let Some(run) = pair_handler(kind(words[0]), kind(words[1])) {
                out[pc].run = run;
            }
        }
        Self::prepare_operands(proto, constants, &mut out);
        let mut stop = Self::new(0);
        stop.run = end_of_program;
        out.push(stop);
        out.into_boxed_slice()
    }

    /// Resolve string keys and bound the non-nil registers just before calls.
    /// Re-entered blocks and closes start with a full frame because a callback
    /// can write through an open slot.
    fn prepare_operands(proto: &kahlua_compiler::Proto, constants: &[crate::Value], code: &mut [Self]) {
        let mut incoming = vec![false; code.len()];
        let mut pc = 0;
        while pc < code.len() {
            let word = code[pc].payload;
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
        // Calls and generic iterators keep their original word, leaving C
        // or B available for the register clearing bound.
        let mut high = proto.num_params;
        let mut pc = 0;
        while pc < code.len() {
            if incoming[pc] {
                high = full;
            }
            let inst = &mut code[pc];
            let word = inst.payload;
            pc += 1;
            match op(word) {
                opcode @ (OP_EQ | OP_LT | OP_LE) => {
                    inst.run = compare_handler(
                        opcode,
                        is_k(b(word)),
                        is_k(c(word)),
                        proto.code.get(pc).is_some_and(|&w| op(w) == OP_JMP),
                    );
                }
                OP_GETTABLE => {
                    let literal = is_k(c(word)) && matches!(constants[inst.c as usize], crate::Value::Str(_));
                    if literal || !is_k(c(word)) {
                        let test = proto
                            .code
                            .get(pc)
                            .copied()
                            .filter(|&next| op(next) == OP_TEST && a(next) == a(word));
                        inst.run = read_handler(literal, test.map(|w| c(w) != 0));
                    }
                }
                _ => {}
            }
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
                OP_GETTABLE if is_k(c(word)) => {
                    if let crate::Value::Str(key) = constants[inst.c as usize] {
                        inst.form = Form::StringField;
                        inst.payload = key.index;
                    }
                    high = high.max(inst.a + 1);
                }
                OP_SELF => high = high.max(inst.a + 2),
                OP_LOADNIL => {}
                _ => high = high.max(inst.a + 1),
            }
        }
    }

    pub(super) fn slow_word(&self) -> Option<u32> {
        (self.form == Form::Slow).then_some(self.payload)
    }

    pub(super) fn field_key(&self) -> crate::value::FieldKey {
        debug_assert!(self.form == Form::StringField);
        crate::value::FieldKey(self.payload)
    }

    pub(super) fn literal_key(&self) -> Option<crate::value::FieldKey> {
        (self.form == Form::StringField).then_some(crate::value::FieldKey(self.payload))
    }

    /// Only the field handler needs to reconstruct its instruction. The
    /// opcode parameter is the same one that selected the threaded handler.
    #[inline(always)]
    pub(super) fn word_for<const OP: u32>(&self) -> u32 {
        if OP == FIELD {
            self.original_word()
        } else {
            debug_assert!(self.form != Form::StringField);
            self.payload
        }
    }

    fn original_word(&self) -> u32 {
        if self.form == Form::StringField {
            abc(
                OP_GETTABLE,
                u32::from(self.a),
                u32::from(self.b),
                BITRK | u32::from(self.c),
            )
        } else {
            self.payload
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
            OP_RETURN,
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
            form: if kind == SLOW { Form::Slow } else { Form::Original },
            a: a(word) as u8,
            b: b(word) as u8,
            c: c(word) as u8,
            payload: word,
        }
    }
}

/// Packed prototypes retain their byte charge and decode register operands
/// lazily. The cache is shared across the state's packed instruction tapes.
#[derive(Default)]
pub(crate) struct PackedCache(Option<Box<[Instruction; 256]>>);

impl PackedCache {
    pub(super) fn get(&mut self, word: u32) -> &Instruction {
        let entries = self.0.get_or_insert_with(|| Box::new([Instruction::new(0); 256]));
        let at = (word.wrapping_mul(0x9e37_79b9) >> 24) as usize;
        let entry = &mut entries[at];
        if entry.payload != word {
            *entry = Instruction::new(word);
        }
        entry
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
        OP_CLOSURE | OP_CLOSE | OP_CONCAT | OP_SETGLOBAL | OP_SETLIST | OP_VARARG => SLOW,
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

pub(super) struct Tape {
    words: Box<[Instruction]>,
    #[cfg(all(
        feature = "native-templates",
        target_arch = "x86_64",
        target_os = "linux",
        target_pointer_width = "64",
        not(miri)
    ))]
    image: Option<usize>,
}

impl std::ops::Deref for Tape {
    type Target = [Instruction];
    fn deref(&self) -> &[Instruction] {
        &self.words
    }
}

/// Keep the two-word prototype descriptor used by the heap's live-byte charge.
/// The word count excludes the trailing dispatch sentinel.
pub(super) struct ThreadedTape {
    tape: Box<Tape>,
    words: usize,
}

impl std::ops::Deref for ThreadedTape {
    type Target = [Instruction];
    fn deref(&self) -> &[Instruction] {
        &self.tape
    }
}

pub(super) enum Program {
    Packed(Box<[u32]>),
    Threaded(ThreadedTape),
}

impl Program {
    pub(super) fn load(checked: super::validate::Validated<'_>, constants: &[crate::Value], limited: bool) -> Self {
        let proto = checked.proto();
        if limited {
            Self::Packed(proto.code.clone().into_boxed_slice())
        } else {
            let words = Instruction::compile(proto, constants);
            Self::Threaded(ThreadedTape {
                words: proto.code.len(),
                tape: Box::new(Tape {
                    words,
                    #[cfg(all(
                        feature = "native-templates",
                        target_arch = "x86_64",
                        target_os = "linux",
                        target_pointer_width = "64",
                        not(miri)
                    ))]
                    image: None,
                }),
            })
        }
    }

    #[cfg(all(
        feature = "native-templates",
        target_arch = "x86_64",
        target_os = "linux",
        target_pointer_width = "64",
        not(miri)
    ))]
    pub(super) fn native_tape(&self) -> Option<&[Instruction]> {
        match self {
            Self::Threaded(code) => Some(code),
            Self::Packed(_) => None,
        }
    }

    #[cfg(all(
        feature = "native-templates",
        target_arch = "x86_64",
        target_os = "linux",
        target_pointer_width = "64",
        not(miri)
    ))]
    pub(super) fn publish_native(&mut self, image: usize) -> &mut [Instruction] {
        let Self::Threaded(code) = self else {
            unreachable!("native code has a threaded tape")
        };
        debug_assert!(code.tape.image.is_none());
        code.tape.image = Some(image);
        &mut code.tape.words
    }

    #[cfg(all(
        feature = "native-templates",
        target_arch = "x86_64",
        target_os = "linux",
        target_pointer_width = "64",
        not(miri)
    ))]
    pub(super) fn native_image(&self) -> Option<usize> {
        match self {
            Self::Threaded(code) => code.tape.image,
            Self::Packed(_) => None,
        }
    }

    pub(super) fn bytes(&self) -> usize {
        match self {
            Self::Packed(w) => size_of_val(&**w),
            Self::Threaded(w) => w.words * size_of::<Instruction>(),
        }
    }

    pub(super) fn word(&self, i: usize) -> Option<u32> {
        match self {
            Self::Packed(w) => w.get(i).copied(),
            Self::Threaded(w) => w[..w.words].get(i).map(Instruction::original_word),
        }
    }
}

const _: () = assert!(size_of::<Instruction>() == size_of::<usize>() + 8);

const _: () = {
    #[allow(dead_code)]
    enum ChargedProgram {
        Packed(Box<[u32]>),
        Threaded(Box<[Instruction]>),
    }
    assert!(size_of::<Program>() == size_of::<ChargedProgram>());
    assert!(std::mem::offset_of!(Instruction, run) == 0);
};
