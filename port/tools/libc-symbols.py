#!/usr/bin/env python3
"""Compare the C library symbols this tree's server calls with 19.0's.

usage: libc-symbols.py OURS ORACLE [--expected FILE] [--platform NAME]

OURS and ORACLE are `postgres` executables, or Meson build directories
(src/backend/postgres is taken).  Both must be built from the same
configuration (port/tools/pg-configure.sh) on the same machine.

The Rust must call the same functions of the C library as the C: the same
symbol, with the same version.  A glibc header that redirects a function
under the C's feature-test macros (`sscanf` to `__isoc23_sscanf` under
_GNU_SOURCE, `fopen` to `fopen64` under _FILE_OFFSET_BITS=64) changes the
symbol, and so does a hand declaration in src/pg_sys/libc.rs that misses
such a redirect, and a definition linked into the program that takes calls
away from the C library (compiler_builtins' math functions on Linux, see
port/tools/cargo-build.sh: such a function is then not imported at all).
This lists the symbols one executable imports and the other does not
(`nm -D --undefined-only --with-symbol-versions` for ELF, `nm -u` for
Mach-O).

Differences that are explained are listed in port/libc-symbols.tsv (one per
line: platform, side, symbol, reason); the platform is `linux-aarch64`,
`linux-x86_64`, `darwin-arm64` and so on, or a prefix of one such as
`linux`.  Exits 1 if anything is not explained there.  Entries that no
longer match are reported, as a warning.

Run on Linux in the container, after a build of each tree:

  python3 port/tools/libc-symbols.py /work/build /oracle-build
"""

import argparse
import os
import platform
import subprocess
import sys


def executable(path):
    if os.path.isdir(path):
        path = os.path.join(path, "src", "backend", "postgres")
    if not os.path.isfile(path):
        sys.exit(f"{path}: no such executable")
    return path


def is_elf(path):
    with open(path, "rb") as f:
        return f.read(4) == b"\x7fELF"


def nm(args):
    out = subprocess.run(["nm"] + args, check=True, capture_output=True, text=True)
    return out.stdout.splitlines()


def imported(path):
    """The undefined symbols of a dynamically linked executable."""
    if is_elf(path):
        lines = nm(["-D", "--undefined-only", "--with-symbol-versions", path])
    else:
        lines = nm(["-u", path])
    return {line.split()[-1] for line in lines if line.strip()}


def bare(symbol):
    """`fmod@GLIBC_2.38` -> `fmod`."""
    return symbol.split("@", 1)[0]


def load_expected(path, plat):
    expected = {}
    with open(path) as f:
        for n, line in enumerate(f, 1):
            line = line.rstrip("\n")
            if not line or line.startswith("#"):
                continue
            fields = line.split("\t")
            if len(fields) != 4 or fields[1] not in ("oracle", "ours"):
                sys.exit(f"{path}:{n}: want platform, side (oracle|ours), symbol, reason")
            if plat == fields[0] or plat.startswith(fields[0] + "-"):
                expected[(fields[1], fields[2])] = fields[3]
    return expected


def main():
    top = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("ours")
    ap.add_argument("oracle")
    ap.add_argument("--expected", default=os.path.join(top, "port", "libc-symbols.tsv"))
    ap.add_argument(
        "--platform",
        default=f"{platform.system().lower()}-{platform.machine().replace('amd64', 'x86_64')}",
    )
    args = ap.parse_args()

    ours_exe = executable(args.ours)
    oracle_exe = executable(args.oracle)
    ours = imported(ours_exe)
    oracle = imported(oracle_exe)
    expected = load_expected(args.expected, args.platform)

    found = []
    for sym in sorted(oracle - ours):
        found.append(("oracle", sym))
    for sym in sorted(ours - oracle):
        found.append(("ours", sym))

    unexplained = []
    used = set()
    print(f"# {args.platform}: {ours_exe} against {oracle_exe}")
    print(f"# {len(ours)} imported symbols here, {len(oracle)} in 19.0")
    for side, sym in found:
        key = (side, bare(sym))
        reason = expected.get(key)
        if reason is None:
            unexplained.append((side, sym))
            print(f"UNEXPLAINED\t{side}\t{sym}")
        else:
            used.add(key)
            print(f"explained\t{side}\t{sym}\t{reason}")
    for key in sorted(set(expected) - used):
        print(f"warning: no longer differs: {key[0]}\t{key[1]}", file=sys.stderr)
    if unexplained:
        print(
            f"{len(unexplained)} difference(s) not explained in {args.expected}; "
            "see the docstring of this script",
            file=sys.stderr,
        )
        sys.exit(1)
    print("# every difference is explained")


if __name__ == "__main__":
    main()
