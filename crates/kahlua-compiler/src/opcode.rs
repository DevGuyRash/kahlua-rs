//! Lua 5.1 instructions as Kahlua2 encodes and executes them: a 6-bit opcode, an 8-bit A, 9-bit B and C, an 18-bit
//! Bx, sBx biased by `MAXARG_SBX`, and constants addressed from `BITRK` in RK operands.

pub const OP_MOVE: u32 = 0;
pub const OP_LOADK: u32 = 1;
pub const OP_LOADBOOL: u32 = 2;
pub const OP_LOADNIL: u32 = 3;
pub const OP_GETUPVAL: u32 = 4;
pub const OP_GETGLOBAL: u32 = 5;
pub const OP_GETTABLE: u32 = 6;
pub const OP_SETGLOBAL: u32 = 7;
pub const OP_SETUPVAL: u32 = 8;
pub const OP_SETTABLE: u32 = 9;
pub const OP_NEWTABLE: u32 = 10;
pub const OP_SELF: u32 = 11;
pub const OP_ADD: u32 = 12;
pub const OP_SUB: u32 = 13;
pub const OP_MUL: u32 = 14;
pub const OP_DIV: u32 = 15;
pub const OP_MOD: u32 = 16;
pub const OP_POW: u32 = 17;
pub const OP_UNM: u32 = 18;
pub const OP_NOT: u32 = 19;
pub const OP_LEN: u32 = 20;
pub const OP_CONCAT: u32 = 21;
pub const OP_JMP: u32 = 22;
pub const OP_EQ: u32 = 23;
pub const OP_LT: u32 = 24;
pub const OP_LE: u32 = 25;
pub const OP_TEST: u32 = 26;
pub const OP_TESTSET: u32 = 27;
pub const OP_CALL: u32 = 28;
pub const OP_TAILCALL: u32 = 29;
pub const OP_RETURN: u32 = 30;
pub const OP_FORLOOP: u32 = 31;
pub const OP_FORPREP: u32 = 32;
pub const OP_TFORLOOP: u32 = 33;
pub const OP_SETLIST: u32 = 34;
pub const OP_CLOSE: u32 = 35;
pub const OP_CLOSURE: u32 = 36;
pub const OP_VARARG: u32 = 37;

pub const NUM_OPCODES: u32 = 38;

pub const SIZE_OP: u32 = 6;
pub const SIZE_A: u32 = 8;
pub const SIZE_B: u32 = 9;
pub const SIZE_C: u32 = 9;
pub const SIZE_BX: u32 = SIZE_B + SIZE_C;

pub const POS_OP: u32 = 0;
pub const POS_A: u32 = POS_OP + SIZE_OP;
pub const POS_C: u32 = POS_A + SIZE_A;
pub const POS_B: u32 = POS_C + SIZE_C;
pub const POS_BX: u32 = POS_C;

pub const MAXARG_A: u32 = (1 << SIZE_A) - 1;
pub const MAXARG_B: u32 = (1 << SIZE_B) - 1;
pub const MAXARG_C: u32 = (1 << SIZE_C) - 1;
pub const MAXARG_BX: u32 = (1 << SIZE_BX) - 1;
pub const MAXARG_SBX: i32 = (MAXARG_BX >> 1) as i32;

/// RK operands at or above this address the constant table.
pub const BITRK: u32 = 1 << (SIZE_B - 1);
pub const MAXINDEXRK: u32 = BITRK - 1;
/// Fields per `SETLIST` flush (`LFIELDS_PER_FLUSH`; Kahlua's `FIELDS_PER_FLUSH`).
pub const FIELDS_PER_FLUSH: u32 = 50;

#[inline]
pub const fn op(i: u32) -> u32 {
    i & 0x3f
}
#[inline]
pub const fn a(i: u32) -> u32 {
    (i >> POS_A) & MAXARG_A
}
#[inline]
pub const fn b(i: u32) -> u32 {
    (i >> POS_B) & MAXARG_B
}
#[inline]
pub const fn c(i: u32) -> u32 {
    (i >> POS_C) & MAXARG_C
}
#[inline]
pub const fn bx(i: u32) -> u32 {
    (i >> POS_BX) & MAXARG_BX
}
#[inline]
pub const fn sbx(i: u32) -> i32 {
    bx(i) as i32 - MAXARG_SBX
}
#[inline]
pub const fn is_k(x: u32) -> bool {
    x & BITRK != 0
}
#[inline]
pub const fn index_k(x: u32) -> u32 {
    x & !BITRK
}
#[inline]
pub const fn abc(o: u32, a: u32, b: u32, c: u32) -> u32 {
    (o << POS_OP) | (a << POS_A) | (b << POS_B) | (c << POS_C)
}
#[inline]
pub const fn abx(o: u32, a: u32, bx: u32) -> u32 {
    (o << POS_OP) | (a << POS_A) | (bx << POS_BX)
}
#[inline]
pub const fn asbx(o: u32, a: u32, sbx: i32) -> u32 {
    abx(o, a, (sbx + MAXARG_SBX) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_round_trip_through_an_instruction() {
        let i = abc(OP_GETTABLE, 3, 300, BITRK | 7);
        assert_eq!((op(i), a(i), b(i), c(i)), (OP_GETTABLE, 3, 300, BITRK | 7));
        assert!(is_k(c(i)) && index_k(c(i)) == 7);
        let j = asbx(OP_JMP, 0, -5);
        assert_eq!((op(j), sbx(j)), (OP_JMP, -5));
        assert_eq!(bx(abx(OP_LOADK, 1, MAXARG_BX)), MAXARG_BX);
    }
}
