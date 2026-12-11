"""Qualify real Kahlua CLI status/stdout with a regular or readerless stderr pipe."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


PROBE_LINE = "print('proof:result')"
FINITE_LOOP = """print('proof:before-limit')
local n = 0
for i = 1, 4096 do n = n + i end
if n > 0 then print('proof:past-limit') end
"""
# (case, Lua, args, ordinary status, exact stdout, ordinary diagnostic tokens)
CASES = (
    ("no-diagnostic", PROBE_LINE, (), 0, b"proof:result\n", ()),
    ("stats", PROBE_LINE, ("--stats",), 0, b"proof:result\n",
     (b"kahlua: worker 0:", b"instructions")),
    ("workers", PROBE_LINE, ("--workers", "2"), 0, b"proof:result\n" * 2,
     (b"2 workers", b"kahlua: worker 0\n", b"kahlua: worker 1\n")),
    ("script-error", "print('proof:before-error')\nerror('proof:ordinary Lua error')",
     (), 1, b"proof:before-error\n", (b"proof:ordinary Lua error",)),
    ("finite-loop-no-limit", FINITE_LOOP, (), 0, b"proof:before-limit\nproof:past-limit\n", ()),
    ("instruction-limit", FINITE_LOOP, ("--instructions", "1000"), 2,
     b"proof:before-limit\n", (b"instruction limit exceeded",)),
)


def run(binary, chunk, options, scratch, env, readerless):
    args = [str(binary), "-e", chunk, "--profile", "kahlua2", *options]
    settings = dict(stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, cwd=scratch,
                    env=env, timeout=10, check=False)
    if not readerless:
        return subprocess.run(args, stderr=subprocess.PIPE, **settings)
    read_fd, write_fd = os.pipe()
    os.close(read_fd)  # No reader exists when subprocess duplicates the write end onto fd 2.
    try:
        return subprocess.run(args, stderr=write_fd, **settings)
    finally:
        os.close(write_fd)


def record(case, readerless, result):
    print(json.dumps({
        "case": case,
        "stderr_sink": "pipe-without-reader" if readerless else "captured-pipe",
        "observed_exit": result.returncode,
        "stdout": result.stdout.decode("utf-8", "backslashreplace"),
        "stderr": None if result.stderr is None else result.stderr.decode("utf-8", "backslashreplace"),
    }), flush=True)


def prove(binary, scratch):
    home = scratch / "home"
    home.mkdir()
    env = {
        "HOME": str(home),
        "XDG_CACHE_HOME": str(home / "cache"),
        "XDG_CONFIG_HOME": str(home / "config"),
        "XDG_DATA_HOME": str(home / "data"),
        "XDG_STATE_HOME": str(home / "state"),
        "TMPDIR": str(scratch),
        "PATH": os.defpath,
        "LC_ALL": "C",
        "RUST_BACKTRACE": "0",
    }
    invalid_controls, differences = [], []
    for name, chunk, options, code, stdout, diagnostic in CASES:
        ordinary = run(binary, chunk, options, scratch, env, readerless=False)
        record(name, False, ordinary)
        if ((ordinary.returncode, ordinary.stdout) != (code, stdout)
                or not all(token in ordinary.stderr for token in diagnostic)
                or (not diagnostic and ordinary.stderr)):
            invalid_controls.append(name)
            continue
        broken = run(binary, chunk, options, scratch, env, readerless=True)
        record(name, True, broken)
        if (broken.returncode, broken.stdout) != (ordinary.returncode, ordinary.stdout):
            differences.append(name)
    if invalid_controls:
        print("INCONCLUSIVE: open-stderr controls did not qualify: " + ", ".join(invalid_controls))
        return 2
    if differences:
        print("REPRODUCED: stderr loss changed exit status or stdout: " + ", ".join(differences))
        return 1
    print("PASS: exit status and stdout are identical in every qualified pair")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    if not sys.platform.startswith("linux"):
        parser.exit(2, "INCONCLUSIVE: native Linux proof only\n")
    try:
        binary = args.binary.resolve(strict=True)
        with tempfile.TemporaryDirectory(prefix="kahlua-stderr-proof-") as temporary:
            return prove(binary, Path(temporary))
    except (OSError, subprocess.TimeoutExpired) as error:
        parser.exit(2, f"INCONCLUSIVE: Could not run bounded native fixture: {error}\n")


if __name__ == "__main__":
    raise SystemExit(main())
