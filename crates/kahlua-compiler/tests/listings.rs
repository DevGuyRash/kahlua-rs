//! Instruction listings checked by hand against Kahlua2's Java, for the places where Kahlua's compiler parts from
//! Lua 5.1's and `tests/luac.rs` therefore cannot judge it, plus a few ordinary chunks for the record.
//!
//! Each listing below was worked out by reading `LexState` and `FuncState` and following the algorithm, not by
//! running this crate. `snippets/divergent.lua` collects the same constructs for the Kahlua reference listings.

use kahlua_compiler::opcode::*;
use kahlua_compiler::{Constant, Proto, compile};

const NAMES: [&str; NUM_OPCODES as usize] = [
    "MOVE",
    "LOADK",
    "LOADBOOL",
    "LOADNIL",
    "GETUPVAL",
    "GETGLOBAL",
    "GETTABLE",
    "SETGLOBAL",
    "SETUPVAL",
    "SETTABLE",
    "NEWTABLE",
    "SELF",
    "ADD",
    "SUB",
    "MUL",
    "DIV",
    "MOD",
    "POW",
    "UNM",
    "NOT",
    "LEN",
    "CONCAT",
    "JMP",
    "EQ",
    "LT",
    "LE",
    "TEST",
    "TESTSET",
    "CALL",
    "TAILCALL",
    "RETURN",
    "FORLOOP",
    "FORPREP",
    "TFORLOOP",
    "SETLIST",
    "CLOSE",
    "CLOSURE",
    "VARARG",
];

/// One instruction per line: the opcode, then `A Bx` for LOADK, GETGLOBAL, SETGLOBAL and CLOSURE, `sBx` for JMP,
/// `A sBx` for FORLOOP and FORPREP, and `A B C` for the rest, whether or not the instruction uses all three.
fn listing(p: &Proto) -> String {
    let mut out = String::new();
    for &i in &p.code {
        let name = NAMES[op(i) as usize];
        let line = match op(i) {
            OP_LOADK | OP_GETGLOBAL | OP_SETGLOBAL | OP_CLOSURE => format!("{name} {} {}", a(i), bx(i)),
            OP_JMP => format!("{name} {}", sbx(i)),
            OP_FORLOOP | OP_FORPREP => format!("{name} {} {}", a(i), sbx(i)),
            _ => format!("{name} {} {} {}", a(i), b(i), c(i)),
        };
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

fn constants(p: &Proto) -> String {
    let mut out = String::new();
    for k in &p.constants {
        let text = match k {
            Constant::Nil => "nil".to_string(),
            Constant::Bool(b) => b.to_string(),
            Constant::Number(n) => format!("{:016x}", n.to_bits()),
            Constant::String(s) => format!("{:?}", String::from_utf16_lossy(s)),
        };
        out.push_str(&text);
        out.push('\n');
    }
    out
}

#[track_caller]
fn check(source: &str, code: &str, k: &[&str]) -> Proto {
    let p = compile(source, "@t").unwrap_or_else(|e| panic!("{source}: {e}"));
    let expected: String = code.trim_start_matches('\n').to_string();
    assert_eq!(listing(&p), expected, "code of `{source}`");
    let expected_k: String = k.iter().map(|s| format!("{s}\n")).collect();
    assert_eq!(constants(&p), expected_k, "constants of `{source}`");
    p
}

fn bits(n: f64) -> String {
    format!("{:016x}", n.to_bits())
}

#[test]
fn an_ordinary_chunk_lists_as_lua_5_1_compiles_it() {
    // `local a = 1` loads into register 0; `a + 1` reuses the constant 1 as an RK operand (256 = 0 | BITRK) and
    // lands in register 1; `return b` returns one value from register 1; close_func adds the final return.
    let p = check(
        "local a = 1 local b = a + 1 return b",
        "
LOADK 0 0
ADD 1 0 256
RETURN 1 2 0
RETURN 0 1 0
",
        &[&bits(1.0)],
    );
    assert_eq!(p.max_stack_size, 2);
    assert_eq!(p.lines, vec![1, 1, 1, 1]);

    // A condition becomes a TESTSET that patchtestreg rewrites to a TEST once the jump has no register to fill.
    check(
        "if a then b() end",
        "
GETGLOBAL 0 0
TEST 0 0 0
JMP 2
GETGLOBAL 0 1
CALL 0 1 1
RETURN 0 1 0
",
        &["\"a\"", "\"b\""],
    );
}

#[test]
fn a_power_of_constants_is_not_folded() {
    // constfolding returns false for OP_POW, where Lua 5.1 folds it to the constant 1024. codearith takes the
    // right operand's constant first, so 10 is K0 and 2 is K1.
    check(
        "return 2 ^ 10",
        "
POW 0 257 256
RETURN 0 2 0
RETURN 0 1 0
",
        &[&bits(10.0), &bits(2.0)],
    );
}

#[test]
fn a_fold_that_overflows_to_infinity_is_left_to_run_time() {
    // constfolding refuses a result that is not finite, so this stays a MUL; Lua 5.1 only refuses NaN and folds
    // this one to the constant inf.
    check(
        "return 1e308 * 10",
        "
MUL 0 257 256
RETURN 0 2 0
RETURN 0 1 0
",
        &[&bits(10.0), &bits(1e308)],
    );
}

#[test]
fn zero_and_minus_zero_are_different_constants() {
    // The constant table is a Java Hashtable of Doubles, and Double.equals compares doubleToLongBits, so -0.0 is
    // its own key. Lua 5.1 compares numbers with == and reuses the 0.0 it already has.
    check(
        "return 0.0, -0.0",
        "
LOADK 0 0
LOADK 1 1
RETURN 0 3 0
RETURN 0 1 0
",
        &[&bits(0.0), &bits(-0.0)],
    );
}

#[test]
fn a_folded_remainder_truncates_towards_zero() {
    // constfolding uses Java's %, a truncated remainder, as Kahlua's interpreter does; Lua 5.1 folds the same
    // expression to 1 because its modulo takes the sign of the divisor.
    check(
        "return -5 % 3",
        "
LOADK 0 0
RETURN 0 2 0
RETURN 0 1 0
",
        &[&bits(-2.0)],
    );
    check(
        "return 5 % -3",
        "
LOADK 0 0
RETURN 0 2 0
RETURN 0 1 0
",
        &[&bits(2.0)],
    );
}

#[test]
fn a_constant_false_condition_jumps_without_being_loaded() {
    // goiftrue has a VFALSE case that jumps out at once. Lua 5.1 has none, so it loads the false into a register
    // and tests it. The two LOADBOOLs are exp2reg's value carriers for the jump list.
    check(
        "return false and 1",
        "
JMP 2
LOADK 0 0
JMP 2
LOADBOOL 0 0 1
LOADBOOL 0 1 0
RETURN 0 2 0
RETURN 0 1 0
",
        &[&bits(1.0)],
    );
    // goiffalse has the matching VTRUE case. Its jump is on the true list, which exp2reg patches to the LOADBOOL
    // that carries a true, one instruction further on than the false list's.
    check(
        "return true or 1",
        "
JMP 3
LOADK 0 0
JMP 2
LOADBOOL 0 0 1
LOADBOOL 0 1 0
RETURN 0 2 0
RETURN 0 1 0
",
        &[&bits(1.0)],
    );
    // A nil condition reaches goiftrue as a false through cond(), so `if nil then` jumps the same way: over the
    // two instructions the assignment to a global takes.
    check(
        "if nil then x = 1 end",
        "
JMP 2
LOADK 0 1
SETGLOBAL 0 0
RETURN 0 1 0
",
        &["\"x\"", &bits(1.0)],
    );
}

#[test]
fn a_unary_minus_of_a_non_numeral_constant_addresses_the_constant_table() {
    // prefix only sends a VK through exp2anyreg, where Lua 5.1 sends anything that is not a numeral. So nil, true
    // and false reach codearith as themselves and exp2RK turns them into constants, which OP_UNM's B operand
    // cannot address: it is a register. Kahlua's own interpreter reads `callFrame.get(b)` for OP_UNM, so these
    // three instructions are broken in Kahlua too. They are kept because the port must agree with Kahlua.
    check(
        "return -nil",
        "
UNM 0 256 0
RETURN 0 2 0
RETURN 0 1 0
",
        &["nil"],
    );
    check(
        "return -true",
        "
UNM 0 256 0
RETURN 0 2 0
RETURN 0 1 0
",
        &["true"],
    );
    // A length, by contrast, does go through exp2anyreg, so the nil reaches OP_LEN in a register.
    check(
        "local a = 1 return #nil",
        "
LOADK 0 0
LOADNIL 1 1 0
LEN 1 1 0
RETURN 1 2 0
RETURN 0 1 0
",
        &[&bits(1.0)],
    );
    // At the very start of a function, luaK_nil knows the registers above the locals already hold nil and emits
    // nothing, so the same expression there takes only the LEN.
    check(
        "return #nil",
        "
LEN 0 0 0
RETURN 0 2 0
RETURN 0 1 0
",
        &[],
    );
}

#[test]
fn a_table_constructor_flushes_every_fifty_fields() {
    // FIELDS_PER_FLUSH is 50, so 51 items take two SETLISTs: the first with B=50 and C=1, the second with the
    // one item left and C=2.
    let source = format!(
        "local t = {{{}}} return t",
        (1..=51).map(|i| format!("{i},")).collect::<String>()
    );
    let p = compile(&source, "@t").expect("it compiles");
    let setlists: Vec<(u32, u32, u32)> = p
        .code
        .iter()
        .filter(|&&i| op(i) == OP_SETLIST)
        .map(|&i| (a(i), b(i), c(i)))
        .collect();
    assert_eq!(setlists, vec![(0, 50, 1), (0, 1, 2)]);
    assert_eq!(p.max_stack_size, 51);
}

/// `tests/luac.rs` cannot compare registers inside a vararg function, because `luac5.1` is built with
/// `LUA_COMPAT_VARARG` and gives such a function a local named `arg` in register zero. These listings were
/// worked out by hand from `LexState.parlist` and `FuncState.setreturns`, which is where the difference lives.
#[test]
fn a_vararg_function_numbers_its_registers_without_an_arg_local() {
    #[track_caller]
    fn inner(source: &str, params: u8, code: &str, k: &[&str]) {
        let p = compile(source, "@t").unwrap_or_else(|e| panic!("{source}: {e}"));
        let f = p.protos.first().expect("one child function");
        assert_eq!(listing(f), code.trim_start_matches('\n'), "code of `{source}`");
        let expected_k: String = k.iter().map(|s| format!("{s}\n")).collect();
        assert_eq!(constants(f), expected_k, "constants of `{source}`");
        assert!(f.is_vararg, "`{source}` declares a vararg function");
        // parlist counts the parameters as nactvar less the VARARG_HASARG bit, which Kahlua's fork never sets,
        // so `...` adds nothing where Lua 5.1 would have added the `arg` local and taken it back off again.
        assert_eq!(f.num_params, params, "parameters of `{source}`");
    }

    // VARARG with B=0 takes every argument and sets the top, from register 0 because there is no `arg`.
    inner(
        "local function f(...) return ... end return f",
        0,
        "
VARARG 0 0 0
RETURN 0 0 0
RETURN 0 1 0
",
        &[],
    );
    // One named parameter holds register 0, so the varargs start at 2 after the MOVE of `a` into 1.
    inner(
        "local function f(a, ...) return a, ... end return f",
        1,
        "
MOVE 1 0 0
VARARG 2 0 0
RETURN 1 0 0
RETURN 0 1 0
",
        &[],
    );
    // adjust_assign asks for exactly two values, so B is 3.
    inner(
        "local function f(...) local a, b = ... return b end return f",
        0,
        "
VARARG 0 3 0
RETURN 1 2 0
RETURN 0 1 0
",
        &[],
    );
    // In a constructor, lastlistfield opens the VARARG again and SETLIST takes B=0 for "up to the top".
    inner(
        "local function f(...) local t = {...} return #t end return f",
        0,
        "
NEWTABLE 0 0 0
VARARG 1 0 0
SETLIST 0 0 1
LEN 1 0 0
RETURN 1 2 0
RETURN 0 1 0
",
        &[],
    );
    // A single call that is returned becomes a TAILCALL, and the assert in retstat ties its A to nactvar.
    inner(
        "local function f(...) return g(...) end return f",
        0,
        "
GETGLOBAL 0 0
VARARG 1 0 0
TAILCALL 0 0 0
RETURN 0 0 0
RETURN 0 1 0
",
        &["\"g\""],
    );
}
