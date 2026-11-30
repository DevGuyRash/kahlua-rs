#!/usr/bin/env bash
# Regenerates tests/parity/expected/<probe>.kahlua2.txt and <probe>.pz.txt: every probe's output from the two
# real Kahluas, which are the oracle the Rust parity tests compare against. Nothing here reads kahlua-rs.
#
#   UPSTREAM_CP=<classpath> GAME_DIR=<install> tools/reference/regenerate-parity-expected.sh [probe ...]
#
#   UPSTREAM_CP  a classpath holding upstream Kahlua2's classes and its resources (stdlib.lbc, serialize.lua).
#   GAME_DIR     a Project Zomboid install: the folder holding projectzomboid.jar and stdlib.lua.
#   JAVA, JAVAC  the JDK to build and run with (default: java, javac).
#   WRAP         a command prefix for every JVM run, for a machine that guards them (default: none).
#   PROBES       probes to regenerate (default: every tests/parity/*.lua), also takeable as arguments.
#
# Either reference may be left out: without UPSTREAM_CP no .kahlua2.txt is written, without GAME_DIR no .pz.txt.
# Both runs are made in UTC, so a recorded local-time line is Kahlua's answer and not the machine's zone.
# A probe that ends in a Lua error prints `REFERENCE ERROR ...` and exits 1; that is part of its output.
set -u -o pipefail
export TZ=UTC

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
expected=$root/tests/parity/expected
runner=$root/tools/reference/ReferenceRunner.java
java=${JAVA:-java}
javac=${JAVAC:-javac}
wrap=${WRAP:-}
mkdir -p "$expected"

probes=("$@")
if [ ${#probes[@]} -eq 0 ]; then
	read -r -a probes <<<"${PROBES:-}"
fi
if [ ${#probes[@]} -eq 0 ]; then
	for file in "$root"/tests/parity/*.lua; do
		probes+=("$(basename "$file" .lua)")
	done
fi

# A JVM run under the caller's guard. Exit status 75 is the guard's own "not run": never a result.
run() {
	if [ -n "$wrap" ]; then
		$wrap "$@"
	else
		"$@"
	fi
}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
stopped=0

generate() {
	local name=$1 classpath=$2 suffix=$3 directory=$4 release=$5
	mkdir -p "$work/$name"
	if ! run "$javac" --release "$release" -nowarn -proc:none -cp "$classpath" -d "$work/$name" "$runner"; then
		echo "$name: the reference runner did not compile against $classpath" >&2
		return 1
	fi
	local probe script out code
	for probe in "${probes[@]}"; do
		script=$root/tests/parity/$probe.lua
		if [ ! -f "$script" ]; then
			echo "no such probe: $probe" >&2
			return 1
		fi
		out=$expected/$probe.$suffix.txt
		(cd "$directory" && run "$java" -Duser.timezone=UTC -cp "$work/$name:$classpath" ReferenceRunner "$script") \
			>"$out.new" 2>"$out.err"
		code=$?
		if [ $code -eq 75 ]; then
			echo "$name $probe: the machine guard stopped the run; keeping what was there" >&2
			rm -f "$out.new" "$out.err"
			stopped=75
			continue
		fi
		if [ -s "$out.err" ]; then
			echo "$name $probe: wrote to stderr:" >&2
			sed 's/^/    /' "$out.err" >&2
		fi
		rm -f "$out.err"
		mv "$out.new" "$out"
		echo "$name $probe: $(wc -l <"$out") lines, exit $code"
	done
}

if [ -z "${UPSTREAM_CP:-}${GAME_DIR:-}" ]; then
	echo "set UPSTREAM_CP and/or GAME_DIR: nothing to generate" >&2
	exit 2
fi
if [ -n "${UPSTREAM_CP:-}" ]; then
	generate upstream "$UPSTREAM_CP" kahlua2 "$root" "${UPSTREAM_RELEASE:-11}" || exit 1
fi
if [ -n "${GAME_DIR:-}" ]; then
	# The game's Kahlua reads its own stdlib from the working directory, so the run is made in the install.
	generate game "$GAME_DIR/projectzomboid.jar" pz "$GAME_DIR" "${GAME_RELEASE:-25}" || exit 1
fi
exit $stopped
