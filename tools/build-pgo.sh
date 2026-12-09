#!/usr/bin/env bash
set -euo pipefail

if (( $# == 0 )); then
    echo 'usage: tools/build-pgo.sh TRAINING_COMMAND [ARG ...]' >&2
    echo 'The training command receives the instrumented CLI in the KAHLUA_BIN environment variable.' >&2
    exit 64
fi

repo=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
out=${CARGO_TARGET_DIR:-"$repo/target"}/pgo-release
mkdir -p -- "$out"
out=$(CDPATH= cd -- "$out" && pwd -P)
if [[ -d "$out/kahlua" ]]; then
    echo "Expected an output file at $out/kahlua, found a directory." >&2
    exit 1
fi
scratch=$(mktemp -d "$out/.build.XXXXXXXX")
cleanup_paths=("$scratch")
trap 'rm -rf -- "${cleanup_paths[@]}"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
profiles_dir="$scratch/raw"
if [[ "$profiles_dir" == *%* ]]; then
    # LLVM interprets percent signs throughout its profile filename, even in parent directories.
    # Keep the build beside the destination, but use an absolute, literal path for the raw profiles.
    temp_root=${TMPDIR:-/tmp}
    if [[ "$temp_root" != /* || "$temp_root" == *%* ]]; then
        temp_root=/tmp
    fi
    profiles_dir=$(mktemp -d "${temp_root%/}/kahlua-pgo-raw.XXXXXXXX")
    cleanup_paths+=("$profiles_dir")
else
    mkdir "$profiles_dir"
fi

# Cargo gives build scripts the effective target flags after resolving config and environment.
mkdir "$scratch/probe"
cat > "$scratch/probe/Cargo.toml" <<'TOML'
[workspace]
[package]
name = "kahlua-pgo-config"
version = "0.0.0"
edition = "2021"
[lib]
path = "lib.rs"
TOML
touch "$scratch/probe/lib.rs"
cat > "$scratch/probe/build.rs" <<'RUST'
fn main() {
    let mut flags = std::env::var_os("CARGO_ENCODED_RUSTFLAGS").unwrap();
    flags.push("\0");
    std::fs::write("rustflags", flags.as_encoded_bytes()).unwrap();
}
RUST
probe() (
    cd -- "$repo"
    cargo rustc --quiet --release --offline --manifest-path "$scratch/probe/Cargo.toml" \
        --target-dir "$scratch/cargo" "$@"
)
cargo_host=$(cd -- "$repo" && cargo -vV | sed -n 's/^host: //p')
version=$(probe --target "$cargo_host" -- -vV)
host=$(sed -n 's/^host: //p' <<< "$version")
llvm=$(sed -n 's/^LLVM version: //p' <<< "$version")
sysroot=$(probe --target "$host" -- --print sysroot)
IFS= read -r -d '' flags < "$scratch/probe/rustflags"
profdata=${LLVM_PROFDATA:-"$sysroot/lib/rustlib/$host/bin/llvm-profdata"}
if ! tool_version=$("$profdata" --version); then
    echo "Install llvm-tools-preview with rustup, or set LLVM_PROFDATA to llvm-profdata from LLVM $llvm." >&2
    exit 1
fi
if [[ $(sed -n 's/.*LLVM version \([0-9.]*\).*/\1/p' <<< "$tool_version") != "$llvm" ]]; then
    echo "This rustc uses LLVM $llvm. Set LLVM_PROFDATA to the matching llvm-profdata." >&2
    exit 1
fi
build() (
    cd -- "$repo"
    CARGO_ENCODED_RUSTFLAGS="${flags:+$flags$'\x1f'}$1" cargo build --release --workspace --locked --offline \
        --target "$host" --target-dir "$scratch/cargo"
)

build "-Cprofile-generate=$profiles_dir"
binary="$scratch/cargo/$host/release/kahlua"
KAHLUA_BIN="$binary" LLVM_PROFILE_FILE="$profiles_dir/%m-%p.profraw" "$@"
profiles=("$profiles_dir"/*.profraw)
if [[ ! -s ${profiles[0]} ]]; then
    echo 'Training produced no profile. Run the CLI named by KAHLUA_BIN and wait for it to exit.' >&2
    exit 1
fi
"$profdata" merge "$profiles_dir" -o "$scratch/merged.profdata"
build "-Cprofile-use=$scratch/merged.profdata"
mv -f -- "$binary" "$out/kahlua"
printf '%s\n' "$out/kahlua"
