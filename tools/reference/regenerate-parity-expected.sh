#!/usr/bin/env bash
# Regenerates tests/parity/expected/<probe>.kahlua2.txt and <probe>.pz.txt: every probe's output from the two
# real Kahluas, which are the oracle the Rust parity tests compare against. Nothing here reads kahlua-rs.
#
#   UPSTREAM_CP=<classpath> GAME_DIR=<install> tools/reference/regenerate-parity-expected.sh [probe ...]
#
#   UPSTREAM_CP  a classpath holding upstream Kahlua2's classes and its resources (stdlib.lbc, serialize.lua).
#   GAME_DIR     a Project Zomboid install: the folder holding projectzomboid.jar and stdlib.lua.
#   JAVA, JAVAC  the JDK that builds both runners and runs upstream (default: java, javac).
#   GAME_JAVA    the runtime the game's probes run on (default: the install's own jre64/bin/java). The game ships
#                its own Java, and its library (Unicode data, calendar, number formatting) is part of what the
#                game answers, so a recording made on another Java is not the game's.
#   WRAP         a command prefix for every JVM run, for a machine that guards them (default: none).
#   PROBES       probes to regenerate (default: every tests/parity/*.lua), also takeable as arguments.
#
# Either reference may be left out: without UPSTREAM_CP no .kahlua2.txt is written, without GAME_DIR no .pz.txt.
# Compare upstream output in a disposable checkout before replacing recordings; see docs/architecture.md#tests.
# Both runs are made in UTC, so a recorded local-time line is Kahlua's answer and not the machine's zone.
# A probe that ends in a Lua error prints `REFERENCE ERROR ...` and exits 1; that is part of its output.
set -u -o pipefail
export TZ=UTC

root=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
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
failed=0

generate() {
	local name=$1 classpath=$2 suffix=$3 directory=$4 release=$5 runtime=$6
	mkdir -p "$work/$name"
	local probe script out code
	run "$javac" --release "$release" -nowarn -proc:none -cp "$classpath" -d "$work/$name" "$runner"
	code=$?
	if [ $code -eq 75 ]; then
		echo "$name: the machine guard stopped the compile; keeping every recording that was there" >&2
		return 75
	elif [ $code -ne 0 ]; then
		echo "$name: the reference runner did not compile against $classpath" >&2
		return 1
	fi
	for probe in "${probes[@]}"; do
		script=$root/tests/parity/$probe.lua
		if [ ! -f "$script" ]; then
			echo "no such probe: $probe" >&2
			return 1
		fi
		out=$expected/$probe.$suffix.txt
		(cd "$directory" && run "$runtime" -Duser.timezone=UTC -cp "$work/$name:$classpath" ReferenceRunner "$script") \
			>"$out.new" 2>"$out.err"
		code=$?
		if [ $code -eq 75 ]; then
			echo "$name $probe: the machine guard stopped the run; keeping what was there" >&2
			rm -f "$out.new" "$out.err"
			stopped=75
			continue
		fi
		# A finished reference run exits 0, or 1 after printing REFERENCE ERROR for a probe that raised an error.
		# Anything else (no JVM, a killed or crashed run, nothing printed) is no recording: keep the old one.
		if [ ! -s "$out.new" ] || { [ $code -ne 0 ] && { [ $code -ne 1 ] || ! grep -q '^REFERENCE ERROR ' "$out.new"; }; }; then
			echo "$name $probe: the run failed (exit $code); keeping what was there" >&2
			sed 's/^/    /' "$out.err" >&2
			rm -f "$out.new" "$out.err"
			failed=1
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
# Whether a reference's generation stopped on the guard (75: keep going, report it at the end) or failed.
settle() {
	case $1 in
	0) ;;
	75) stopped=75 ;;
	*) exit 1 ;;
	esac
}
if [ -n "${UPSTREAM_CP:-}" ]; then
	upstream_cp=$UPSTREAM_CP
	case $OSTYPE in
		msys*|cygwin*|win32*) ;; # Leave non-POSIX classpath formats unchanged.
		*)
			# Java resolves relative entries (including empty ones) against its cwd.
			# Anchor them to the caller before running the JVM from the source root.
			upstream_cp=
			remaining=$UPSTREAM_CP
			while :; do
				entry=${remaining%%:*}
				[[ $entry = /* ]] || entry=$PWD${entry:+/$entry}
				upstream_cp+=$entry
				[[ $remaining = *:* ]] || break
				upstream_cp+=:
				remaining=${remaining#*:}
			done
			;;
	esac
	generate upstream "$upstream_cp" kahlua2 "$root" "${UPSTREAM_RELEASE:-11}" "$java"
	settle $?
fi
absolute_game_path() {
	# MSYS and Cygwin also accept fully qualified Windows paths.
	[[ $1 = /* ]] ||
		{ [[ $OSTYPE = msys* || $OSTYPE = cygwin* ]] && [[ $1 = [A-Za-z]:[/\\]* || $1 = \\\\* ]]; }
}
if [ -n "${GAME_DIR:-}" ]; then
	# Resolve caller-relative paths before changing to the game's working directory.
	game_dir=$GAME_DIR
	absolute_game_path "$game_dir" || game_dir=$PWD/$game_dir
	game_java=${GAME_JAVA:-$game_dir/jre64/bin/java}
	absolute_game_path "$game_java" || game_java=$PWD/$game_java
	if [ ! -x "$game_java" ]; then
		echo "no game runtime at $game_java: set GAME_JAVA to the java the game ships with" >&2
		exit 2
	fi
	# The game's Kahlua reads its own stdlib from the working directory, so the run is made in the install.
	generate game "$game_dir/projectzomboid.jar" pz "$game_dir" "${GAME_RELEASE:-25}" "$game_java"
	settle $?
fi
if [ $failed -ne 0 ]; then
	exit 1
fi
exit $stopped
