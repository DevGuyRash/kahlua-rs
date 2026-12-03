#!/usr/bin/env bash
set -euo pipefail

if (( $# == 0 )); then
    echo 'usage: tools/build-pgo.sh TRAINING_COMMAND [ARG ...]' >&2
    echo 'The training command receives the instrumented CLI in the KAHLUA_BIN environment variable.' >&2
    exit 64
fi

repo=$(cd -- "$(dirname -- "$0")/.." && pwd -P)
compiler=${RUSTC:-${CARGO_BUILD_RUSTC:-rustc}}
version=$(cd -- "$repo" && "$compiler" -vV)
host=$(sed -n 's/^host: //p' <<< "$version")
llvm=$(sed -n 's/^LLVM version: //p' <<< "$version")
sysroot=$(cd -- "$repo" && "$compiler" --print sysroot)
profdata=${LLVM_PROFDATA:-"$sysroot/lib/rustlib/$host/bin/llvm-profdata"}
if ! tool_version=$("$profdata" --version); then
    echo "Install llvm-tools-preview with rustup, or set LLVM_PROFDATA to llvm-profdata from LLVM $llvm." >&2
    exit 1
fi
if [[ $(sed -n 's/.*LLVM version \([0-9.]*\).*/\1/p' <<< "$tool_version") != "$llvm" ]]; then
    echo "This rustc uses LLVM $llvm. Set LLVM_PROFDATA to the matching llvm-profdata." >&2
    exit 1
fi

out=${CARGO_TARGET_DIR:-"$repo/target"}/pgo-release
mkdir -p -- "$out"
out=$(cd -- "$out" && pwd -P)
if [[ -d "$out/kahlua" ]]; then
    echo "Expected an output file at $out/kahlua, found a directory." >&2
    exit 1
fi
scratch=$(mktemp -d "$out/.build.XXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir "$scratch/raw"

# Cargo uses the unit separator between encoded flags, so the profile path can contain spaces.
sep=$'\x1f'
flags=${CARGO_ENCODED_RUSTFLAGS:+$CARGO_ENCODED_RUSTFLAGS$sep}
if [[ ! ${CARGO_ENCODED_RUSTFLAGS+x} && -n ${RUSTFLAGS:-} ]]; then
    read -r -d '' -a words <<< "$RUSTFLAGS" || :
    if (( ${#words[@]} )); then printf -v flags '%s\x1f' "${words[@]}"; fi
fi
build() (
    cd -- "$repo"
    RUSTC="$compiler" CARGO_ENCODED_RUSTFLAGS="$flags$1" cargo build --release --workspace --locked --offline \
        --target "$host" --target-dir "$scratch/cargo"
)

build "-Cprofile-generate=$scratch/raw"
binary="$scratch/cargo/$host/release/kahlua"
KAHLUA_BIN="$binary" LLVM_PROFILE_FILE="$scratch/raw/%m-%p.profraw" "$@"
profiles=("$scratch"/raw/*.profraw)
if [[ ! -s ${profiles[0]} ]]; then
    echo 'Training produced no profile. Run the CLI named by KAHLUA_BIN and wait for it to exit.' >&2
    exit 1
fi
"$profdata" merge "$scratch/raw" -o "$scratch/merged.profdata"
build "-Cprofile-use=$scratch/merged.profdata"
mv -f -- "$binary" "$out/kahlua"
printf '%s\n' "$out/kahlua"
