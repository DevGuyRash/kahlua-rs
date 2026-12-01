# kahlua-rs

kahlua-rs is an unofficial Rust port of [Kahlua2](https://github.com/krka/kahlua2), the Lua 5.1 virtual machine for Java that Project Zomboid embeds. It runs the same programs with the same results as Kahlua2, and adds what a Rust embedding does better: a tracing garbage collector, deterministic table order and math, memory, instruction and call-depth limits that raise catchable errors, an interrupt flag, worker threads that each own an interpreter, and a JIT tier that compiles hot functions to machine code with Cranelift while giving the same results, instruction counts and errors as the interpreter.

It is not affiliated with Kahlua2's author, with LuaJ, with Lua.org or with The Indie Stone. See [NOTICE](NOTICE).

## Crates

| Crate | What it is |
|---|---|
| `kahlua` | The virtual machine, the garbage collector, the standard library (base, string, table, math, os, coroutine, random, Kahlua's `stdlib.lua` and `serialize.lua`), the embedding API, a runner's globals (`require`, `ARGS`, `clock`, `claim`) and the worker pool |
| `kahlua-compiler` | Kahlua2's compiler (its LuaJ-derived lexer, parser and code generator), Lua 5.1 binary chunks, syntax checks, and the globals a chunk reads and writes |
| `kahlua-java` | Java-compatible numerics: `Double.toString`, `Double.valueOf`, `Integer.parseInt`, `java.util.Random` and `StrictMath` (fdlibm) |
| `kahlua-pz` | Project Zomboid's Kahlua: the game's own `stdlib.lua` read from a local install, the natives and limits the game's Kahlua has, `require` over the game's folders, and the command that runs the game's real Kahlua for comparison |
| `kahlua-cli` | The `kahlua` command |

## Use

From Rust:

```rust
let mut lua = kahlua::Lua::new();
let chunk = lua.load("return 6 * 7", "example")?;
let results = lua.call(chunk, &[])?;
```

`Lua::new()` gives Kahlua2's environment. `kahlua_pz::profile(game_dir)` gives Project Zomboid's. `docs/architecture.md` describes the whole API, including output capture, limits, host classes and objects, and the worker pool.

From the command line:

```sh
kahlua run script.lua --root mods --root tests -- arg1 arg2
kahlua run script.lua --workers 8 --deadline 30 --instructions 1000000000
kahlua run script.lua --profile pz --game /path/to/ProjectZomboid
kahlua -e 'print(6 * 7)'
```

`kahlua --help` lists every option. A worker exits 0 when the script returned, 1 when it raised, 2 when a limit stopped it, and 3 when it panicked.

## Fidelity

Kahlua2's own test suite runs against the port (`crates/kahlua/tests/upstream.rs`). The compiler's output is compared instruction by instruction with `luac5.1` and with listings from Kahlua2's own compiler. Numeric functions are compared bit for bit with the JDK. Parity probes in `tests/parity` are compared line by line with what upstream Kahlua2 and the game's Kahlua print when run on the JVM (`tools/reference`).

On a real workload, a 54-scenario hermetic simulation written for Project Zomboid (ten seeded rounds each, every round fingerprinted), kahlua-rs with the game's profile gives the same fingerprint as the game's own Kahlua in 53 scenarios and the same outcome in all 54:

| Runtime | Fingerprints matching the game's Kahlua | One worker | Two workers |
|---|---|---|---|
| The game's Kahlua on HotSpot | 54 of 54 | 2438 s | 1398 s |
| kahlua-rs | 53 of 54 | about 1700 s | 891 s |
| LuaJIT 2.1 | 16 of 54 | 214 s | |

The one difference is a scenario that leans on `sin`, `cos`, `exp` and `^`, where HotSpot's intrinsics and `StrictMath` can disagree in the last bit. LuaJIT orders a sort's equal elements differently and computes its math differently, so most of its fingerprints differ and three scenarios end differently. LuaJIT is still several times faster; closing that gap is the work in progress.

The port departs from Kahlua2 on purpose in a few places, each documented where it happens:

- **Table order:** tables iterate in insertion order. Upstream's order is unspecified, and the game's Kahlua iterates in insertion order too.
- **Math:** math is `StrictMath` everywhere. HotSpot's `Math` may differ from it in the last bit for `sin`, `cos`, `tan`, `exp`, `log`, `log10` and `pow`.
- **Time:** the time zone is UTC.
- **Crashes:** inputs that crash, hang or exhaust Kahlua2's JVM raise Lua errors instead.

## Develop

Rust 1.96 or newer is required. The JIT tier ([docs/jit.md](docs/jit.md)) is the `kahlua` crate's default feature `jit` and brings in Cranelift; with `default-features = false` the workspace has no dependencies outside itself and no `unsafe` code. Check a change with:

```sh
cargo test --workspace
KAHLUA_JIT=eager cargo test --workspace
KAHLUA_GC_STRESS=1 cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

## License

MIT, for this port. Kahlua2's notice, and the notices of LuaJ, Lua 5.1 and fdlibm, are in [NOTICE](NOTICE).
