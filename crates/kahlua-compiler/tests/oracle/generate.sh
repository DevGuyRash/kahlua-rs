#!/usr/bin/env bash
# Make the Kahlua2 reference listings in this directory again, by running Kahlua2's own compiler on the JVM.
#
#   KAHLUA_SRC=<a checkout of krka/kahlua2> tests/oracle/generate.sh
#
# or, if Kahlua2 is already built,
#
#   KAHLUA_CLASSES=<the classes directory> tests/oracle/generate.sh
#
# Set JAVA to a wrapper (kahlua-rs's `kjava`) to run the JVM under the machine's limits. The labels must match the
# ones `tests/kahlua_reference.rs` derives from the same directories.
set -euo pipefail

here=$(cd -- "$(dirname -- "$0")" && pwd)
crate=$(cd -- "$here/../.." && pwd)
root=$(cd -- "$crate/../.." && pwd)
java=${JAVA:-java}
javac=${JAVAC:-javac}
work=${TMPDIR:-/tmp}/kahlua-oracle.$$

if [ -z "${KAHLUA_CLASSES:-}" ]; then
  : "${KAHLUA_SRC:?set KAHLUA_CLASSES or KAHLUA_SRC}"
  KAHLUA_CLASSES=$work/kahlua
  mkdir -p "$KAHLUA_CLASSES"
  find "$KAHLUA_SRC/core/src" "$KAHLUA_SRC/j2se/src" -name '*.java' > "$work.sources"
  $javac --release 21 -nowarn -proc:none -d "$KAHLUA_CLASSES" @"$work.sources"
fi

mkdir -p "$work/oracle"
$javac -nowarn -proc:none -cp "$KAHLUA_CLASSES" -d "$work/oracle" "$here/CompilerOracle.java"

args=()
for f in "$root"/tests/upstream/*.lua; do args+=("up-$(basename "$f" .lua)=$f"); done
for f in "$here"/../snippets/*.lua; do args+=("snip-$(basename "$f" .lua)=$f"); done
for f in "$here"/../snippets/bad/*.lua; do args+=("bad-$(basename "$f" .lua)=$f"); done
args+=("lib-stdlib=$root/crates/kahlua/src/stdlib.lua")
args+=("lib-serialize=$root/crates/kahlua/src/serialize.lua")

$java -cp "$work/oracle:$KAHLUA_CLASSES" CompilerOracle "$here" "${args[@]}"
rm -rf "$work" "$work.sources"
