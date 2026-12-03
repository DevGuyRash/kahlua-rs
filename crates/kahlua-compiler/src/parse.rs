//! The parser and code generator: Kahlua2's `LexState` grammar rules together with `FuncState`, its port of
//! `lparser.c` and `lcode.c`. There is no syntax tree; a rule emits instructions as it reads, exactly as Lua does.
//!
//! Java's two mutually referring objects (`LexState.fs` and `FuncState.ls`) become one [`Parser`] holding a stack
//! of [`FuncState`]s, because the chain of function states, and the chain of blocks inside each, is always a stack.
//! `InstructionPtr` becomes an index into the current function's code.

use std::collections::HashMap;
use std::sync::Arc;

use crate::CompileError;
use crate::lex::{self, Lexer};
use crate::opcode::*;
use crate::proto::{Constant, LocalVar, Proto};

type R<T> = Result<T, CompileError>;

/// Marks the end of a patch list. It is invalid both as an absolute address and as a list link.
const NO_JUMP: i32 = -1;

/* binary operators; grep "ORDER OPR" in Lua if these change */
const OPR_ADD: i32 = 0;
const OPR_SUB: i32 = 1;
const OPR_MUL: i32 = 2;
const OPR_DIV: i32 = 3;
const OPR_MOD: i32 = 4;
const OPR_POW: i32 = 5;
const OPR_CONCAT: i32 = 6;
const OPR_NE: i32 = 7;
const OPR_EQ: i32 = 8;
const OPR_LT: i32 = 9;
const OPR_LE: i32 = 10;
const OPR_GT: i32 = 11;
const OPR_GE: i32 = 12;
const OPR_AND: i32 = 13;
const OPR_OR: i32 = 14;
const OPR_NOBINOPR: i32 = 15;

/* unary operators */
const OPR_MINUS: i32 = 0;
const OPR_NOT: i32 = 1;
const OPR_LEN: i32 = 2;
const OPR_NOUNOPR: i32 = 3;

/* expression kinds */
const VVOID: i32 = 0; /* no value */
const VNIL: i32 = 1;
const VTRUE: i32 = 2;
const VFALSE: i32 = 3;
const VK: i32 = 4; /* info = index of constant in 'k' */
const VKNUM: i32 = 5; /* nval = numerical value */
const VLOCAL: i32 = 6; /* info = local register */
const VUPVAL: i32 = 7; /* info = index of upvalue in 'upvalues' */
const VGLOBAL: i32 = 8; /* info = index of table, aux = index of global name in 'k' */
const VINDEXED: i32 = 9; /* info = table register, aux = index register (or 'k') */
const VJMP: i32 = 10; /* info = instruction pc */
const VRELOCABLE: i32 = 11; /* info = instruction pc */
const VNONRELOC: i32 = 12; /* info = result register */
const VCALL: i32 = 13; /* info = instruction pc */
const VVARARG: i32 = 14; /* info = instruction pc */

const PRIORITY_LEFT: [i32; 15] = [6, 6, 7, 7, 7, 10, 5, 3, 3, 3, 3, 3, 3, 2, 1];
const PRIORITY_RIGHT: [i32; 15] = [6, 6, 7, 7, 7, 9, 4, 3, 3, 3, 3, 3, 3, 2, 1];
const UNARY_PRIORITY: i32 = 8;

const MAXSTACK: i32 = 250;
const LUAI_MAXUPVALUES: usize = 60;
const LUAI_MAXVARS: usize = 200;
const LUAI_MAXCCALLS: i32 = 200;
const LUA_MULTRET: i32 = -1;
/// `Integer.MAX_VALUE - 2`, Kahlua's `MAX_INT`.
const MAX_INT: i32 = i32::MAX - 2;

const VARARG_HASARG: i32 = 1;
const VARARG_ISVARARG: i32 = 2;
const VARARG_NEEDSARG: i32 = 4;

/// An invalid register that fits in eight bits.
const NO_REG: i32 = MAXARG_A as i32;

const RESERVED_LOCAL_VAR_FOR_CONTROL: &str = "(for control)";
const RESERVED_LOCAL_VAR_FOR_STATE: &str = "(for state)";
const RESERVED_LOCAL_VAR_FOR_GENERATOR: &str = "(for generator)";
const RESERVED_LOCAL_VAR_FOR_STEP: &str = "(for step)";
const RESERVED_LOCAL_VAR_FOR_LIMIT: &str = "(for limit)";
const RESERVED_LOCAL_VAR_FOR_INDEX: &str = "(for index)";

// =============================================================
// instruction fields, as FuncState's lopcodes.h half writes them
// =============================================================

const MASK_OP: u32 = ((1 << SIZE_OP) - 1) << POS_OP;
const MASK_A: u32 = ((1 << SIZE_A) - 1) << POS_A;
const MASK_B: u32 = ((1 << SIZE_B) - 1) << POS_B;
const MASK_C: u32 = ((1 << SIZE_C) - 1) << POS_C;
const MASK_BX: u32 = ((1 << SIZE_BX) - 1) << POS_BX;

fn create_abc(o: u32, a: i32, b: i32, c: i32) -> u32 {
    ((o << POS_OP) & MASK_OP)
        | (((a as u32) << POS_A) & MASK_A)
        | (((b as u32) << POS_B) & MASK_B)
        | (((c as u32) << POS_C) & MASK_C)
}

fn create_abx(o: u32, a: i32, bc: i32) -> u32 {
    ((o << POS_OP) & MASK_OP) | (((a as u32) << POS_A) & MASK_A) | (((bc as u32) << POS_BX) & MASK_BX)
}

fn set_opcode(i: &mut u32, o: u32) {
    *i = (*i & !MASK_OP) | ((o << POS_OP) & MASK_OP);
}

fn setarg_a(i: &mut u32, u: i32) {
    *i = (*i & !MASK_A) | (((u as u32) << POS_A) & MASK_A);
}

fn setarg_b(i: &mut u32, u: i32) {
    *i = (*i & !MASK_B) | (((u as u32) << POS_B) & MASK_B);
}

fn setarg_c(i: &mut u32, u: i32) {
    *i = (*i & !MASK_C) | (((u as u32) << POS_C) & MASK_C);
}

fn setarg_bx(i: &mut u32, u: i32) {
    *i = (*i & !MASK_BX) | (((u as u32) << POS_BX) & MASK_BX);
}

fn setarg_sbx(i: &mut u32, u: i32) {
    setarg_bx(i, u + MAXARG_SBX);
}

fn get_opcode(i: u32) -> u32 {
    crate::opcode::op(i)
}

fn getarg_a(i: u32) -> i32 {
    crate::opcode::a(i) as i32
}

fn getarg_b(i: u32) -> i32 {
    crate::opcode::b(i) as i32
}

fn getarg_c(i: u32) -> i32 {
    crate::opcode::c(i) as i32
}

fn getarg_sbx(i: u32) -> i32 {
    crate::opcode::sbx(i)
}

fn isk(x: i32) -> bool {
    x & (BITRK as i32) != 0
}

fn rkask(x: i32) -> i32 {
    x | (BITRK as i32)
}

/* basic instruction format */
const IABC: u32 = 0;
const IABX: u32 = 1;
const IASBX: u32 = 2;

/* OpArgMask */
const OPARG_N: u32 = 0;
const OPARG_U: u32 = 1;
const OPARG_R: u32 = 2;
const OPARG_K: u32 = 3;

const fn opmode(t: u32, a: u32, b: u32, c: u32, m: u32) -> u8 {
    ((t << 7) | (a << 6) | (b << 4) | (c << 2) | m) as u8
}

/// `luaP_opmodes`: the properties of each instruction.
const LUAP_OPMODES: [u8; NUM_OPCODES as usize] = [
    opmode(0, 1, OPARG_R, OPARG_N, IABC),  /* OP_MOVE */
    opmode(0, 1, OPARG_K, OPARG_N, IABX),  /* OP_LOADK */
    opmode(0, 1, OPARG_U, OPARG_U, IABC),  /* OP_LOADBOOL */
    opmode(0, 1, OPARG_R, OPARG_N, IABC),  /* OP_LOADNIL */
    opmode(0, 1, OPARG_U, OPARG_N, IABC),  /* OP_GETUPVAL */
    opmode(0, 1, OPARG_K, OPARG_N, IABX),  /* OP_GETGLOBAL */
    opmode(0, 1, OPARG_R, OPARG_K, IABC),  /* OP_GETTABLE */
    opmode(0, 0, OPARG_K, OPARG_N, IABX),  /* OP_SETGLOBAL */
    opmode(0, 0, OPARG_U, OPARG_N, IABC),  /* OP_SETUPVAL */
    opmode(0, 0, OPARG_K, OPARG_K, IABC),  /* OP_SETTABLE */
    opmode(0, 1, OPARG_U, OPARG_U, IABC),  /* OP_NEWTABLE */
    opmode(0, 1, OPARG_R, OPARG_K, IABC),  /* OP_SELF */
    opmode(0, 1, OPARG_K, OPARG_K, IABC),  /* OP_ADD */
    opmode(0, 1, OPARG_K, OPARG_K, IABC),  /* OP_SUB */
    opmode(0, 1, OPARG_K, OPARG_K, IABC),  /* OP_MUL */
    opmode(0, 1, OPARG_K, OPARG_K, IABC),  /* OP_DIV */
    opmode(0, 1, OPARG_K, OPARG_K, IABC),  /* OP_MOD */
    opmode(0, 1, OPARG_K, OPARG_K, IABC),  /* OP_POW */
    opmode(0, 1, OPARG_R, OPARG_N, IABC),  /* OP_UNM */
    opmode(0, 1, OPARG_R, OPARG_N, IABC),  /* OP_NOT */
    opmode(0, 1, OPARG_R, OPARG_N, IABC),  /* OP_LEN */
    opmode(0, 1, OPARG_R, OPARG_R, IABC),  /* OP_CONCAT */
    opmode(0, 0, OPARG_R, OPARG_N, IASBX), /* OP_JMP */
    opmode(1, 0, OPARG_K, OPARG_K, IABC),  /* OP_EQ */
    opmode(1, 0, OPARG_K, OPARG_K, IABC),  /* OP_LT */
    opmode(1, 0, OPARG_K, OPARG_K, IABC),  /* OP_LE */
    opmode(1, 1, OPARG_R, OPARG_U, IABC),  /* OP_TEST */
    opmode(1, 1, OPARG_R, OPARG_U, IABC),  /* OP_TESTSET */
    opmode(0, 1, OPARG_U, OPARG_U, IABC),  /* OP_CALL */
    opmode(0, 1, OPARG_U, OPARG_U, IABC),  /* OP_TAILCALL */
    opmode(0, 0, OPARG_U, OPARG_N, IABC),  /* OP_RETURN */
    opmode(0, 1, OPARG_R, OPARG_N, IASBX), /* OP_FORLOOP */
    opmode(0, 1, OPARG_R, OPARG_N, IASBX), /* OP_FORPREP */
    opmode(1, 0, OPARG_N, OPARG_U, IABC),  /* OP_TFORLOOP */
    opmode(0, 0, OPARG_U, OPARG_U, IABC),  /* OP_SETLIST */
    opmode(0, 0, OPARG_N, OPARG_N, IABC),  /* OP_CLOSE */
    opmode(0, 1, OPARG_U, OPARG_N, IABX),  /* OP_CLOSURE */
    opmode(0, 1, OPARG_U, OPARG_N, IABC),  /* OP_VARARG */
];

fn get_op_mode(m: u32) -> u32 {
    u32::from(LUAP_OPMODES[m as usize]) & 3
}

fn get_b_mode(m: u32) -> u32 {
    (u32::from(LUAP_OPMODES[m as usize]) >> 4) & 3
}

fn get_c_mode(m: u32) -> u32 {
    (u32::from(LUAP_OPMODES[m as usize]) >> 2) & 3
}

/// Whether an instruction is a test, which decides whether a jump at `pc` is controlled by the instruction before
/// it. `setlist` writes the count of a long constructor as a bare word in the code, and the low six bits of that
/// word need not be an opcode at all, so a word that is not one is simply not a test. Lua 5.1 and Kahlua both
/// read past the end of their table here: Kahlua throws out of the compiler and C is undefined.
fn test_t_mode(m: u32) -> bool {
    LUAP_OPMODES
        .get(m as usize)
        .is_some_and(|&flags| u32::from(flags) & (1 << 7) != 0)
}

/// Converts an integer to a "floating point byte" `eeeeexxx`, whose value is `(1xxx) * 2^(eeeee - 1)` when
/// `eeeee` is not zero and `xxx` otherwise.
fn int2fb(mut x: i32) -> i32 {
    let mut e = 0;
    while x >= 16 {
        x = (x + 1) >> 1;
        e += 1;
    }
    if x < 8 { x } else { ((e + 1) << 3) | (x - 8) }
}

// =============================================================
// the pieces of state
// =============================================================

/// `ExpDesc`: where an expression's value is, and the jump lists that reach it.
#[derive(Clone, Copy)]
struct ExpDesc {
    k: i32,
    info: i32,
    aux: i32,
    nval: f64,
    has_nval: bool,
    /// patch list of 'exit when true'
    t: i32,
    /// patch list of 'exit when false'
    f: i32,
}

impl Default for ExpDesc {
    /// Java's `new ExpDesc()`: every field zero, `t` and `f` included, which `init` then sets to `NO_JUMP`.
    fn default() -> Self {
        Self {
            k: VVOID,
            info: 0,
            aux: 0,
            nval: 0.0,
            has_nval: false,
            t: 0,
            f: 0,
        }
    }
}

impl ExpDesc {
    fn init(k: i32, i: i32) -> Self {
        Self {
            k,
            info: i,
            aux: 0,
            nval: 0.0,
            has_nval: false,
            t: NO_JUMP,
            f: NO_JUMP,
        }
    }

    fn set_nval(&mut self, r: f64) {
        self.nval = r;
        self.has_nval = true;
    }

    fn nval(&self) -> f64 {
        if self.has_nval { self.nval } else { f64::from(self.info) }
    }

    fn hasjumps(&self) -> bool {
        self.t != self.f
    }

    fn isnumeral(&self) -> bool {
        self.k == VKNUM && self.t == NO_JUMP && self.f == NO_JUMP
    }
}

#[derive(Default)]
struct BlockCnt {
    /// list of jumps out of this loop
    breaklist: i32,
    /// number of active locals outside the breakable structure
    nactvar: i32,
    /// some variable in the block is an upvalue
    upval: bool,
    /// the block is a loop
    isbreakable: bool,
}

/// The table in a constructor, and how much of it is pending.
struct ConsControl {
    /// last list item read
    v: ExpDesc,
    /// the register of the table, Kahlua's `cc.t.info`
    t_info: i32,
    /// total number of 'record' elements
    nh: i32,
    /// total number of array elements
    na: i32,
    /// number of array elements pending to be stored
    tostore: i32,
}

/// A constant table key with Java's `Hashtable` equality: a `Double` key compares by `doubleToLongBits`, so
/// `0.0` and `-0.0` are different keys and every NaN is the same key.
#[derive(PartialEq, Eq, Hash)]
enum ConstKey {
    Nil,
    Bool(bool),
    Num(u64),
    Str(Arc<[u16]>),
}

fn double_to_long_bits(r: f64) -> u64 {
    if r.is_nan() { 0x7ff8_0000_0000_0000 } else { r.to_bits() }
}

struct FuncState {
    name: Option<Option<Arc<[u16]>>>,
    code: Vec<u32>,
    lines: Vec<u32>,
    constants: Vec<Constant>,
    protos: Vec<Arc<Proto>>,
    num_upvalues: i32,
    num_params: i32,
    max_stack_size: i32,
    is_vararg: i32,
    linedefined: u32,
    lastlinedefined: u32,
    /// table to find (and reuse) elements in 'k'
    htable: HashMap<ConstKey, i32>,
    /// chain of current blocks
    bl: Vec<BlockCnt>,
    /// 'pc' of last 'jump target'
    lasttarget: i32,
    /// list of pending jumps to 'pc'
    jpc: i32,
    /// first free register
    freereg: i32,
    /// number of active local variables
    nactvar: i32,
    locvars: Vec<LocalVar>,
    upvalue_names: Vec<Arc<[u16]>>,
    upvalues_k: Vec<i32>,
    upvalues_info: Vec<i32>,
    /// declared-variable stack: indices into `locvars`.
    ///
    /// Kahlua narrows the index to a Java `short`, so a function that *declares* more than 32767 locals (only the
    /// active count is capped at 200, and each block gives its own back) stores a negative index and throws an
    /// ArrayIndexOutOfBoundsException out of the compiler. This holds the index whole.
    actvar: Vec<u16>,
}

impl FuncState {
    fn new() -> Self {
        Self {
            name: None,
            code: Vec::new(),
            lines: Vec::new(),
            constants: Vec::new(),
            protos: Vec::new(),
            num_upvalues: 0,
            num_params: 0,
            max_stack_size: 2, // registers 0/1 are always valid
            is_vararg: 0,
            linedefined: 0,
            lastlinedefined: 0,
            htable: HashMap::new(),
            bl: Vec::new(),
            lasttarget: -1,
            jpc: NO_JUMP,
            freereg: 0,
            nactvar: 0,
            locvars: Vec::new(),
            upvalue_names: Vec::new(),
            upvalues_k: vec![0; LUAI_MAXUPVALUES],
            upvalues_info: vec![0; LUAI_MAXUPVALUES],
            actvar: vec![0; LUAI_MAXVARS],
        }
    }

    /// The next position to code, Java's `fs.pc`.
    fn pc(&self) -> i32 {
        self.code.len() as i32
    }

    fn getlocvar(&self, i: i32) -> &[u16] {
        &self.locvars[usize::from(self.actvar[i as usize])].name
    }
}

/// One compilation: the lexer, the stack of function states and the syntax nesting counter.
struct Parser {
    lx: Lexer,
    fs: Vec<FuncState>,
    /// `Prototype.name`, shared by every prototype in the chunk.
    name: Arc<str>,
    token_function_names: bool,
    /// `LexState.nCcalls`
    ncalls: i32,
}

pub(crate) fn compile(
    src: &[u16],
    name: &str,
    source: &str,
    token_function_names: bool,
) -> Result<Proto, CompileError> {
    let mut p = Parser {
        lx: Lexer::new(src, source),
        fs: Vec::new(),
        name: Arc::from(name),
        token_function_names,
        ncalls: 0,
    };
    p.open_func();
    p.fs_mut().is_vararg = VARARG_ISVARARG; /* main func. is always vararg */
    p.lx.next()?; /* read first token */
    p.chunk()?;
    p.check(lex::TK_EOS)?;
    let (proto, _) = p.close_func()?;
    debug_assert!(p.fs.is_empty());
    debug_assert!(proto.num_upvalues == 0);
    Ok(proto)
}

impl Parser {
    fn fs(&self) -> &FuncState {
        self.fs.last().expect("a function state is open")
    }

    fn fs_mut(&mut self) -> &mut FuncState {
        self.fs.last_mut().expect("a function state is open")
    }

    fn open_func(&mut self) {
        self.fs.push(FuncState::new());
    }

    // =============================================================
    // from lparser.c
    // =============================================================

    fn checklimit(&self, v: i32, l: i32, msg: &str) -> R<()> {
        self.checklimit_at(v, l, msg, self.fs.len() - 1)
    }

    fn checklimit_at(&self, v: i32, l: i32, msg: &str, depth: usize) -> R<()> {
        if v > l {
            Err(self.errorlimit(l, msg, depth))
        } else {
            Ok(())
        }
    }

    fn errorlimit(&self, limit: i32, what: &str, depth: usize) -> CompileError {
        let linedefined = self.fs[depth].linedefined;
        let msg = if linedefined == 0 {
            format!("main function has more than {limit} {what}")
        } else {
            format!("function at line {linedefined} has more than {limit} {what}")
        };
        self.lx.lexerror(&msg, 0)
    }

    fn indexupvalue(&mut self, name: &Arc<[u16]>, v: &ExpDesc, depth: usize) -> R<i32> {
        for i in 0..self.fs[depth].num_upvalues {
            let fs = &self.fs[depth];
            if fs.upvalues_k[i as usize] == v.k && fs.upvalues_info[i as usize] == v.info {
                debug_assert!(*fs.upvalue_names[i as usize] == **name);
                return Ok(i);
            }
        }
        /* new one */
        self.checklimit_at(
            self.fs[depth].num_upvalues + 1,
            LUAI_MAXUPVALUES as i32,
            "upvalues",
            depth,
        )?;
        debug_assert!(v.k == VLOCAL || v.k == VUPVAL);
        let fs = &mut self.fs[depth];
        let n = fs.num_upvalues;
        fs.num_upvalues += 1;
        fs.upvalue_names.push(Arc::clone(name));
        fs.upvalues_k[n as usize] = v.k;
        fs.upvalues_info[n as usize] = v.info;
        Ok(n)
    }

    fn searchvar(fs: &FuncState, n: &[u16]) -> i32 {
        for i in (0..fs.nactvar).rev() {
            if fs.getlocvar(i) == n {
                return i;
            }
        }
        -1 /* not found */
    }

    fn markupval(&mut self, level: i32, depth: usize) {
        let fs = &mut self.fs[depth];
        let mut i = fs.bl.len();
        while i > 0 && fs.bl[i - 1].nactvar > level {
            i -= 1;
        }
        if i > 0 {
            fs.bl[i - 1].upval = true;
        }
    }

    /// `FuncState.singlevaraux`, walking the stack of function states from `depth` outwards.
    fn singlevaraux(&mut self, n: &Arc<[u16]>, var: &mut ExpDesc, base: bool, depth: usize) -> R<i32> {
        let v = Self::searchvar(&self.fs[depth], n);
        if v >= 0 {
            *var = ExpDesc::init(VLOCAL, v);
            if !base {
                self.markupval(v, depth); /* local will be used as an upval */
            }
            Ok(VLOCAL)
        } else {
            /* not found at current level; try upper one */
            if depth == 0 {
                /* no more levels? default is global variable */
                *var = ExpDesc::init(VGLOBAL, NO_REG);
                return Ok(VGLOBAL);
            }
            if self.singlevaraux(n, var, false, depth - 1)? == VGLOBAL {
                return Ok(VGLOBAL);
            }
            let info = self.indexupvalue(n, var, depth)?; /* else was LOCAL or UPVAL */
            var.info = info;
            var.k = VUPVAL; /* upvalue in this level */
            Ok(VUPVAL)
        }
    }

    fn enterblock(&mut self, isbreakable: bool) {
        let fs = self.fs_mut();
        let bl = BlockCnt {
            breaklist: NO_JUMP,
            isbreakable,
            nactvar: fs.nactvar,
            upval: false,
        };
        fs.bl.push(bl);
        debug_assert!(fs.freereg == fs.nactvar);
    }

    fn leaveblock(&mut self) -> R<()> {
        let bl = self.fs_mut().bl.pop().expect("a block is open");
        self.removevars(bl.nactvar);
        if bl.upval {
            self.code_abc(OP_CLOSE, bl.nactvar, 0, 0)?;
        }
        /* a block either controls scope or breaks (never both) */
        debug_assert!(!bl.isbreakable || !bl.upval);
        debug_assert!(bl.nactvar == self.fs().nactvar);
        let nactvar = self.fs().nactvar;
        self.fs_mut().freereg = nactvar; /* free registers */
        self.patchtohere(bl.breaklist)
    }

    fn closelistfield(&mut self, cc: &mut ConsControl) -> R<()> {
        if cc.v.k == VVOID {
            return Ok(()); /* there is no list item */
        }
        self.exp2nextreg(&mut cc.v)?;
        cc.v.k = VVOID;
        if cc.tostore == FIELDS_PER_FLUSH as i32 {
            self.setlist(cc.t_info, cc.na, cc.tostore)?; /* flush */
            cc.tostore = 0; /* no more items pending */
        }
        Ok(())
    }

    fn hasmultret(k: i32) -> bool {
        k == VCALL || k == VVARARG
    }

    fn lastlistfield(&mut self, cc: &mut ConsControl) -> R<()> {
        if cc.tostore == 0 {
            return Ok(());
        }
        if Self::hasmultret(cc.v.k) {
            self.setmultret(&mut cc.v)?;
            self.setlist(cc.t_info, cc.na, LUA_MULTRET)?;
            cc.na -= 1; /* do not count last expression (unknown number of elements) */
        } else {
            if cc.v.k != VVOID {
                self.exp2nextreg(&mut cc.v)?;
            }
            self.setlist(cc.t_info, cc.na, cc.tostore)?;
        }
        Ok(())
    }

    // =============================================================
    // from lcode.c
    // =============================================================

    fn code_nil(&mut self, from: i32, n: i32) -> R<()> {
        let (pc, lasttarget, nactvar) = {
            let fs = self.fs();
            (fs.pc(), fs.lasttarget, fs.nactvar)
        };
        if pc > lasttarget {
            /* no jumps to current position? */
            if pc == 0 {
                /* function start? */
                if from >= nactvar {
                    return Ok(()); /* positions are already clean */
                }
            } else {
                let previous = self.fs().code[(pc - 1) as usize];
                if get_opcode(previous) == OP_LOADNIL {
                    let pfrom = getarg_a(previous);
                    let pto = getarg_b(previous);
                    if pfrom <= from && from <= pto + 1 {
                        /* can connect both? */
                        if from + n - 1 > pto {
                            setarg_b(&mut self.fs_mut().code[(pc - 1) as usize], from + n - 1);
                        }
                        return Ok(());
                    }
                }
            }
        }
        /* else no optimization */
        self.code_abc(OP_LOADNIL, from, from + n - 1, 0)?;
        Ok(())
    }

    fn jump(&mut self) -> R<i32> {
        let jpc = self.fs().jpc; /* save list of jumps to here */
        self.fs_mut().jpc = NO_JUMP;
        let j = self.code_asbx(OP_JMP, 0, NO_JUMP)?;
        self.concat(j, jpc) /* keep them on hold */
    }

    fn ret(&mut self, first: i32, nret: i32) -> R<()> {
        self.code_abc(OP_RETURN, first, nret + 1, 0)?;
        Ok(())
    }

    fn condjump(&mut self, op: u32, a: i32, b: i32, c: i32) -> R<i32> {
        self.code_abc(op, a, b, c)?;
        self.jump()
    }

    fn fixjump(&mut self, pc: i32, dest: i32) -> R<()> {
        let offset = dest - (pc + 1);
        debug_assert!(dest != NO_JUMP);
        if offset.unsigned_abs() > MAXARG_SBX as u32 {
            return Err(self.lx.syntaxerror("control structure too long"));
        }
        setarg_sbx(&mut self.fs_mut().code[pc as usize], offset);
        Ok(())
    }

    /// Returns the current `pc` and marks it as a jump target, so that instructions in different basic blocks are
    /// not folded together.
    fn getlabel(&mut self) -> i32 {
        let fs = self.fs_mut();
        fs.lasttarget = fs.pc();
        fs.pc()
    }

    fn getjump(&self, pc: i32) -> i32 {
        let offset = getarg_sbx(self.fs().code[pc as usize]);
        if offset == NO_JUMP {
            NO_JUMP /* end of list */
        } else {
            (pc + 1) + offset /* turn offset into absolute position */
        }
    }

    /// The index of the instruction a jump at `pc` tests, which is the jump itself when nothing precedes it.
    fn getjumpcontrol(&self, pc: i32) -> i32 {
        if pc >= 1 && test_t_mode(get_opcode(self.fs().code[(pc - 1) as usize])) {
            pc - 1
        } else {
            pc
        }
    }

    /// Whether the list has any jump that does not produce a value (or produces an inverted value).
    fn need_value(&self, mut list: i32) -> bool {
        while list != NO_JUMP {
            let i = self.fs().code[self.getjumpcontrol(list) as usize];
            if get_opcode(i) != OP_TESTSET {
                return true;
            }
            list = self.getjump(list);
        }
        false /* not found */
    }

    fn patchtestreg(&mut self, node: i32, reg: i32) -> bool {
        let idx = self.getjumpcontrol(node) as usize;
        if get_opcode(self.fs().code[idx]) != OP_TESTSET {
            /* cannot patch other instructions */
            return false;
        }
        let i = self.fs().code[idx];
        if reg != NO_REG && reg != getarg_b(i) {
            setarg_a(&mut self.fs_mut().code[idx], reg);
        } else {
            /* no register to put value or register already has the value */
            self.fs_mut().code[idx] = create_abc(OP_TEST, getarg_b(i), 0, getarg_c(i));
        }
        true
    }

    fn removevalues(&mut self, mut list: i32) {
        while list != NO_JUMP {
            self.patchtestreg(list, NO_REG);
            list = self.getjump(list);
        }
    }

    fn patchlistaux(&mut self, mut list: i32, vtarget: i32, reg: i32, dtarget: i32) -> R<()> {
        while list != NO_JUMP {
            let next = self.getjump(list);
            if self.patchtestreg(list, reg) {
                self.fixjump(list, vtarget)?;
            } else {
                self.fixjump(list, dtarget)?; /* jump to default target */
            }
            list = next;
        }
        Ok(())
    }

    fn dischargejpc(&mut self) -> R<()> {
        let (jpc, pc) = (self.fs().jpc, self.fs().pc());
        self.patchlistaux(jpc, pc, NO_REG, pc)?;
        self.fs_mut().jpc = NO_JUMP;
        Ok(())
    }

    fn patchlist(&mut self, list: i32, target: i32) -> R<()> {
        if target == self.fs().pc() {
            self.patchtohere(list)
        } else {
            debug_assert!(target < self.fs().pc());
            self.patchlistaux(list, target, NO_REG, target)
        }
    }

    fn patchtohere(&mut self, list: i32) -> R<()> {
        self.getlabel();
        let jpc = self.fs().jpc;
        let joined = self.concat(jpc, list)?;
        self.fs_mut().jpc = joined;
        Ok(())
    }

    fn concat(&mut self, l1: i32, l2: i32) -> R<i32> {
        if l2 == NO_JUMP {
            return Ok(l1);
        }
        if l1 == NO_JUMP {
            return Ok(l2);
        }
        let mut list = l1;
        loop {
            let next = self.getjump(list);
            if next == NO_JUMP {
                break;
            }
            list = next; /* find last element */
        }
        self.fixjump(list, l2)?;
        Ok(l1)
    }

    fn checkstack(&mut self, n: i32) -> R<()> {
        let newstack = self.fs().freereg + n;
        if newstack > self.fs().max_stack_size {
            if newstack >= MAXSTACK {
                return Err(self.lx.syntaxerror("function or expression too complex"));
            }
            self.fs_mut().max_stack_size = newstack;
        }
        Ok(())
    }

    fn reserveregs(&mut self, n: i32) -> R<()> {
        self.checkstack(n)?;
        self.fs_mut().freereg += n;
        Ok(())
    }

    /// `FuncState.freereg(int reg)`, which gives a register back.
    fn free_register(&mut self, reg: i32) {
        if !isk(reg) && reg >= self.fs().nactvar {
            self.fs_mut().freereg -= 1;
            debug_assert!(reg == self.fs().freereg);
        }
    }

    fn freeexp(&mut self, e: &ExpDesc) {
        if e.k == VNONRELOC {
            self.free_register(e.info);
        }
    }

    fn addk(&mut self, key: ConstKey, value: Constant) -> i32 {
        let fs = self.fs_mut();
        if let Some(&idx) = fs.htable.get(&key) {
            return idx;
        }
        let idx = fs.constants.len() as i32;
        fs.htable.insert(key, idx);
        fs.constants.push(value);
        idx
    }

    fn string_k(&mut self, s: &Arc<[u16]>) -> i32 {
        self.addk(ConstKey::Str(Arc::clone(s)), Constant::String(Arc::clone(s)))
    }

    fn number_k(&mut self, r: f64) -> i32 {
        self.addk(ConstKey::Num(double_to_long_bits(r)), Constant::Number(r))
    }

    fn bool_k(&mut self, b: bool) -> i32 {
        self.addk(ConstKey::Bool(b), Constant::Bool(b))
    }

    fn nil_k(&mut self) -> i32 {
        self.addk(ConstKey::Nil, Constant::Nil)
    }

    fn setreturns(&mut self, e: &mut ExpDesc, nresults: i32) -> R<()> {
        if e.k == VCALL {
            /* expression is an open function call? */
            setarg_c(&mut self.fs_mut().code[e.info as usize], nresults + 1);
        } else if e.k == VVARARG {
            let freereg = self.fs().freereg;
            {
                let code = &mut self.fs_mut().code[e.info as usize];
                setarg_b(code, nresults + 1);
                setarg_a(code, freereg);
            }
            self.reserveregs(1)?;
        }
        Ok(())
    }

    fn setmultret(&mut self, e: &mut ExpDesc) -> R<()> {
        self.setreturns(e, LUA_MULTRET)
    }

    fn setoneret(&mut self, e: &mut ExpDesc) {
        if e.k == VCALL {
            /* expression is an open function call? */
            e.k = VNONRELOC;
            e.info = getarg_a(self.fs().code[e.info as usize]);
        } else if e.k == VVARARG {
            setarg_b(&mut self.fs_mut().code[e.info as usize], 2);
            e.k = VRELOCABLE; /* can relocate its simple result */
        }
    }

    fn dischargevars(&mut self, e: &mut ExpDesc) -> R<()> {
        match e.k {
            VLOCAL => e.k = VNONRELOC,
            VUPVAL => {
                e.info = self.code_abc(OP_GETUPVAL, 0, e.info, 0)?;
                e.k = VRELOCABLE;
            }
            VGLOBAL => {
                e.info = self.code_abx(OP_GETGLOBAL, 0, e.info)?;
                e.k = VRELOCABLE;
            }
            VINDEXED => {
                self.free_register(e.aux);
                self.free_register(e.info);
                e.info = self.code_abc(OP_GETTABLE, 0, e.info, e.aux)?;
                e.k = VRELOCABLE;
            }
            VVARARG | VCALL => self.setoneret(e),
            _ => {} /* there is one value available (somewhere) */
        }
        Ok(())
    }

    fn code_label(&mut self, a: i32, b: i32, jump: i32) -> R<i32> {
        self.getlabel(); /* those instructions may be jump targets */
        self.code_abc(OP_LOADBOOL, a, b, jump)
    }

    fn discharge2reg(&mut self, e: &mut ExpDesc, reg: i32) -> R<()> {
        self.dischargevars(e)?;
        match e.k {
            VNIL => self.code_nil(reg, 1)?,
            VFALSE | VTRUE => {
                self.code_abc(OP_LOADBOOL, reg, i32::from(e.k == VTRUE), 0)?;
            }
            VK => {
                self.code_abx(OP_LOADK, reg, e.info)?;
            }
            VKNUM => {
                let k = self.number_k(e.nval());
                self.code_abx(OP_LOADK, reg, k)?;
            }
            VRELOCABLE => {
                setarg_a(&mut self.fs_mut().code[e.info as usize], reg);
            }
            VNONRELOC => {
                if reg != e.info {
                    self.code_abc(OP_MOVE, reg, e.info, 0)?;
                }
            }
            _ => {
                debug_assert!(e.k == VVOID || e.k == VJMP);
                return Ok(()); /* nothing to do... */
            }
        }
        e.info = reg;
        e.k = VNONRELOC;
        Ok(())
    }

    fn discharge2anyreg(&mut self, e: &mut ExpDesc) -> R<()> {
        if e.k != VNONRELOC {
            self.reserveregs(1)?;
            let reg = self.fs().freereg - 1;
            self.discharge2reg(e, reg)?;
        }
        Ok(())
    }

    fn exp2reg(&mut self, e: &mut ExpDesc, reg: i32) -> R<()> {
        self.discharge2reg(e, reg)?;
        if e.k == VJMP {
            e.t = self.concat(e.t, e.info)?; /* put this jump in 't' list */
        }
        if e.hasjumps() {
            let mut p_f = NO_JUMP; /* position of an eventual LOAD false */
            let mut p_t = NO_JUMP; /* position of an eventual LOAD true */
            if self.need_value(e.t) || self.need_value(e.f) {
                let fj = if e.k == VJMP { NO_JUMP } else { self.jump()? };
                p_f = self.code_label(reg, 0, 1)?;
                p_t = self.code_label(reg, 1, 0)?;
                self.patchtohere(fj)?;
            }
            let final_ = self.getlabel(); /* position after whole expression */
            self.patchlistaux(e.f, final_, reg, p_f)?;
            self.patchlistaux(e.t, final_, reg, p_t)?;
        }
        e.f = NO_JUMP;
        e.t = NO_JUMP;
        e.info = reg;
        e.k = VNONRELOC;
        Ok(())
    }

    fn exp2nextreg(&mut self, e: &mut ExpDesc) -> R<()> {
        self.dischargevars(e)?;
        self.freeexp(e);
        self.reserveregs(1)?;
        let reg = self.fs().freereg - 1;
        self.exp2reg(e, reg)
    }

    fn exp2anyreg(&mut self, e: &mut ExpDesc) -> R<i32> {
        self.dischargevars(e)?;
        if e.k == VNONRELOC {
            if !e.hasjumps() {
                return Ok(e.info); /* exp is already in a register */
            }
            if e.info >= self.fs().nactvar {
                /* reg. is not a local? */
                let info = e.info;
                self.exp2reg(e, info)?; /* put value on it */
                return Ok(e.info);
            }
        }
        self.exp2nextreg(e)?; /* default */
        Ok(e.info)
    }

    fn exp2val(&mut self, e: &mut ExpDesc) -> R<()> {
        if e.hasjumps() {
            self.exp2anyreg(e)?;
            Ok(())
        } else {
            self.dischargevars(e)
        }
    }

    fn exp2rk(&mut self, e: &mut ExpDesc) -> R<i32> {
        self.exp2val(e)?;
        match e.k {
            VKNUM | VTRUE | VFALSE | VNIL => {
                if self.fs().constants.len() as i32 <= MAXINDEXRK as i32 {
                    /* constant fit in RK operand? */
                    e.info = match e.k {
                        VNIL => self.nil_k(),
                        VKNUM => {
                            let n = e.nval();
                            self.number_k(n)
                        }
                        _ => self.bool_k(e.k == VTRUE),
                    };
                    e.k = VK;
                    return Ok(rkask(e.info));
                }
            }
            /* constant fit in argC? */
            VK if e.info <= MAXINDEXRK as i32 => return Ok(rkask(e.info)),
            _ => {}
        }
        /* not a constant in the right range: put it in a register */
        self.exp2anyreg(e)
    }

    fn storevar(&mut self, var: &ExpDesc, ex: &mut ExpDesc) -> R<()> {
        match var.k {
            VLOCAL => {
                self.freeexp(ex);
                return self.exp2reg(ex, var.info);
            }
            VUPVAL => {
                let e = self.exp2anyreg(ex)?;
                self.code_abc(OP_SETUPVAL, e, var.info, 0)?;
            }
            VGLOBAL => {
                let e = self.exp2anyreg(ex)?;
                self.code_abx(OP_SETGLOBAL, e, var.info)?;
            }
            VINDEXED => {
                let e = self.exp2rk(ex)?;
                self.code_abc(OP_SETTABLE, var.info, var.aux, e)?;
            }
            _ => debug_assert!(false, "invalid var kind to store"),
        }
        self.freeexp(ex);
        Ok(())
    }

    fn code_self(&mut self, e: &mut ExpDesc, key: &mut ExpDesc) -> R<()> {
        self.exp2anyreg(e)?;
        self.freeexp(e);
        let func = self.fs().freereg;
        self.reserveregs(2)?;
        let rk = self.exp2rk(key)?;
        self.code_abc(OP_SELF, func, e.info, rk)?;
        self.freeexp(key);
        e.info = func;
        e.k = VNONRELOC;
        Ok(())
    }

    fn invertjump(&mut self, e: &ExpDesc) {
        let idx = self.getjumpcontrol(e.info) as usize;
        let i = self.fs().code[idx];
        debug_assert!(test_t_mode(get_opcode(i)) && get_opcode(i) != OP_TESTSET && get_opcode(i) != OP_TEST);
        let nota = i32::from(getarg_a(i) == 0);
        setarg_a(&mut self.fs_mut().code[idx], nota);
    }

    fn jumponcond(&mut self, e: &mut ExpDesc, cond: i32) -> R<i32> {
        if e.k == VRELOCABLE {
            let ie = self.fs().code[e.info as usize];
            if get_opcode(ie) == OP_NOT {
                self.fs_mut().code.pop(); /* remove previous OP_NOT */
                self.fs_mut().lines.pop();
                return self.condjump(OP_TEST, getarg_b(ie), 0, i32::from(cond == 0));
            }
            /* else go through */
        }
        self.discharge2anyreg(e)?;
        self.freeexp(e);
        self.condjump(OP_TESTSET, NO_REG, e.info, cond)
    }

    fn goiftrue(&mut self, e: &mut ExpDesc) -> R<()> {
        self.dischargevars(e)?;
        let pc = match e.k {
            VK | VKNUM | VTRUE => NO_JUMP, /* always true; do nothing */
            VFALSE => self.jump()?,        /* always jump */
            VJMP => {
                self.invertjump(e);
                e.info
            }
            _ => self.jumponcond(e, 0)?,
        };
        e.f = self.concat(e.f, pc)?; /* insert last jump in 'f' list */
        self.patchtohere(e.t)?;
        e.t = NO_JUMP;
        Ok(())
    }

    fn goiffalse(&mut self, e: &mut ExpDesc) -> R<()> {
        self.dischargevars(e)?;
        let pc = match e.k {
            VNIL | VFALSE => NO_JUMP, /* always false; do nothing */
            VTRUE => self.jump()?,    /* always jump */
            VJMP => e.info,
            _ => self.jumponcond(e, 1)?,
        };
        e.t = self.concat(e.t, pc)?; /* insert last jump in 't' list */
        self.patchtohere(e.f)?;
        e.f = NO_JUMP;
        Ok(())
    }

    fn codenot(&mut self, e: &mut ExpDesc) -> R<()> {
        self.dischargevars(e)?;
        match e.k {
            VNIL | VFALSE => e.k = VTRUE,
            VK | VKNUM | VTRUE => e.k = VFALSE,
            VJMP => self.invertjump(e),
            VRELOCABLE | VNONRELOC => {
                self.discharge2anyreg(e)?;
                self.freeexp(e);
                e.info = self.code_abc(OP_NOT, 0, e.info, 0)?;
                e.k = VRELOCABLE;
            }
            _ => debug_assert!(false, "cannot happen"),
        }
        /* interchange true and false lists */
        std::mem::swap(&mut e.f, &mut e.t);
        self.removevalues(e.f);
        self.removevalues(e.t);
        Ok(())
    }

    fn indexed(&mut self, t: &mut ExpDesc, k: &mut ExpDesc) -> R<()> {
        t.aux = self.exp2rk(k)?;
        t.k = VINDEXED;
        Ok(())
    }

    /// `constfolding`. Kahlua folds with Java's arithmetic: `%` is a truncated remainder, `^` is never folded,
    /// and a result that is not finite is left to run time.
    fn constfolding(op: u32, e1: &mut ExpDesc, e2: &ExpDesc) -> bool {
        if !e1.isnumeral() || !e2.isnumeral() {
            return false;
        }
        let v1 = e1.nval();
        let v2 = e2.nval();
        let r = match op {
            OP_ADD => v1 + v2,
            OP_SUB => v1 - v2,
            OP_MUL => v1 * v2,
            OP_DIV => v1 / v2,
            OP_MOD => v1 % v2,
            OP_POW => return false,
            OP_UNM => -v1,
            OP_LEN => return false, /* no constant folding for 'len' */
            _ => {
                debug_assert!(false);
                return false;
            }
        };
        if r.is_nan() || r.is_infinite() {
            return false; /* do not attempt to produce NaN */
        }
        e1.set_nval(r);
        true
    }

    fn codearith(&mut self, op: u32, e1: &mut ExpDesc, e2: &mut ExpDesc) -> R<()> {
        if Self::constfolding(op, e1, e2) {
            return Ok(());
        }
        let o2 = if op != OP_UNM && op != OP_LEN {
            self.exp2rk(e2)?
        } else {
            0
        };
        let o1 = self.exp2rk(e1)?;
        if o1 > o2 {
            self.freeexp(e1);
            self.freeexp(e2);
        } else {
            self.freeexp(e2);
            self.freeexp(e1);
        }
        e1.info = self.code_abc(op, 0, o1, o2)?;
        e1.k = VRELOCABLE;
        Ok(())
    }

    fn codecomp(&mut self, op: u32, cond: i32, e1: &mut ExpDesc, e2: &mut ExpDesc) -> R<()> {
        let mut o1 = self.exp2rk(e1)?;
        let mut o2 = self.exp2rk(e2)?;
        self.freeexp(e2);
        self.freeexp(e1);
        let mut cond = cond;
        if cond == 0 && op != OP_EQ {
            /* exchange args to replace by '<' or '<=' */
            std::mem::swap(&mut o1, &mut o2);
            cond = 1;
        }
        e1.info = self.condjump(op, cond, o1, o2)?;
        e1.k = VJMP;
        Ok(())
    }

    fn prefix(&mut self, op: i32, e: &mut ExpDesc) -> R<()> {
        let mut e2 = ExpDesc::init(VKNUM, 0);
        match op {
            OPR_MINUS => {
                if e.k == VK {
                    self.exp2anyreg(e)?; /* cannot operate on non-numeric constants */
                }
                self.codearith(OP_UNM, e, &mut e2)?;
            }
            OPR_NOT => self.codenot(e)?,
            OPR_LEN => {
                self.exp2anyreg(e)?; /* cannot operate on constants */
                self.codearith(OP_LEN, e, &mut e2)?;
            }
            _ => debug_assert!(false),
        }
        Ok(())
    }

    fn infix(&mut self, op: i32, v: &mut ExpDesc) -> R<()> {
        match op {
            OPR_AND => self.goiftrue(v)?,
            OPR_OR => self.goiffalse(v)?,
            OPR_CONCAT => self.exp2nextreg(v)?, /* operand must be on the 'stack' */
            OPR_ADD | OPR_SUB | OPR_MUL | OPR_DIV | OPR_MOD | OPR_POW => {
                if !v.isnumeral() {
                    self.exp2rk(v)?;
                }
            }
            _ => {
                self.exp2rk(v)?;
            }
        }
        Ok(())
    }

    fn posfix(&mut self, op: i32, e1: &mut ExpDesc, e2: &mut ExpDesc) -> R<()> {
        match op {
            OPR_AND => {
                debug_assert!(e1.t == NO_JUMP); /* list must be closed */
                self.dischargevars(e2)?;
                e2.f = self.concat(e2.f, e1.f)?;
                *e1 = *e2;
            }
            OPR_OR => {
                debug_assert!(e1.f == NO_JUMP); /* list must be closed */
                self.dischargevars(e2)?;
                e2.t = self.concat(e2.t, e1.t)?;
                *e1 = *e2;
            }
            OPR_CONCAT => {
                self.exp2val(e2)?;
                let folds = e2.k == VRELOCABLE && get_opcode(self.fs().code[e2.info as usize]) == OP_CONCAT;
                if folds {
                    debug_assert!(e1.info == getarg_b(self.fs().code[e2.info as usize]) - 1);
                    self.freeexp(e1);
                    let info = e1.info;
                    setarg_b(&mut self.fs_mut().code[e2.info as usize], info);
                    e1.k = VRELOCABLE;
                    e1.info = e2.info;
                } else {
                    self.exp2nextreg(e2)?; /* operand must be on the 'stack' */
                    self.codearith(OP_CONCAT, e1, e2)?;
                }
            }
            OPR_ADD => self.codearith(OP_ADD, e1, e2)?,
            OPR_SUB => self.codearith(OP_SUB, e1, e2)?,
            OPR_MUL => self.codearith(OP_MUL, e1, e2)?,
            OPR_DIV => self.codearith(OP_DIV, e1, e2)?,
            OPR_MOD => self.codearith(OP_MOD, e1, e2)?,
            OPR_POW => self.codearith(OP_POW, e1, e2)?,
            OPR_EQ => self.codecomp(OP_EQ, 1, e1, e2)?,
            OPR_NE => self.codecomp(OP_EQ, 0, e1, e2)?,
            OPR_LT => self.codecomp(OP_LT, 1, e1, e2)?,
            OPR_LE => self.codecomp(OP_LE, 1, e1, e2)?,
            OPR_GT => self.codecomp(OP_LT, 0, e1, e2)?,
            OPR_GE => self.codecomp(OP_LE, 0, e1, e2)?,
            _ => debug_assert!(false),
        }
        Ok(())
    }

    fn fixline(&mut self, line: u32) {
        let pc = self.fs().pc();
        self.fs_mut().lines[(pc - 1) as usize] = line;
    }

    fn code(&mut self, instruction: u32, line: u32) -> R<i32> {
        self.dischargejpc()?; /* 'pc' will change */
        let fs = self.fs_mut();
        let pc = fs.pc();
        fs.code.push(instruction);
        fs.lines.push(line); /* save corresponding line information */
        Ok(pc)
    }

    fn code_abc(&mut self, o: u32, a: i32, b: i32, c: i32) -> R<i32> {
        debug_assert!(get_op_mode(o) == IABC);
        debug_assert!(get_b_mode(o) != OPARG_N || b == 0);
        debug_assert!(get_c_mode(o) != OPARG_N || c == 0);
        let line = self.lx.lastline;
        self.code(create_abc(o, a, b, c), line)
    }

    fn code_abx(&mut self, o: u32, a: i32, bc: i32) -> R<i32> {
        debug_assert!(get_op_mode(o) == IABX || get_op_mode(o) == IASBX);
        debug_assert!(get_c_mode(o) == OPARG_N);
        let line = self.lx.lastline;
        self.code(create_abx(o, a, bc), line)
    }

    fn code_asbx(&mut self, o: u32, a: i32, sbx: i32) -> R<i32> {
        self.code_abx(o, a, sbx + MAXARG_SBX)
    }

    fn setlist(&mut self, base: i32, nelems: i32, tostore: i32) -> R<()> {
        let c = (nelems - 1) / FIELDS_PER_FLUSH as i32 + 1;
        let b = if tostore == LUA_MULTRET { 0 } else { tostore };
        debug_assert!(tostore != 0);
        if c <= MAXARG_C as i32 {
            self.code_abc(OP_SETLIST, base, b, c)?;
        } else {
            self.code_abc(OP_SETLIST, base, b, 0)?;
            let line = self.lx.lastline;
            self.code(c as u32, line)?;
        }
        self.fs_mut().freereg = base + 1; /* free registers with list values */
        Ok(())
    }

    // =============================================================
    // from lparser.c: names, scopes and the function stack
    // =============================================================

    fn error_expected(&self, token: i32) -> CompileError {
        self.lx.error_expected(token)
    }

    fn testnext(&mut self, c: i32) -> R<bool> {
        if self.lx.t.token == c {
            self.lx.next()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn check(&self, c: i32) -> R<()> {
        if self.lx.t.token != c {
            Err(self.error_expected(c))
        } else {
            Ok(())
        }
    }

    fn checknext(&mut self, c: i32) -> R<()> {
        self.check(c)?;
        self.lx.next()
    }

    fn check_condition(&self, c: bool, msg: &str) -> R<()> {
        if c { Ok(()) } else { Err(self.lx.syntaxerror(msg)) }
    }

    fn check_match(&mut self, what: i32, who: i32, where_: u32) -> R<()> {
        if !self.testnext(what)? {
            return Err(self.lx.error_match(what, who, where_));
        }
        Ok(())
    }

    fn str_checkname(&mut self) -> R<Arc<[u16]>> {
        self.check(lex::TK_NAME)?;
        let ts = self.lx.t.ts.clone().expect("a name carries its text");
        self.lx.next()?;
        Ok(ts)
    }

    fn codestring(&mut self, e: &mut ExpDesc, s: &Arc<[u16]>) {
        let k = self.string_k(s);
        *e = ExpDesc::init(VK, k);
    }

    fn checkname(&mut self, e: &mut ExpDesc) -> R<()> {
        let name = self.str_checkname()?;
        self.codestring(e, &name);
        Ok(())
    }

    fn registerlocalvar(&mut self, varname: Arc<[u16]>) -> i32 {
        let fs = self.fs_mut();
        fs.locvars.push(LocalVar {
            name: varname,
            start_pc: 0,
            end_pc: 0,
        });
        (fs.locvars.len() - 1) as i32
    }

    fn new_localvar(&mut self, name: Arc<[u16]>, n: i32) -> R<()> {
        self.checklimit(self.fs().nactvar + n + 1, LUAI_MAXVARS as i32, "local variables")?;
        let idx = self.registerlocalvar(name);
        let fs = self.fs_mut();
        fs.actvar[(fs.nactvar + n) as usize] = idx as u16;
        Ok(())
    }

    fn new_localvarliteral(&mut self, v: &str, n: i32) -> R<()> {
        let units: Arc<[u16]> = v.encode_utf16().collect();
        self.new_localvar(units, n)
    }

    /// `adjustlocalvars`, with Lua 5.1's `startpc` bookkeeping that Kahlua's fork dropped.
    fn adjustlocalvars(&mut self, nvars: i32) {
        let fs = self.fs_mut();
        fs.nactvar += nvars;
        let pc = fs.pc() as u32;
        for n in (1..=nvars).rev() {
            let slot = usize::from(fs.actvar[(fs.nactvar - n) as usize]);
            fs.locvars[slot].start_pc = pc;
        }
    }

    /// `removevars`, with Lua 5.1's `endpc` bookkeeping.
    fn removevars(&mut self, tolevel: i32) {
        let fs = self.fs_mut();
        let pc = fs.pc() as u32;
        while fs.nactvar > tolevel {
            fs.nactvar -= 1;
            let slot = usize::from(fs.actvar[fs.nactvar as usize]);
            fs.locvars[slot].end_pc = pc;
        }
    }

    fn singlevar(&mut self, var: &mut ExpDesc) -> R<()> {
        let varname = self.str_checkname()?;
        let depth = self.fs.len() - 1;
        if self.singlevaraux(&varname, var, true, depth)? == VGLOBAL {
            var.info = self.string_k(&varname); /* info points to global name */
        }
        Ok(())
    }

    fn adjust_assign(&mut self, nvars: i32, nexps: i32, e: &mut ExpDesc) -> R<()> {
        let mut extra = nvars - nexps;
        if Self::hasmultret(e.k) {
            /* includes call itself */
            extra += 1;
            if extra < 0 {
                extra = 0;
            }
            /* last exp. provides the difference */
            self.setreturns(e, extra)?;
            if extra > 1 {
                self.reserveregs(extra - 1)?;
            }
        } else {
            /* close last expression */
            if e.k != VVOID {
                self.exp2nextreg(e)?;
            }
            if extra > 0 {
                let reg = self.fs().freereg;
                self.reserveregs(extra)?;
                self.code_nil(reg, extra)?;
            }
        }
        Ok(())
    }

    fn enterlevel(&mut self) -> R<()> {
        self.ncalls += 1;
        if self.ncalls > LUAI_MAXCCALLS {
            return Err(self.lx.lexerror("chunk has too many syntax levels", 0));
        }
        Ok(())
    }

    fn leavelevel(&mut self) {
        self.ncalls -= 1;
    }

    fn pushclosure(&mut self, proto: Proto, upvalues: &[(i32, i32)], v: &mut ExpDesc) -> R<()> {
        self.fs_mut().protos.push(Arc::new(proto));
        let np = self.fs().protos.len() as i32;
        let pc = self.code_abx(OP_CLOSURE, 0, np - 1)?;
        *v = ExpDesc::init(VRELOCABLE, pc);
        for &(kind, info) in upvalues {
            let o = if kind == VLOCAL { OP_MOVE } else { OP_GETUPVAL };
            self.code_abc(o, 0, info, 0)?;
        }
        Ok(())
    }

    /// `close_func`: finish the innermost function and hand back its prototype with the upvalues `pushclosure`
    /// needs. The prototype keeps the line range, local variables and upvalue names that a Lua 5.1 chunk carries;
    /// Kahlua's `Prototype` drops all of them.
    fn close_func(&mut self) -> R<(Proto, Vec<(i32, i32)>)> {
        self.removevars(0);
        self.ret(0, 0)?; /* final return */
        let fs = self.fs.pop().expect("a function state is open");
        debug_assert!(fs.bl.is_empty());
        let upvalues = (0..fs.num_upvalues as usize)
            .map(|i| (fs.upvalues_k[i], fs.upvalues_info[i]))
            .collect();
        let proto = Proto {
            source: Arc::clone(&self.name),
            name: fs.name,
            line_defined: fs.linedefined,
            last_line_defined: fs.lastlinedefined,
            num_upvalues: fs.num_upvalues as u8,
            num_params: fs.num_params as u8,
            is_vararg: fs.is_vararg != 0,
            max_stack_size: fs.max_stack_size as u8,
            code: fs.code,
            constants: fs.constants,
            protos: fs.protos,
            lines: fs.lines,
            local_vars: fs.locvars,
            upvalue_names: fs.upvalue_names,
        };
        Ok((proto, upvalues))
    }

    // =============================================================
    // GRAMMAR RULES
    // =============================================================

    fn field(&mut self, v: &mut ExpDesc) -> R<()> {
        /* field -> ['.' | ':'] NAME */
        let mut key = ExpDesc::default();
        self.exp2anyreg(v)?;
        self.lx.next()?; /* skip the dot or colon */
        self.checkname(&mut key)?;
        self.indexed(v, &mut key)
    }

    fn yindex(&mut self, v: &mut ExpDesc) -> R<()> {
        /* index -> '[' expr ']' */
        self.lx.next()?; /* skip the '[' */
        self.expr(v)?;
        self.exp2val(v)?;
        self.checknext(']' as i32)
    }

    /* Rules for Constructors */

    fn recfield(&mut self, cc: &mut ConsControl) -> R<()> {
        /* recfield -> (NAME | '['exp1']') = exp1 */
        let reg = self.fs().freereg;
        let mut key = ExpDesc::default();
        let mut val = ExpDesc::default();
        if self.lx.t.token == lex::TK_NAME {
            self.checklimit(cc.nh, MAX_INT, "items in a constructor")?;
            self.checkname(&mut key)?;
        } else {
            /* this.t.token == '[' */
            self.yindex(&mut key)?;
        }
        cc.nh += 1;
        self.checknext('=' as i32)?;
        let rkkey = self.exp2rk(&mut key)?;
        self.expr(&mut val)?;
        let rkval = self.exp2rk(&mut val)?;
        self.code_abc(OP_SETTABLE, cc.t_info, rkkey, rkval)?;
        self.fs_mut().freereg = reg; /* free registers */
        Ok(())
    }

    fn listfield(&mut self, cc: &mut ConsControl) -> R<()> {
        let mut v = cc.v;
        self.expr(&mut v)?;
        cc.v = v;
        self.checklimit(cc.na, MAX_INT, "items in a constructor")?;
        cc.na += 1;
        cc.tostore += 1;
        Ok(())
    }

    fn constructor(&mut self, t: &mut ExpDesc) -> R<()> {
        let line = self.lx.linenumber;
        let pc = self.code_abc(OP_NEWTABLE, 0, 0, 0)?;
        *t = ExpDesc::init(VRELOCABLE, pc);
        let mut cc = ConsControl {
            v: ExpDesc::init(VVOID, 0), /* no value (yet) */
            t_info: 0,
            nh: 0,
            na: 0,
            tostore: 0,
        };
        self.exp2nextreg(t)?; /* fix it at stack top (for gc) */
        cc.t_info = t.info;
        self.checknext('{' as i32)?;
        loop {
            debug_assert!(cc.v.k == VVOID || cc.tostore > 0);
            if self.lx.t.token == '}' as i32 {
                break;
            }
            self.closelistfield(&mut cc)?;
            match self.lx.t.token {
                lex::TK_NAME => {
                    /* may be listfields or recfields */
                    self.lx.lookahead()?;
                    if self.lx.lookahead.token != '=' as i32 {
                        /* expression? */
                        self.listfield(&mut cc)?;
                    } else {
                        self.recfield(&mut cc)?;
                    }
                }
                t if t == '[' as i32 => {
                    /* constructor_item -> recfield */
                    self.recfield(&mut cc)?;
                }
                _ => {
                    /* constructor_part -> listfield */
                    self.listfield(&mut cc)?;
                }
            }
            if !(self.testnext(',' as i32)? || self.testnext(';' as i32)?) {
                break;
            }
        }
        self.check_match('}' as i32, '{' as i32, line)?;
        self.lastlistfield(&mut cc)?;
        let i = &mut self.fs_mut().code[pc as usize];
        setarg_b(i, int2fb(cc.na)); /* set initial array size */
        setarg_c(i, int2fb(cc.nh)); /* set initial table size */
        Ok(())
    }

    fn parlist(&mut self) -> R<()> {
        /* parlist -> [ param { ',' param } ] */
        let mut nparams = 0;
        self.fs_mut().is_vararg = 0;
        if self.lx.t.token != ')' as i32 {
            /* is 'parlist' not empty? */
            loop {
                match self.lx.t.token {
                    lex::TK_NAME => {
                        /* param -> NAME */
                        let name = self.str_checkname()?;
                        self.new_localvar(name, nparams)?;
                        nparams += 1;
                    }
                    lex::TK_DOTS => {
                        /* param -> '...' */
                        self.lx.next()?;
                        self.fs_mut().is_vararg |= VARARG_ISVARARG;
                    }
                    _ => {
                        return Err(self
                            .lx
                            .syntaxerror(&format!("<name> or {} expected", lex::lua_qs("..."))));
                    }
                }
                if !(self.fs().is_vararg == 0 && self.testnext(',' as i32)?) {
                    break;
                }
            }
        }
        self.adjustlocalvars(nparams);
        let fs = self.fs_mut();
        fs.num_params = fs.nactvar - (fs.is_vararg & VARARG_HASARG);
        let nactvar = fs.nactvar;
        self.reserveregs(nactvar) /* reserve register for parameters */
    }

    fn body(&mut self, e: &mut ExpDesc, needself: bool, line: u32) -> R<()> {
        /* body -> '(' parlist ')' chunk END */
        // The game's LexState.body passes Token.ts to FuncState before consuming '('.
        // Names and strings replace that slot. Punctuation and keywords leave it alone.
        let name = self.token_function_names.then(|| self.lx.t.ts.clone());
        self.open_func();
        self.fs_mut().name = name;
        self.fs_mut().linedefined = line;
        self.checknext('(' as i32)?;
        if needself {
            self.new_localvarliteral("self", 0)?;
            self.adjustlocalvars(1);
        }
        self.parlist()?;
        self.checknext(')' as i32)?;
        self.chunk()?;
        self.fs_mut().lastlinedefined = self.lx.linenumber;
        self.check_match(lex::TK_END, lex::TK_FUNCTION, line)?;
        let (proto, upvalues) = self.close_func()?;
        self.pushclosure(proto, &upvalues, e)
    }

    fn explist1(&mut self, v: &mut ExpDesc) -> R<i32> {
        /* explist1 -> expr { ',' expr } */
        let mut n = 1; /* at least one expression */
        self.expr(v)?;
        while self.testnext(',' as i32)? {
            self.exp2nextreg(v)?;
            self.expr(v)?;
            n += 1;
        }
        Ok(n)
    }

    fn funcargs(&mut self, f: &mut ExpDesc) -> R<()> {
        let mut args = ExpDesc::default();
        let line = self.lx.linenumber;
        match self.lx.t.token {
            t if t == '(' as i32 => {
                /* funcargs -> '(' [ explist1 ] ')' */
                if line != self.lx.lastline {
                    return Err(self.lx.syntaxerror("ambiguous syntax (function call x new statement)"));
                }
                self.lx.next()?;
                if self.lx.t.token == ')' as i32 {
                    /* arg list is empty? */
                    args.k = VVOID;
                } else {
                    self.explist1(&mut args)?;
                    self.setmultret(&mut args)?;
                }
                self.check_match(')' as i32, '(' as i32, line)?;
            }
            t if t == '{' as i32 => {
                /* funcargs -> constructor */
                self.constructor(&mut args)?;
            }
            lex::TK_STRING => {
                /* funcargs -> STRING */
                let ts = self.lx.t.ts.clone().expect("a string token carries its text");
                self.codestring(&mut args, &ts);
                self.lx.next()?; /* must use 'seminfo' before 'next' */
            }
            _ => return Err(self.lx.syntaxerror("function arguments expected")),
        }
        debug_assert!(f.k == VNONRELOC);
        let base = f.info; /* base register for call */
        let nparams = if Self::hasmultret(args.k) {
            LUA_MULTRET /* open call */
        } else {
            if args.k != VVOID {
                self.exp2nextreg(&mut args)?; /* close last argument */
            }
            self.fs().freereg - (base + 1)
        };
        let pc = self.code_abc(OP_CALL, base, nparams + 1, 2)?;
        *f = ExpDesc::init(VCALL, pc);
        self.fixline(line);
        self.fs_mut().freereg = base + 1; /* call removes function and arguments and leaves
         * (unless changed) one result */
        Ok(())
    }

    /* Expression parsing */

    fn prefixexp(&mut self, v: &mut ExpDesc) -> R<()> {
        /* prefixexp -> NAME | '(' expr ')' */
        match self.lx.t.token {
            t if t == '(' as i32 => {
                let line = self.lx.linenumber;
                self.lx.next()?;
                self.expr(v)?;
                self.check_match(')' as i32, '(' as i32, line)?;
                self.dischargevars(v)
            }
            lex::TK_NAME => self.singlevar(v),
            _ => Err(self.lx.syntaxerror("unexpected symbol")),
        }
    }

    fn primaryexp(&mut self, v: &mut ExpDesc) -> R<()> {
        /* primaryexp -> prefixexp { '.' NAME | '[' exp ']' | ':' NAME funcargs | funcargs } */
        self.prefixexp(v)?;
        loop {
            match self.lx.t.token {
                t if t == '.' as i32 => self.field(v)?, /* field */
                t if t == '[' as i32 => {
                    /* '[' exp1 ']' */
                    let mut key = ExpDesc::default();
                    self.exp2anyreg(v)?;
                    self.yindex(&mut key)?;
                    self.indexed(v, &mut key)?;
                }
                t if t == ':' as i32 => {
                    /* ':' NAME funcargs */
                    let mut key = ExpDesc::default();
                    self.lx.next()?;
                    self.checkname(&mut key)?;
                    self.code_self(v, &mut key)?;
                    self.funcargs(v)?;
                }
                t if t == '(' as i32 || t == lex::TK_STRING || t == '{' as i32 => {
                    /* funcargs */
                    self.exp2nextreg(v)?;
                    self.funcargs(v)?;
                }
                _ => return Ok(()),
            }
        }
    }

    fn simpleexp(&mut self, v: &mut ExpDesc) -> R<()> {
        /* simpleexp -> NUMBER | STRING | NIL | true | false | ... | constructor | FUNCTION body | primaryexp */
        match self.lx.t.token {
            lex::TK_NUMBER => {
                *v = ExpDesc::init(VKNUM, 0);
                v.set_nval(self.lx.t.r);
            }
            lex::TK_STRING => {
                let ts = self.lx.t.ts.clone().expect("a string token carries its text");
                self.codestring(v, &ts);
            }
            lex::TK_NIL => *v = ExpDesc::init(VNIL, 0),
            lex::TK_TRUE => *v = ExpDesc::init(VTRUE, 0),
            lex::TK_FALSE => *v = ExpDesc::init(VFALSE, 0),
            lex::TK_DOTS => {
                /* vararg */
                self.check_condition(
                    self.fs().is_vararg != 0,
                    &format!("cannot use {} outside a vararg function", lex::lua_qs("...")),
                )?;
                self.fs_mut().is_vararg &= !VARARG_NEEDSARG; /* don't need 'arg' */
                let pc = self.code_abc(OP_VARARG, 0, 1, 0)?;
                *v = ExpDesc::init(VVARARG, pc);
            }
            t if t == '{' as i32 => {
                /* constructor */
                return self.constructor(v);
            }
            lex::TK_FUNCTION => {
                self.lx.next()?;
                let line = self.lx.linenumber;
                return self.body(v, false, line);
            }
            _ => return self.primaryexp(v),
        }
        self.lx.next()
    }

    fn getunopr(op: i32) -> i32 {
        match op {
            lex::TK_NOT => OPR_NOT,
            t if t == '-' as i32 => OPR_MINUS,
            t if t == '#' as i32 => OPR_LEN,
            _ => OPR_NOUNOPR,
        }
    }

    fn getbinopr(op: i32) -> i32 {
        match op {
            t if t == '+' as i32 => OPR_ADD,
            t if t == '-' as i32 => OPR_SUB,
            t if t == '*' as i32 => OPR_MUL,
            t if t == '/' as i32 => OPR_DIV,
            t if t == '%' as i32 => OPR_MOD,
            t if t == '^' as i32 => OPR_POW,
            lex::TK_CONCAT => OPR_CONCAT,
            lex::TK_NE => OPR_NE,
            lex::TK_EQ => OPR_EQ,
            t if t == '<' as i32 => OPR_LT,
            lex::TK_LE => OPR_LE,
            t if t == '>' as i32 => OPR_GT,
            lex::TK_GE => OPR_GE,
            lex::TK_AND => OPR_AND,
            lex::TK_OR => OPR_OR,
            _ => OPR_NOBINOPR,
        }
    }

    /// `subexpr -> (simpleexp | unop subexpr) { binop subexpr }`, where `binop` is any binary operator with a
    /// priority higher than `limit`. Returns the first untreated operator.
    fn subexpr(&mut self, v: &mut ExpDesc, limit: i32) -> R<i32> {
        self.enterlevel()?;
        let uop = Self::getunopr(self.lx.t.token);
        if uop != OPR_NOUNOPR {
            self.lx.next()?;
            self.subexpr(v, UNARY_PRIORITY)?;
            self.prefix(uop, v)?;
        } else {
            self.simpleexp(v)?;
        }
        /* expand while operators have priorities higher than 'limit' */
        let mut op = Self::getbinopr(self.lx.t.token);
        while op != OPR_NOBINOPR && PRIORITY_LEFT[op as usize] > limit {
            let mut v2 = ExpDesc::default();
            self.lx.next()?;
            self.infix(op, v)?;
            /* read sub-expression with higher priority */
            let nextop = self.subexpr(&mut v2, PRIORITY_RIGHT[op as usize])?;
            self.posfix(op, v, &mut v2)?;
            op = nextop;
        }
        self.leavelevel();
        Ok(op) /* return first untreated operator */
    }

    fn expr(&mut self, v: &mut ExpDesc) -> R<()> {
        self.subexpr(v, 0)?;
        Ok(())
    }

    /* Rules for Statements */

    fn block_follow(token: i32) -> bool {
        matches!(
            token,
            lex::TK_ELSE | lex::TK_ELSEIF | lex::TK_END | lex::TK_UNTIL | lex::TK_EOS
        )
    }

    fn block(&mut self) -> R<()> {
        /* block -> chunk */
        self.enterblock(false);
        self.chunk()?;
        debug_assert!(self.fs().bl.last().expect("a block is open").breaklist == NO_JUMP);
        self.leaveblock()
    }

    /// Whether, in an assignment to a local variable, the local is needed in an earlier assignment to a table. If
    /// so, the original value is saved in a safe place and that copy is used in the earlier assignment.
    fn check_conflict(&mut self, lhs: &mut [ExpDesc], v: &ExpDesc) -> R<()> {
        let extra = self.fs().freereg; /* eventual position to save local variable */
        let mut conflict = false;
        for lh in lhs.iter_mut().rev() {
            if lh.k == VINDEXED {
                if lh.info == v.info {
                    /* conflict? */
                    conflict = true;
                    lh.info = extra; /* previous assignment will use safe copy */
                }
                if lh.aux == v.info {
                    /* conflict? */
                    conflict = true;
                    lh.aux = extra; /* previous assignment will use safe copy */
                }
            }
        }
        if conflict {
            let freereg = self.fs().freereg;
            self.code_abc(OP_MOVE, freereg, v.info, 0)?; /* make copy */
            self.reserveregs(1)?;
        }
        Ok(())
    }

    fn assignment(&mut self, lhs: &mut Vec<ExpDesc>, idx: usize, nvars: i32) -> R<()> {
        let mut e = ExpDesc::default();
        self.check_condition(VLOCAL <= lhs[idx].k && lhs[idx].k <= VINDEXED, "syntax error")?;
        if self.testnext(',' as i32)? {
            /* assignment -> ',' primaryexp assignment */
            let mut nv = ExpDesc::default();
            self.primaryexp(&mut nv)?;
            if nv.k == VLOCAL {
                self.check_conflict(&mut lhs[..=idx], &nv)?;
            }
            // Lua 5.1 bounds this recursion; Kahlua's fork dropped the check and runs out of stack instead.
            self.checklimit(nvars, LUAI_MAXCCALLS - self.ncalls, "variables in assignment")?;
            lhs.push(nv);
            self.assignment(lhs, idx + 1, nvars + 1)?;
        } else {
            /* assignment -> '=' explist1 */
            self.checknext('=' as i32)?;
            let nexps = self.explist1(&mut e)?;
            if nexps != nvars {
                self.adjust_assign(nvars, nexps, &mut e)?;
                if nexps > nvars {
                    self.fs_mut().freereg -= nexps - nvars; /* remove extra values */
                }
            } else {
                self.setoneret(&mut e); /* close last expression */
                let var = lhs[idx];
                return self.storevar(&var, &mut e); /* avoid default */
            }
        }
        let freereg = self.fs().freereg;
        e = ExpDesc::init(VNONRELOC, freereg - 1); /* default assignment */
        let var = lhs[idx];
        self.storevar(&var, &mut e)
    }

    fn cond(&mut self) -> R<i32> {
        /* cond -> exp */
        let mut v = ExpDesc::default();
        self.expr(&mut v)?; /* read condition */
        if v.k == VNIL {
            v.k = VFALSE; /* 'falses' are all equal here */
        }
        self.goiftrue(&mut v)?;
        Ok(v.f)
    }

    fn breakstat(&mut self) -> R<()> {
        let mut i = self.fs().bl.len();
        let mut upval = false;
        while i > 0 && !self.fs().bl[i - 1].isbreakable {
            upval |= self.fs().bl[i - 1].upval;
            i -= 1;
        }
        if i == 0 {
            return Err(self.lx.syntaxerror("no loop to break"));
        }
        let nactvar = self.fs().bl[i - 1].nactvar;
        if upval {
            self.code_abc(OP_CLOSE, nactvar, 0, 0)?;
        }
        let breaklist = self.fs().bl[i - 1].breaklist;
        let j = self.jump()?;
        let joined = self.concat(breaklist, j)?;
        self.fs_mut().bl[i - 1].breaklist = joined;
        Ok(())
    }

    fn whilestat(&mut self, line: u32) -> R<()> {
        /* whilestat -> WHILE cond DO block END */
        self.lx.next()?; /* skip WHILE */
        let whileinit = self.getlabel();
        let condexit = self.cond()?;
        self.enterblock(true);
        self.checknext(lex::TK_DO)?;
        self.block()?;
        let j = self.jump()?;
        self.patchlist(j, whileinit)?;
        self.check_match(lex::TK_END, lex::TK_WHILE, line)?;
        self.leaveblock()?;
        self.patchtohere(condexit) /* false conditions finish the loop */
    }

    fn repeatstat(&mut self, line: u32) -> R<()> {
        /* repeatstat -> REPEAT block UNTIL cond */
        let repeat_init = self.getlabel();
        self.enterblock(true); /* loop block */
        self.enterblock(false); /* scope block */
        self.lx.next()?; /* skip REPEAT */
        self.chunk()?;
        self.check_match(lex::TK_UNTIL, lex::TK_REPEAT, line)?;
        let condexit = self.cond()?; /* read condition (inside scope block) */
        let scope_has_upval = self.fs().bl.last().expect("a block is open").upval;
        if !scope_has_upval {
            /* no upvalues? */
            self.leaveblock()?; /* finish scope */
            self.patchlist(condexit, repeat_init)?; /* close the loop */
        } else {
            /* complete semantics when there are upvalues */
            self.breakstat()?; /* if condition then break */
            self.patchtohere(condexit)?; /* else... */
            self.leaveblock()?; /* finish scope... */
            let j = self.jump()?;
            self.patchlist(j, repeat_init)?; /* and repeat */
        }
        self.leaveblock() /* finish loop */
    }

    fn exp1(&mut self) -> R<i32> {
        let mut e = ExpDesc::default();
        self.expr(&mut e)?;
        let k = e.k;
        self.exp2nextreg(&mut e)?;
        Ok(k)
    }

    fn forbody(&mut self, base: i32, line: u32, nvars: i32, isnum: bool) -> R<()> {
        /* forbody -> DO block */
        self.adjustlocalvars(3); /* control variables */
        self.checknext(lex::TK_DO)?;
        let prep = if isnum {
            self.code_asbx(OP_FORPREP, base, NO_JUMP)?
        } else {
            self.jump()?
        };
        self.enterblock(false); /* scope for declared variables */
        self.adjustlocalvars(nvars);
        self.reserveregs(nvars)?;
        self.block()?;
        self.leaveblock()?; /* end of scope for declared variables */
        self.patchtohere(prep)?;
        let endfor = if isnum {
            self.code_asbx(OP_FORLOOP, base, NO_JUMP)?
        } else {
            self.code_abc(OP_TFORLOOP, base, 0, nvars)?
        };
        self.fixline(line); /* pretend that 'OP_FOR' starts the loop */
        let list = if isnum { endfor } else { self.jump()? };
        self.patchlist(list, prep + 1)
    }

    fn fornum(&mut self, varname: Arc<[u16]>, line: u32) -> R<()> {
        /* fornum -> NAME = exp1,exp1[,exp1] forbody */
        let base = self.fs().freereg;
        self.new_localvarliteral(RESERVED_LOCAL_VAR_FOR_INDEX, 0)?;
        self.new_localvarliteral(RESERVED_LOCAL_VAR_FOR_LIMIT, 1)?;
        self.new_localvarliteral(RESERVED_LOCAL_VAR_FOR_STEP, 2)?;
        self.new_localvar(varname, 3)?;
        self.checknext('=' as i32)?;
        self.exp1()?; /* initial value */
        self.checknext(',' as i32)?;
        self.exp1()?; /* limit */
        if self.testnext(',' as i32)? {
            self.exp1()?; /* optional step */
        } else {
            /* default step = 1 */
            let k = self.number_k(1.0);
            let freereg = self.fs().freereg;
            self.code_abx(OP_LOADK, freereg, k)?;
            self.reserveregs(1)?;
        }
        self.forbody(base, line, 1, true)
    }

    fn forlist(&mut self, indexname: Arc<[u16]>) -> R<()> {
        /* forlist -> NAME {,NAME} IN explist1 forbody */
        let mut e = ExpDesc::default();
        let mut nvars = 0;
        let base = self.fs().freereg;
        /* create control variables */
        self.new_localvarliteral(RESERVED_LOCAL_VAR_FOR_GENERATOR, nvars)?;
        nvars += 1;
        self.new_localvarliteral(RESERVED_LOCAL_VAR_FOR_STATE, nvars)?;
        nvars += 1;
        self.new_localvarliteral(RESERVED_LOCAL_VAR_FOR_CONTROL, nvars)?;
        nvars += 1;
        /* create declared variables */
        self.new_localvar(indexname, nvars)?;
        nvars += 1;
        while self.testnext(',' as i32)? {
            let name = self.str_checkname()?;
            self.new_localvar(name, nvars)?;
            nvars += 1;
        }
        self.checknext(lex::TK_IN)?;
        let line = self.lx.linenumber;
        let nexps = self.explist1(&mut e)?;
        self.adjust_assign(3, nexps, &mut e)?;
        self.checkstack(3)?; /* extra space to call generator */
        self.forbody(base, line, nvars - 3, false)
    }

    fn forstat(&mut self, line: u32) -> R<()> {
        /* forstat -> FOR (fornum | forlist) END */
        self.enterblock(true); /* scope for loop and control variables */
        self.lx.next()?; /* skip 'for' */
        let varname = self.str_checkname()?; /* first variable name */
        match self.lx.t.token {
            t if t == '=' as i32 => self.fornum(varname, line)?,
            t if t == ',' as i32 || t == lex::TK_IN => self.forlist(varname)?,
            _ => {
                return Err(self
                    .lx
                    .syntaxerror(&format!("{} or {} expected", lex::lua_qs("="), lex::lua_qs("in"))));
            }
        }
        self.check_match(lex::TK_END, lex::TK_FOR, line)?;
        self.leaveblock() /* loop scope ('break' jumps to this point) */
    }

    fn test_then_block(&mut self) -> R<i32> {
        /* test_then_block -> [IF | ELSEIF] cond THEN block */
        self.lx.next()?; /* skip IF or ELSEIF */
        let condexit = self.cond()?;
        self.checknext(lex::TK_THEN)?;
        self.block()?; /* 'then' part */
        Ok(condexit)
    }

    fn ifstat(&mut self, line: u32) -> R<()> {
        /* ifstat -> IF cond THEN block {ELSEIF cond THEN block} [ELSE block] END */
        let mut escapelist = NO_JUMP;
        let mut flist = self.test_then_block()?; /* IF cond THEN block */
        while self.lx.t.token == lex::TK_ELSEIF {
            let j = self.jump()?;
            escapelist = self.concat(escapelist, j)?;
            self.patchtohere(flist)?;
            flist = self.test_then_block()?; /* ELSEIF cond THEN block */
        }
        if self.lx.t.token == lex::TK_ELSE {
            let j = self.jump()?;
            escapelist = self.concat(escapelist, j)?;
            self.patchtohere(flist)?;
            self.lx.next()?; /* skip ELSE (after patch, for correct line info) */
            self.block()?; /* 'else' part */
        } else {
            escapelist = self.concat(escapelist, flist)?;
        }
        self.patchtohere(escapelist)?;
        self.check_match(lex::TK_END, lex::TK_IF, line)
    }

    fn localfunc(&mut self) -> R<()> {
        let mut b = ExpDesc::default();
        let name = self.str_checkname()?;
        self.new_localvar(name, 0)?;
        let v = ExpDesc::init(VLOCAL, self.fs().freereg);
        self.reserveregs(1)?;
        self.adjustlocalvars(1);
        let line = self.lx.linenumber;
        self.body(&mut b, false, line)?;
        self.storevar(&v, &mut b)?;
        /* debug information will only see the variable after this point! Kahlua's fork kept the comment but
         * dropped the line, so its local would start at the closure instead of after it. */
        let fs = self.fs_mut();
        let pc = fs.pc() as u32;
        let slot = usize::from(fs.actvar[(fs.nactvar - 1) as usize]);
        fs.locvars[slot].start_pc = pc;
        Ok(())
    }

    fn localstat(&mut self) -> R<()> {
        /* stat -> LOCAL NAME {',' NAME} ['=' explist1] */
        let mut nvars = 0;
        let mut e = ExpDesc::default();
        loop {
            let name = self.str_checkname()?;
            self.new_localvar(name, nvars)?;
            nvars += 1;
            if !self.testnext(',' as i32)? {
                break;
            }
        }
        let nexps = if self.testnext('=' as i32)? {
            self.explist1(&mut e)?
        } else {
            e.k = VVOID;
            0
        };
        self.adjust_assign(nvars, nexps, &mut e)?;
        self.adjustlocalvars(nvars);
        Ok(())
    }

    fn funcname(&mut self, v: &mut ExpDesc) -> R<bool> {
        /* funcname -> NAME {field} [':' NAME] */
        let mut needself = false;
        self.singlevar(v)?;
        while self.lx.t.token == '.' as i32 {
            self.field(v)?;
        }
        if self.lx.t.token == ':' as i32 {
            needself = true;
            self.field(v)?;
        }
        Ok(needself)
    }

    fn funcstat(&mut self, line: u32) -> R<()> {
        /* funcstat -> FUNCTION funcname body */
        let mut v = ExpDesc::default();
        let mut b = ExpDesc::default();
        self.lx.next()?; /* skip FUNCTION */
        let needself = self.funcname(&mut v)?;
        self.body(&mut b, needself, line)?;
        self.storevar(&v, &mut b)?;
        self.fixline(line); /* definition 'happens' in the first line */
        Ok(())
    }

    fn exprstat(&mut self) -> R<()> {
        /* stat -> func | assignment */
        let mut v = ExpDesc::default();
        self.primaryexp(&mut v)?;
        if v.k == VCALL {
            /* stat -> func */
            setarg_c(&mut self.fs_mut().code[v.info as usize], 1); /* call statement uses no results */
            Ok(())
        } else {
            /* stat -> assignment */
            let mut lhs = vec![v];
            self.assignment(&mut lhs, 0, 1)
        }
    }

    fn retstat(&mut self) -> R<()> {
        /* stat -> RETURN explist */
        let mut e = ExpDesc::default();
        self.lx.next()?; /* skip RETURN */
        let (first, nret);
        if Self::block_follow(self.lx.t.token) || self.lx.t.token == ';' as i32 {
            first = 0;
            nret = 0; /* return no values */
        } else {
            let n = self.explist1(&mut e)?;
            if Self::hasmultret(e.k) {
                self.setmultret(&mut e)?;
                if e.k == VCALL && n == 1 {
                    /* tail call? */
                    set_opcode(&mut self.fs_mut().code[e.info as usize], OP_TAILCALL);
                    debug_assert!(getarg_a(self.fs().code[e.info as usize]) == self.fs().nactvar);
                }
                first = self.fs().nactvar;
                nret = LUA_MULTRET; /* return all values */
            } else if n == 1 {
                /* only one single value? */
                first = self.exp2anyreg(&mut e)?;
                nret = n;
            } else {
                self.exp2nextreg(&mut e)?; /* values must go to the 'stack' */
                first = self.fs().nactvar; /* return all 'active' values */
                debug_assert!(n == self.fs().freereg - first);
                nret = n;
            }
        }
        self.ret(first, nret)
    }

    fn statement(&mut self) -> R<bool> {
        let line = self.lx.linenumber; /* may be needed for error messages */
        match self.lx.t.token {
            lex::TK_IF => {
                self.ifstat(line)?;
                Ok(false)
            }
            lex::TK_WHILE => {
                self.whilestat(line)?;
                Ok(false)
            }
            lex::TK_DO => {
                /* stat -> DO block END */
                self.lx.next()?; /* skip DO */
                self.block()?;
                self.check_match(lex::TK_END, lex::TK_DO, line)?;
                Ok(false)
            }
            lex::TK_FOR => {
                self.forstat(line)?;
                Ok(false)
            }
            lex::TK_REPEAT => {
                self.repeatstat(line)?;
                Ok(false)
            }
            lex::TK_FUNCTION => {
                self.funcstat(line)?;
                Ok(false)
            }
            lex::TK_LOCAL => {
                self.lx.next()?; /* skip LOCAL */
                if self.testnext(lex::TK_FUNCTION)? {
                    /* local function? */
                    self.localfunc()?;
                } else {
                    self.localstat()?;
                }
                Ok(false)
            }
            lex::TK_RETURN => {
                self.retstat()?;
                Ok(true) /* must be last statement */
            }
            lex::TK_BREAK => {
                self.lx.next()?; /* skip BREAK */
                self.breakstat()?;
                Ok(true) /* must be last statement */
            }
            _ => {
                self.exprstat()?;
                Ok(false)
            }
        }
    }

    fn chunk(&mut self) -> R<()> {
        /* chunk -> { stat [';'] } */
        let mut islast = false;
        self.enterlevel()?;
        while !islast && !Self::block_follow(self.lx.t.token) {
            islast = self.statement()?;
            self.testnext(';' as i32)?;
            debug_assert!(self.fs().max_stack_size >= self.fs().freereg && self.fs().freereg >= self.fs().nactvar);
            let nactvar = self.fs().nactvar;
            self.fs_mut().freereg = nactvar; /* free registers */
        }
        self.leavelevel();
        Ok(())
    }
}
