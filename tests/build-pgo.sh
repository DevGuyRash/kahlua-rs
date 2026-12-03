#!/usr/bin/env bash
set -euo pipefail

repo=$(cd -- "$(dirname -- "$0")/.." && pwd -P)
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
cd -- "$scratch"
mkdir tools src .cargo
cp "$repo/tools/build-pgo.sh" tools/
cp "$repo/rust-toolchain.toml" .

cat > Cargo.toml <<'TOML'
[package]
name = "kahlua"
version = "0.0.0"
edition = "2021"
TOML
cat > .cargo/config.toml <<'TOML'
[build]
rustc = "./configured-rustc"
[target.'cfg(unix)']
rustflags = ["--cfg", 'pgo_fixture="two words"']
TOML
cat > configured-rustc <<'SH'
#!/bin/sh
exec rustc "$@" --cfg pgo_configured_compiler
SH
chmod +x configured-rustc
cat > src/main.rs <<'RUST'
#![allow(unexpected_cfgs)]
#[cfg(not(pgo_configured_compiler))]
compile_error!("Cargo's configured compiler was bypassed");
#[cfg(not(pgo_fixture = "two words"))]
compile_error!("Cargo's target flag was lost or split");
fn main() {
    println!("42");
}
RUST

unset RUSTC CARGO_BUILD_RUSTC RUSTFLAGS CARGO_ENCODED_RUSTFLAGS
export CARGO_TARGET_DIR="$scratch/build with spaces"
cargo generate-lockfile --offline
# shellcheck disable=SC2016 # The training shell receives KAHLUA_BIN from the build helper.
binary=$(tools/build-pgo.sh sh -c '"$KAHLUA_BIN" >/dev/null')
[[ "$binary" == "$CARGO_TARGET_DIR/pgo-release/kahlua" ]]
[[ $(LLVM_PROFILE_FILE="$scratch/unexpected.profraw" "$binary") == 42 ]]
[[ ! -e "$scratch/unexpected.profraw" ]]
