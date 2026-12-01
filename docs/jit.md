# The JIT tier

kahlua-rs can compile a hot Lua function to machine code with Cranelift. The compiled code and the interpreter share everything: the register stack, the heap, the frames and the instruction counter. A compiled function is an accelerator for the interpreter's own loop, not a second implementation of Lua. Whatever compiled code cannot do with certainty it hands back to the interpreter, which does exactly what it would have done had nothing been compiled.

The tier is the cargo feature `jit` of the `kahlua` crate, on by default. With `default-features = false` the crate is the plain interpreter, depends on nothing outside the workspace and holds no `unsafe` code. The tier runs on x86-64 Unix; elsewhere the feature builds and does nothing.

## What is compiled

The unit is one prototype, compiled whole the first time it is hot: a count kept per prototype rises by one each time a frame of it starts running and each time it takes a backward jump, and compilation happens when the count reaches a threshold. A prototype that cannot be compiled is marked and never tried again.

Every instruction of the prototype becomes a block of machine code. An entry table at the top of the function jumps to the block of any instruction, so the interpreter can enter compiled code at whatever instruction it has reached. From there, compiled code runs instruction after instruction until it meets one it does not do itself, and returns that instruction's index. The interpreter executes that one instruction, and then enters compiled code again at the next.

Compiled code does itself the instructions that cannot allocate, change frames or raise an error once their operands are known:

- `MOVE`, `LOADK`, `LOADBOOL`, `LOADNIL`, `NOT`, `TEST`, `TESTSET`, `JMP`;
- `ADD`, `SUB`, `MUL`, `DIV`, `MOD`, `POW` and `UNM` on numbers;
- `EQ`, `LT` and `LE` on numbers, `EQ` against nil and between strings;
- `FORPREP` and `FORLOOP` on numbers, when the loop continues;
- `GETGLOBAL`, `GETTABLE`, `SELF`, `SETTABLE`, `GETUPVAL` and `LEN` where the interpreter's own fast path would succeed, through calls into Rust that answer either a result or "not here".

Each instruction checks its operands first and writes nothing until they have passed, so handing an instruction back leaves the interpreter exactly the state it would have had at that instruction. Everything else (calls, returns, concatenation, closures, metamethods, coroutine switches, errors) is always the interpreter's.

## What stays exact

- **Results.** Number operations are the interpreter's: the same IEEE operations, `MOD` as `x - (x / y) as i32 * y` with Rust's saturating conversion and NaN for a zero divisor, `POW` through the same `StrictMath` port, the dialect's negation of zero.
- **Instruction count.** Compiled code counts every instruction it executes, in the same counter the interpreter counts down, and leaves uncounted the one it hands back. It runs only when no instruction limit is set; under a limit the interpreter runs alone, so a limit is reached at exactly the same instruction.
- **Interrupts.** Every backward jump reads the interrupt flag, as the interpreter's does. When the flag is set, compiled code hands the jump back and the interpreter raises the interrupt from it.
- **Collections.** The interpreter reaches a safe point before every instruction compiled code hands back, as it reaches one before every instruction its own fast path cannot do. Compiled code never allocates, so the heap it leaves at a safe point is the heap the interpreter alone would have left there, and collections happen at the same places.
- **Errors.** Compiled code raises nothing. An instruction that would raise is handed back, and the interpreter raises from it, with the same message, position and stack trace.

## Memory and values

Compiled code reads and writes registers in the interpreter's register stack, and constants in the prototype's constant array. `Value` is `#[repr(C, u8)]`: a one-byte tag (`Nil` 0, `Bool` 1, `Number` 2, `Str` 3, `Table` 4, `Function` 5, `Thread` 6, `Userdata` 7) and an eight-byte payload at offset 8. Before it enters compiled code, the interpreter checks that the frame's registers lie within the stack; the compiler checks every register and constant an instruction names against the prototype, and refuses a prototype that names one outside it. The stack cannot move while compiled code runs, since nothing compiled code does or calls can grow it.

Calls from compiled code into Rust go through function addresses written into the code as constants, so the code needs no linking. Cranelift produces it into a byte buffer; the tier maps a page, copies the code in, and makes the page executable and no longer writable. The prototype owns its code, and the page is unmapped when the prototype is collected.

The `unsafe` code lives in `vm/jit.rs`, the one module where the crate allows it: mapping and protecting pages, turning the code's address into a function pointer and calling it, and the Rust entry points compiled code calls, which read and write values through the pointers it passes.

## Switching it

`KAHLUA_JIT` in the environment of a process sets the tier for every state it creates: `off` runs the interpreter alone, `eager` compiles every prototype the first time it runs (the test suites run this way to put every instruction through compiled code), and anything else, or nothing, uses the hot threshold. `Lua::set_jit` sets it for one state.

## Measured

On ZedWatch's arena (`normal-trio`, one round, callgrind instruction counts) the tier as it stands does not pay for itself on top of the threaded interpreter. The interpreter alone runs the scenario in 62.4 billion instructions; with the tier, 78.4 billion. Compilation is 9.3 of them (223 prototypes, about 40,000 instructions, 1.6 s with Cranelift's optimizer and backtracking allocator; 0.5 s with neither, for slower code). Compiled code runs about ten Lua instructions per entry, because this code calls a function every ten instructions or so and calls are handed back, and compiled code with its helpers (17.4 billion) does the work of about 22.7 billion of the threaded interpreter's: the cost of these instructions is loading and storing tagged values and finding table fields, which compiled code does the same way, rather than dispatch, which the threaded interpreter already makes cheap.

A tier that wins here has to keep calls in compiled code, keep numbers in machine registers across instructions (so their tags are checked once), and cache table fields by shape at each access site. The tier is therefore off the default build until it does.
