#!/usr/bin/env bash
set -euo pipefail

repo=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
CDPATH= cd -P -- "$scratch"
scratch=$PWD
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

# A literal percent in the output path is not an LLVM filename placeholder.
# Keep the caller's cwd and CDPATH/TMPDIR available to the training command.
mkdir "$scratch/temp%p"
cat > train.sh <<'SH'
#!/bin/sh
set -eu
test "$PWD" = "$1"
test "$CDPATH" = .
test "$TMPDIR" = "$1/temp%p"
test "$("$KAHLUA_BIN")" = 42
profile_dir=${LLVM_PROFILE_FILE%/*}
set -- "$profile_dir"/*.profraw
test -s "$1"
printf '%s\n' "$profile_dir" > profiles.path
exit "${FAIL_TRAINING:-0}"
SH
binary=$(CDPATH=. TMPDIR="$scratch/temp%p" CARGO_TARGET_DIR='build%p' tools/build-pgo.sh sh ./train.sh "$scratch")
[[ "$binary" == "$scratch/build%p/pgo-release/kahlua" ]]
[[ $(LLVM_PROFILE_FILE="$scratch/unexpected-alias.profraw" "$binary") == 42 ]]
[[ ! -e "$scratch/unexpected-alias.profraw" ]]
leftover=$(find "$scratch" -name '*.profraw' -print)
[[ -z $leftover ]]

profile_dir=$(cat profiles.path)
[[ -n $profile_dir && ! -e $profile_dir ]]
cp "$binary" previous-executable
status=0
CDPATH=. TMPDIR="$scratch/temp%p" CARGO_TARGET_DIR='build%p' FAIL_TRAINING=17 \
    tools/build-pgo.sh sh ./train.sh "$scratch" || status=$?
[[ "$status" == 17 ]]
cmp -s "$binary" previous-executable
profile_dir=$(cat profiles.path)
[[ -n $profile_dir && ! -e $profile_dir ]]
leftover=$(find "$scratch/build%p/pgo-release" -name '.build.*' -print)
[[ -z $leftover ]]
