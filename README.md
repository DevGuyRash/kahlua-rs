# kahlua-rs

kahlua-rs is an unofficial Rust port of [Kahlua2](https://github.com/krka/kahlua2), the Lua 5.1 virtual machine for Java that Project Zomboid embeds. It runs the same programs with the same results as Kahlua2, and adds what a Rust embedding does better: a tracing garbage collector, deterministic table order and math, memory, instruction and call-depth limits that raise catchable errors, an interrupt flag, worker threads that each own an interpreter, and no `unsafe` code.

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

With `--profile pz`, an explicit `--game` path takes precedence. Otherwise Kahlua checks `KAHLUA_PZ_GAME_DIR`, the default Steam install folders, and libraries registered by Steam under those locations.

`--instructions` sets a VM instruction budget per worker. `--deadline` requests interruption after a shared wall-clock budget. While scripts run, both limits are cooperative rather than exact cutoffs. The instruction count reported by `--stats` reflects the VM's accounting for the script, not all the work done by the host.

`kahlua --help` lists every option. A run reports the highest worker result code: 0 when the script returned, 1 when it raised, 2 when a limit stopped it, and 3 when a worker panicked or could not start. Unreadable script files exit 1; invalid arguments exit 64.

## Fidelity

Kahlua2's own test suite runs against the port (`crates/kahlua/tests/upstream.rs`). The compiler's output is compared instruction by instruction with `luac5.1` and with listings from Kahlua2's own compiler. Numeric functions are compared bit for bit with the JDK. Parity probes in `tests/parity` are compared line by line with what upstream Kahlua2 and the game's Kahlua print when run on the JVM (`tools/reference`).

An earlier benchmark ran 54 ZedWatch scenarios for ten seeded rounds each. With the game's profile, kahlua-rs matched the game's outcomes in all 54 scenarios and its fingerprints in 53. The table gives elapsed times from that run. [Historical timings](https://github.com/DevGuyRash/kahlua-rs/commit/f1d2d535f4067949ff02964e331521a3e20c3f86)

| Runtime | Fingerprints matching the game's Kahlua | One worker | Two workers |
|---|---|---|---|
| The game's Kahlua on HotSpot | 54 of 54 | 2438 s | 1398 s |
| kahlua-rs | 53 of 54 | 704 s | 372 s |
| LuaJIT 2.1 | 16 of 54 | 229 s | |

The differing kahlua-rs fingerprint came from a scenario that uses `sin`, `cos`, `exp` and `^`, where HotSpot's intrinsics and `StrictMath` can disagree in the last bit. LuaJIT orders a sort's equal elements differently and computes its math differently, so most of its fingerprints differed and three scenarios ended differently.

At `745b170`, a one-worker comparison used ten rounds of `sprinter-behind`. Every runtime produced the game's fingerprint and made the same 1,000 decisions. Across seven fresh CLI runs per configuration, median elapsed time was 2.319 s for the regular kahlua-rs release and 2.150 s for a profile-guided build trained on other scenarios. LuaJIT took 0.970 s with tracing enabled and 0.981 s with `-joff`.

The port departs from Kahlua2 on purpose in a few places, each documented where it happens:

- **Table order:** tables iterate in insertion order. Upstream's order is unspecified, and the game's Kahlua iterates in insertion order too.
- **Math:** math is `StrictMath` everywhere. HotSpot's `Math` may differ from it in the last bit for `sin`, `cos`, `tan`, `exp`, `log`, `log10` and `pow`.
- **Time:** the time zone is UTC.
- **Crashes:** inputs that crash, hang or exhaust Kahlua2's JVM raise Lua errors instead.

## Develop

The workspace has no external crate dependencies and can build offline with an installed Rust 1.85 or newer toolchain. With rustup, plain `cargo` selects the [pinned development toolchain](rust-toolchain.toml), which may trigger a download before Cargo handles `--offline`. To build offline without the pinned toolchain, choose an installed compatible toolchain from `rustup toolchain list`. For example, if `1.85.1` is listed:

```sh
cargo +1.85.1 build --workspace --release --locked --offline
```

For development checks, use the pinned toolchain and its components:

```sh
cargo test --workspace
KAHLUA_GC_STRESS=1 cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

### Build for a particular workload

The usual release build is `cargo build --release`. On a Unix host, `tools/build-pgo.sh` can train a release on the Lua programs you expect to run. It builds an instrumented CLI, sets `KAHLUA_BIN` to its absolute path for your training command, and rebuilds the CLI with the resulting profile. Install the matching LLVM tool with `rustup component add llvm-tools-preview`, or set `LLVM_PROFDATA` to its executable. For example, this runs the checked-in sorting probe as the training command:

```sh
tools/build-pgo.sh sh -c '"$KAHLUA_BIN" run "$1" >/dev/null' sh tests/parity/sort.lua
target/pgo-release/kahlua -e 'print(6 * 7)'
```

To run this helper with a different installed rustup toolchain, set `RUSTUP_TOOLCHAIN` for the command and use `llvm-profdata` that matches that toolchain's compiler.

Choose training inputs that exercise your workload, then compare the result with a regular release on different inputs. The script accepts a command and its arguments, so one training command can run several programs. It prints the resulting path under `$CARGO_TARGET_DIR/pgo-release` (default `target/pgo-release`).

## License

MIT, for this port. Kahlua2's notice, and the notices of LuaJ, Lua 5.1 and fdlibm, are in [NOTICE](NOTICE).
