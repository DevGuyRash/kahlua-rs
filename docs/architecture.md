# kahlua-rs architecture

kahlua-rs is an unofficial Rust port of Kahlua2 (Kristofer Karlsson's Lua 5.1 virtual machine for Java, MIT). It runs the same programs with the same results as Kahlua2, and it adds what a Rust embedding can do better: a real tracing garbage collector, deterministic iteration and math, memory and instruction limits, Send states for one-interpreter-per-thread use, and no `unsafe`.

This document is the contract every part of the port is built against. Where it says "as Kahlua", the upstream Java source (`krka/kahlua2`, MIT) is the specification. Where Project Zomboid's modified Kahlua differs from upstream, `kahlua-pz` turns the difference on: its own natives, and the `Dialect` fields it sets in the core. Each difference is found by reading the game's own classes with `javap` and confirmed against the game's own output, recorded by the parity probes; nothing from the game's own code is copied.

## Crates

| Crate | What it holds | Depends on |
|---|---|---|
| `kahlua-java` | Java-compatible numerics, pure functions: `Double.toString`, `Double.valueOf` / `Integer.parseInt` grammar, `java.util.Random`, `StrictMath` (fdlibm) | nothing |
| `kahlua-compiler` | lexer, parser and code generator (a port of the LuaJ fork in Kahlua2: `LexState`, `FuncState`, `LuaCompiler`), `Proto`, opcodes, Lua 5.1 binary chunk load and dump (`Prototype.loadByteCode` / dump) | `kahlua-java` (number literals) |
| `kahlua` | values, heap and garbage collector, strings, tables, the interpreter (`KahluaThread`, `LuaCallFrame`, `Coroutine`, `UpValue`), the standard library (`BaseLib`, `StringLib`, `TableLib`, `CoroutineLib`, `OsLib`, `RandomLib`, `MathLib`, `stdlib.lua`, `serialize.lua`), the embedding API, the runner's globals (`runner`: `require` over module roots, `ARGS`, `clock`, `claim`) and the worker pool (`pool`) | both above |
| `kahlua-pz` | the Project Zomboid profile: the game's own `stdlib.lua` read from the install, the globals the game has and lacks, seeded game functions | `kahlua` |
| `kahlua-cli` | the `kahlua` binary: run a file or `-e` chunk in N workers through `kahlua::pool`, under the module roots, limits and profile asked for; the upstream test suite runner | `kahlua`, `kahlua-pz` |

No crate depends on anything outside this workspace. `#![forbid(unsafe_code)]` in every crate.

## Values

`Value` is a 16-byte `Copy` enum: `Nil`, `Bool(bool)`, `Number(f64)`, `Str(StrRef)`, `Table(TableRef)`, `Function(FnRef)` (a Lua closure or a native function), `Thread(CoRef)`, `Userdata(UdRef)`. References are `u32` indices into typed arenas in the `Heap`. Kahlua has only doubles: every number is `f64`.

Equality (`==`, `rawequal`): numbers by `f64 ==` (so `0 == -0` and `NaN ~= NaN`), everything else by reference; strings are interned, so reference equality is content equality.

Table keys follow Java's `Double.equals`, as Kahlua's `HashMap`-backed tables do: `0.0` and `-0.0` are different keys, and `NaN` is a key equal to itself. `nil` is never a key (`rawset` with a nil key is an error as in Kahlua's `tableSet`).

## Strings

A Kahlua string is a Java `String`: a sequence of UTF-16 code units. `#s`, `string.byte`, `string.sub` and patterns all count UTF-16 units. `LuaStr` stores units as Java's compact strings do: `Latin1(Box<[u8]>)` when every unit is below 256, else `Utf16(Box<[u16]>)`. Every string is interned in the heap (an open-addressing set keyed by content hash), so equal content means equal `StrRef`.

Source text is `&str`; the lexer walks it as UTF-16 units. Output (`print`, errors to the host) is encoded as UTF-8; unpaired surrogates become U+FFFD.

A string literal is decoded as Kahlua decodes it, which is not one unit per escape. Kahlua's lexer gathers a literal into a byte buffer, casting each unit it read to a byte, and builds the string with `new String(bytes, "UTF-8")` (`LexState.save`, `LexState.newstring`), and so does this port, through `kahlua_java::decode_utf8`, Java's own decoder down to how many replacement characters a malformed run yields. So `"\195\169"` is the one character U+00E9, `"\255"` is U+FFFD, and a non-ASCII character written straight into a literal is cut to its low byte and does not survive. Long strings and names take the same path. `loadstring` first puts its source through `getBytes("UTF-8")` as `LuaCompiler.loadstring` does, which is a round trip for text and turns a lone surrogate into `?`.

## Numbers to and from text

- `tostring(n)` is `KahluaUtil.numberToString`: `nan`, `inf`, `-inf`; an integral value with magnitude below `1e14` prints as a Java `long`; anything else as Java `Double.toString` (shortest digits that round-trip; `1.0E14`, `1.5E-5`, `0.001`, `1234567.0` layouts exactly as Java).
- `tonumber(s)` with base 10 is Java `Double.valueOf` (its whole grammar: surrounding whitespace, `Infinity`, `NaN`, hex floats, `d`/`f` suffixes), then Kahlua's fallback for strings ending in `nan` / `inf`. Other bases are `Integer.parseInt(s, radix)`.
- Number literals in source are parsed by the compiler exactly as LuaJ's lexer does.

These live in `kahlua-java` as pure functions with tests whose expected values are Java's own outputs, written down by hand or from Java's documentation.

## Math

Kahlua's `MathLib` calls `java.lang.Math`. kahlua-rs uses `StrictMath` semantics (fdlibm, ported in `kahlua-java`) for every transcendental function, so results are the same bits on every machine. HotSpot may compute `sin`, `cos`, `tan`, `exp`, `log`, `log10` and `pow` with platform intrinsics that differ from fdlibm in the last bit; `atan2`, `sqrt`, `floor`, `ceil` and the rest agree with Java exactly. This is the one deliberate place where kahlua-rs is deterministic and Kahlua is not.

## Tables

An ordinary table with consecutive keys from one stores only the values. Deleting an existing key or inserting a key other than the next integer converts the sequence to insertion-ordered entries, preserving the position of active iterators. In that representation, when a positive integer key `i` occupies entry `i - 1`, that position serves as its index. Other keys use a hash map. A decoded literal field read carries the interned string index. The interpreter remembers recent field positions and checks the key at the proposed position on every use. It recovers the original instruction operands when a lookup needs the slow path. Removing a key leaves a tombstone. Compaction rebuilds the index and advances the table version when tombstones outnumber live entries.

Iteration order is insertion order. Upstream Kahlua's `ConcurrentHashMap` order is unspecified, so insertion order is a valid Kahlua2 order; it is exactly the order of Project Zomboid's Kahlua, whose tables are backed by a `LinkedHashMap`. Re-assigning an existing key keeps its position. Assigning nil and then a value again moves the key to the end.

`#t` is `KahluaUtil.len`: a binary search for a border over `0..=2*size`, then a linear walk forward. That is what decides `#t` for tables with holes, and `table.insert` / `table.remove` / `ipairs` follow from it.

`table.newarray` makes Kahlua's `KahluaArray`. It converts numeric keys to indices using Java's `Double.intValue()`, so a write to `1.75` stores the value at index `1`. A read with an invalid index returns nil. A write requires a numeric key whose converted index is positive. The length is the highest occupied index. Iteration walks from one through that index, skipping holes. The array prints as Java's `Object.toString` (`se.krka.kahlua.vm.KahluaArray@<hash>`).

Kahlua has no `next`. Its `table.pairs(t)` returns a native iterator closure holding the table and a cursor. After compaction, the cursor resumes at the first entry with a later insertion serial, even if the table has removed the last key it yielded.

## Heap and garbage collector

The `Heap` owns typed arenas: strings, tables, Lua closures, native closures, upvalues, coroutines, userdata, and loaded prototypes (each with its constants as `Value`s and its child prototypes). Freed slots go on a free list. In debug builds each reference carries a generation checked on every access, so a use after free panics instead of reading the wrong object.

Collection is stop-the-world mark and sweep. Roots: the globals table, the registry table, the per-type metatables, the main coroutine, every coroutine on the resume chain, values pinned by the host, and the current error value while unwinding. Marking is iterative (an explicit gray stack), never recursive.

A collection runs only at VM safe points: instruction boundaries where every live value is in a register or on a coroutine stack. Native functions may allocate freely and never trigger a collection while they run, except through a `Ctx` method that can run Lua and so reach a safe point: `Ctx::call`, and `Ctx::index`, `Ctx::set_index` and `Ctx::tostring`, which call a metamethod when one applies. So a native function must keep any heap reference it needs after one of those on the Lua stack (its arguments are, or it pushes the value), never only in a Rust local. A `gc_stress` setting collects at every safe point; the test suite runs with it on.

The heap counts live bytes, including frames and registers. `Lua::set_memory_limit(bytes)` makes an allocation past the limit fail with a catchable "not enough memory" error. The collector sets its next allocation threshold to twice the live heap after collection, with a minimum of 1 MiB. Popping frames and registers releases their charge immediately, so their traffic only contributes to the collection threshold when a memory limit is active. A limited state uses one live heap as its threshold, with the same minimum.

## Interpreter

The instruction set and encoding are Lua 5.1's, as Kahlua2's `KahluaThread` executes them: 6-bit opcode, 8-bit A, 9-bit B and C, 18-bit Bx, sBx biased by 131071, `RK` constants from 256. The compiler emits exactly what Kahlua's compiler emits, so a dump of a `Proto` is the bytecode Kahlua would run.

The loader can simplify short numeric functions for specific argument counts. It follows the validated bytecode through moves, varargs, bounded loops and branches on known values, retaining the arithmetic and comparisons that depend on the caller. The VM checks the argument types and the identities of any built-in functions the numeric path assumes.

The loader also recognizes a literal return in a non-vararg function with at most 32 registers. Its first instruction must be `LOADK` or a non-skipping `LOADBOOL`. The next instruction must return only the register just written.

For either shortcut, the VM can deliver a single value to a fixed-result call, an open-result call or a tail call without pushing a callee frame. It checks stack and frame space, open upvalues and the interrupt flag at the call. The VM takes the normal call path when these checks fail, a collection is due, or an instruction or memory limit is active. Each shortcut counts the original bytecode instructions it represents. The literal path counts both the load and the return.

The loader selects Rust instruction handlers and common adjacent pairs from the validated bytecode. Each handler can pass control directly to its successor within a block of up to 64 words. A slow operation resumes at its original instruction. The VM accounts for instructions actually executed and checks the interrupt flag and budget on backward jumps and calls. GC stress uses one-word blocks. A chunk loaded under a memory limit keeps its packed bytecode and decodes one word at a time.

Each coroutine owns its call frames and live register values. The VM holds the running coroutine directly and parks it in its heap slot on a switch. It transfers the outgoing and incoming live stacks separately. Each transfer copies up to 256 values or moves the backing vector for a larger stack. Lua calls, returns and tail calls use the interpreter’s frame stack. A Lua return with a fixed result count can deliver directly to a caller requesting fixed results. Closing upvalues and checking a memory limit still go through the general return path. Native-to-Lua calls (`Ctx::call` and metamethods invoked from natives) recurse to a maximum native call depth of 200, then raise "stack overflow". The Lua call depth is bounded too (Kahlua's limits; then "stack overflow"), so no Lua program can overflow the Rust stack on a thread with enough of one. The native stack footprint depends on the target, build profile and callback. `tests/stack.rs` measures the stack used at the depth limit and checks the margin on the worker thread. `kahlua::run_on_large_stack(f)` runs `f` on a thread with `kahlua::LARGE_STACK` (64 MiB) of stack, and hosts should create and drive their state inside it; the pool gives its workers the same.

A frame holds its own function value, where Kahlua keeps it on the stack at `returnBase`, and a vararg frame keeps only the arguments past its parameters, where Kahlua keeps every argument and copies the parameters up. So this stack is shorter than Kahlua's, and the limit (`Coroutine.ensureStacksize`, 1000 registers upstream) counts the difference, one slot per frame plus a vararg frame's parameters, so that a program runs out of stack exactly where Kahlua does. A native builds a result of any size over its own arguments (`Ctx::set_top`, as `unpack` and `string.byte` do with `LuaCallFrame.setTop`) rather than above them, for the same reason.

Metamethods: `__index`, `__newindex` (chained to a depth of 100 as Kahlua's `MAX_INDEX_RECURSION`), `__call`, `__add` `__sub` `__mul` `__div` `__mod` `__pow` `__unm`, `__concat`, `__len`, `__eq` `__lt` `__le`, `__tostring`, `__metatable`, and the string metatable (`("x"):upper()`). Arithmetic coerces strings with `tonumber` rules, as Kahlua's `rawTonumber`.

Function environments are Lua 5.1's: every Lua closure has an `env` table; `getfenv` / `setfenv` as Kahlua's `BaseLib`.

Errors: a runtime error carries a `Value` (usually a string `chunk:line: message`, positioned as Kahlua positions it) and a stack trace string built as Kahlua's `KahluaThread` builds `stackTrace`. `pcall` catches; `error(v, level)` raises any value. Error messages follow Kahlua's wording exactly (for example `attempted index of non-table`, `bad argument #1 to 'sub' (string expected, got nil)`), because programs compare them. That includes the messages of the Java exceptions Kahlua's own libraries let through, which `crate::java` writes site by site: the JVM's modern `class A cannot be cast to class B (A is in module ..., B is in ...)` for a failed cast, and a JEP 358 `Cannot invoke "M" because "<parameter1>" is null` for a null dereference, whose method and slot name are fixed for each Kahlua call site. A nil is a Java null, so it never fails a cast; it reaches the first method the library calls on it, which is where the message comes from.

Coroutines: `coroutine.create`, `resume`, `yield`, `status`, `running`, and `wrap` (from `stdlib.lua`), with Kahlua's semantics. A coroutine cannot yield across `pcall` (it fails with Kahlua's "Can not yield" error, as `testsuite/lua/coroutine.lua` checks), nor across a native function that called back into Lua.

The call limits are per state (`Lua::set_call_limits(frames, stack)`), defaulting to upstream's 100 frames and 1000 stack values; Project Zomboid's Kahlua allows 1000 and 3000.

Where one Kahlua behaves differently from another, the difference is a field of `Dialect`, set per state with `Lua::set_dialect` and defaulting to upstream Kahlua2. Each field is named for the behaviour, not for a game: `boxed_zero_is_positive` (a number the VM computes, by arithmetic, unary minus, the math library or `tonumber`, is never `-0`, as the game's `BoxedStaticValues` boxes it, so `1 / (0 * -1)` is `inf`; a folded constant keeps its sign), `nil_key_ignored` (a write with a nil key is dropped and `rawset` answers the table), `tolerant_date_format` (`os.date("!")` is the empty string), and `coroutine_error_halts` (an explicit error leaving a resumed coroutine uses the game’s protected-call failure paths). `kahlua_pz::profile` sets the ones the game's Kahlua shows.


The game compiler's `org.luaj.kahluafork.compiler.LexState.body` passes the current token's text to `FuncState(LexState, String)` before reading the parameter list. `LexState.llex` updates that text for identifiers and strings, and `next` can copy it from the separate lookahead token. This gives definitions their last identifier, anonymous expressions a prior identifier or string, and some functions a null name. The port records that name as UTF-16 on the prototype during compilation when `Dialect::token_function_names` is enabled. The loaded source remains the host’s `Error::chunk` and determines the original per-prototype memory charge. The Java binary format writes each prototype’s own name and inherits a parent’s name when the reader encounters a zero size. Both Java writers emit a two-byte zero for a null name even though the reader expects `size_t`. For `return function() end` with a null-named child, the game reader consumes the first two bytes of the line field as part of the name length, then reads beyond the stream in the instruction loop. The port rejects that wire layout too. A decoded chunk uses the root source as the origin of all its children. A nonzero encoded name remains explicit even when it equals its parent’s. The x86-64 budget for loading `return function() end` as `chunk.lua` is 410 additional bytes with debug generations and 398 without them. Both layouts charge two 152-byte prototype slots, four 4-byte instructions with four 4-byte line records, and the 9-byte source name once per prototype. The root closure slot and the child reference account for the 12-byte difference. `Coroutine.getStackTrace` uses the prototype name at the current instruction line. `LuaClosure.toString` uses its first instruction line when Java converts the closure to text, such as a closure returned by `__tostring`. Direct Lua `tostring(f)` formats the function by identity. The `tostring` and `decoration` recordings show these forms.

With `Dialect::java_error_messages`, `KahluaThread.pcall(int)` appends the escaping exception's class to its message. `KahluaThread.call(int)` wraps a native failure with its original class, message and the native's name, while the VM's CALL and TAILCALL invoke the native directly. A wrapped `KahluaException`, such as `pcall(error, {})`, therefore reaches the caller as a string. An unwrapped `KahluaException`, such as `pcall(function() error({}) end)`, keeps its Lua value. Coroutine handback uses the raw exception message. The message and traceback retain their UTF-16 code units when returned to Lua. Rust display fields decode those units at the host boundary. A native that changes the public message or traceback before rethrowing supplies the text the next caller sees. The exception userdata returned by `pcall` also exposes its message to the host. If the host edits that message in place, subsequent Lua formatting uses the edit. A retained error object uses the original payload charge and counts message and trace bytes in UTF-8. The `errors`, `decoration` and `coroutinehandback` probes pin those boundaries.

The game's `KahluaThread.tableget` names the index key. In `luaMainloop`, arithmetic and nil CALL errors use the closure's name. TAILCALL uses an empty nil-call message and omits the receiver from the missing `__call` message. `KahluaUtil.getArg` adds the space before `to`. The JVM supplies the classes and debug-local names for cast and null errors, including `o` in `KahluaUtil.fromDouble`, the table locals in `BaseLib.unpack` and `TableLib`, and `firstDouble` in `TableLib.concat`. The `errors`, `decoration`, `format`, `os` and `tables` probes exercise those sites. The logger in `KahluaThread.doStacktraceProper` builds Java stack elements through `LuaManager.getLuaStackStrace` and `LuaCallFrame.toStackTraceElement`. An unnamed Lua frame can replace the original exception with `Method name is null`, as the two metamethod error probes record. The logger runs on the failing frame before the catch handler pops it. When it escapes a child with no protected frame, the resumer’s continuation determines whether execution encounters a changed coroutine, a changed protected-call depth, or a missing closure after a tail resume. If the outer Lua loop can finish handback after a protected invocation has thrown, the resumer can rethrow the assertion with the child trace, as the game’s `coroutine.wrap` does. A normal return from that resumer reaches the saved-depth check. Ordinary handback can also expose a surviving Java frame with no Lua closure. The upstream `pcall` in this case returns a `NullPointerException` as its fourth result. `StringLib.findAux` and `gsub` wrap failures with a cause. The `patterns` probe distinguishes that inner wrap from the direct native call wrapper. `StringLib.contains` checks its argument count before converting either argument, as the `strings` probe records. Where Java's `Object.toString` embeds a native object's identity hash, the port takes the class from the library’s registration metadata and prints the corresponding Rust native identity. The same class metadata supplies the concrete class in upstream cast messages. The Java identity hashes and the `ipairs` iterator’s generated lambda address vary by process.

A game `SETGLOBAL` that stores a Lua closure records the interned global key on that closure. The collector keeps that key alive for the closure even when later writes remove the key from the environment. The write reuses the constant’s existing string and charge. For an existing alias in a plain environment, the VM verifies the cached field slot before replacing the value. New fields and writes through a metatable follow the usual table assignment rules. Arithmetic and nil-call errors prefer the latest name, and stack traces and Java conversion use the prototype name. Upstream Kahlua2 has no corresponding assignment in its interpreter.

## Native functions

```rust
pub type NativeFn = fn(&mut Ctx<'_>) -> Result<Ret, Error>;
```

A native function reads its arguments with `ctx.arg(n)` (1-based, `Nil` when absent), `ctx.nargs()`, and typed helpers that produce Kahlua's argument errors (`ctx.check_str(n, "sub")`, `ctx.check_number(n, "sub")`, `ctx.opt_number(n)`). It returns values with `ctx.push(v)` and then `Ok(Ret::Values(count))`, or asks the interpreter to yield with `Ok(Ret::Yield(count))`. A native closure has upvalues (`ctx.upvalue(i)`, `ctx.set_upvalue(i, v)`) for state such as the `pairs` cursor or a `Random` object. Host state that is not a Lua value goes in userdata (`Box<dyn Any + Send>`).

`Ctx` also offers: `heap()` for allocating strings and tables, `call(f, args)` to call any callable value with metamethods, `index` / `set_index` with metamethods, `tostring` with `__tostring`, `error_str`, `globals()`, `set_top` / `set_slot` for building a result over the arguments, and `poll_interrupt()`, which a native that loops over input of any size calls so the host's interrupt stops it too.

## The state

`Lua` is the embedding API: `Lua::new()` (upstream Kahlua's environment), `load(source, chunk_name)`, `load_proto` (a `Proto` compiled ahead or read from a binary chunk by `kahlua_compiler::load_binary`), `call`, `globals`, `register(name, NativeFn)`, `pin` / `unpin` for values the host keeps, `set_memory_limit`, `set_instruction_limit` / an interrupt flag (`Arc<AtomicBool>`) checked at backward jumps, at calls and in long native loops, `set_call_limits`, `set_dialect`, `gc_collect`, `gc_stress`. `Lua` is `Send`, so a worker thread can own one.

The upstream environment is set up as `J2SEPlatform.setupEnvironment` does: `_G`, `_VERSION`, `MathLib`, `BaseLib`, `RandomLib`, `StringLib`, `CoroutineLib`, `OsLib`, `TableLib`, the compiler's `loadstring`, then `stdlib.lua` (which defines `assert`, `ipairs`, `pairs`, `table.sort`, `string.len`, `string.rep`, `string.gmatch`, `math.max`, `math.min`, `math.random`, `coroutine.wrap`), then `serialize.lua`. `OsLib`'s `time` and `date` read a clock the host may replace (`Lua::set_clock`). Kahlua2 has no `os.clock`; a host that wants one registers it over the same clock.

## Tests

- `kahlua-java`: expected values are Java's own outputs.
- `kahlua-compiler`: compiled `Proto`s for small chunks against hand-checked instruction listings, plus syntax error messages.
- `kahlua`: unit tests per module, and the upstream Kahlua2 test suite (`tests/upstream/*.lua`, MIT) run through `testhelper.lua` as upstream's `Test.java` runs it, with `gc_stress` on and off: every file passes except `array.lua`, which is ignored because it exercises `UserdataArray`, a class from Kahlua2's test tree that this port leaves out.
- Differential: the probes in `tests/parity/*.lua` are run once in upstream Kahlua2 and once in the game's Kahlua on the JVM (`tools/reference/regenerate-parity-expected.sh` and `ReferenceRunner.java`), and their outputs are committed under `tests/parity/expected/`. `crates/kahlua/tests/parity.rs` (upstream profile) and `crates/kahlua-pz/tests/parity.rs` (game profile) compare kahlua-rs with them line by line through one shared harness (`tests/parity/harness.rs`). Every probe file must be registered, and a probe whose committed recording is missing fails. A record both sides print that reads differently is listed with its cause in a `KNOWN` table, a record only the reference prints in an `ABSENT` table, and an entry that no longer accounts for a difference fails its suite. Probes whose order upstream does not promise (its tables are ConcurrentHashMaps) are compared with each field's parts sorted, so every record and part is still compared. The game suite compares the complete recorded messages, including Java exception classes and function names. The game suite reports NOT RUN where no install is found. The generator keeps a recording when its reference run fails, and exits 75 when the machine guard stops it.

## Embedding API for labs

Agreed with a downstream lab that runs kahlua-rs for Project Zomboid mods. None of it is specific to one mod.

- Output: `Lua::set_output(Box<dyn FnMut(&str) + Send>)` receives `print` and Kahlua's own error output. The runtime never parses what scripts print.
- Stopping: `interrupt_handle() -> Arc<AtomicBool>`, `set_instruction_limit(Option<u64>)`, `memory_used()`, `set_memory_limit(Option<usize>)`, and call depth limits that raise Lua errors.
- Failures: `Error { kind, chunk, line, message, traceback, value }`, with message and traceback in Kahlua's wording. `pool::run` turns a panic in a worker into that worker's error.
- Static checks: `kahlua_compiler::check_syntax(source, name)`, and `kahlua_compiler::globals(&Proto)`, which lists the globals a chunk reads and writes.
- Environment: `set_global`, `remove_global`, `create_table`, `create_function`, `create_closure` (with upvalues), `register_class(name, methods)` (class metatables keyed by class name, as Kahlua's `__classmetatables`), and `create_userdata(class, Box<dyn Any + Send>)`.
- `require`: `kahlua::runner::Require::new(roots)` searches the roots in order, resolving a name with `kahlua::runner::module_path`. `kahlua_pz::Require` uses the same rule over the game's own `media/lua` folders.
- Determinism: `Clock::Real | Clock::Fixed { start, step }` serves `clock`, `os.clock` and `getTimestampMs`. `kahlua-pz` provides a seeded `ZombRand`.
- Workers: `pool::run(n, setup, script, args) -> Vec<WorkerResult { lines, error, wall_time, instructions }>` and `pool::run_streaming` (which also builds each worker's state and passes lines to a hook as they come), with N threads that share only `claim(name)`.
- Profiles: `Lua::new()` (upstream Kahlua2) and `kahlua_pz::profile(game_dir)`, which builds the game's environment and names the install it was checked against; the CLI's `--profile kahlua2|pz` chooses between them.
- The game's Kahlua as judge: `kahlua_pz::reference::command(...) -> std::process::Command` runs `tools/reference/ReferenceRunner.java` in the game's own JVM. The caller runs that command under its own machine guard.
- Minimum Rust version: 1.85, checked with that toolchain.
- The `kahlua` binary's exit codes: 0 passed, 1 a script error, 2 a limit hit (instructions, memory or interrupt), 3 a panic.
- Parity and bake-off checks each report `PASSED`, `FAILED`, `NOT RUN` or `STOPPED`. A run the machine guard stopped is `STOPPED`, never a mismatch.
