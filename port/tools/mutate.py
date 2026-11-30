#!/usr/bin/env python3
"""Measure how strong the test suite is by injecting bugs into pristine C.

usage: mutate.py [--count N] [--seed N] [--out FILE] [--tests "T1 T2"] FILE.c...

FILE.c is a path as in the pristine tree, for example
src/backend/utils/adt/bool.c.

For each of N mutants (small, deliberate bugs: a flipped comparison, a
swapped operator, a deleted statement) the mutated server is built and the
core regression suite is replayed against it and against the oracle with
compat/run-regress.sh.  A mutant is "killed" if the comparison shows a
difference or the server fails, and "survived" if nothing noticed.

A surviving mutant is either a real gap in the tests (a port could contain
that very bug and pass) or a change that makes no observable difference.
Either way it wants looking at before the file is ported.

The mutants are made in a separate worktree, .oracle/mut-src, which is
created on first use together with its build.  Nothing in the main tree or
the oracle is touched.

Status: not part of the routine workflow.  Each mutant costs a rebuild and
a full regression replay, which was judged too slow for now (PLAN.md,
section 5).  Kept for when stronger testing is taken up again.

Only the standard library is used, so this runs with any Python 3.
"""

import argparse
import os
import random
import re
import shutil
import signal
import subprocess
import sys
import tempfile

TOP = os.path.dirname(os.path.dirname(os.path.dirname(os.path.realpath(__file__))))
ORACLE_TAG = "REL_19_0"
MUT_SRC = os.path.join(TOP, ".oracle", "mut-src")
MUT_BUILD = os.path.join(TOP, ".oracle", "mut-build")
MUT_PREFIX = os.path.join(TOP, ".oracle", "mut-install")


def run(cmd, **kw):
    return subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, **kw)


def setup():
    """Create the mutation worktree and its build, if they do not exist."""
    if not os.path.isdir(MUT_SRC):
        print("creating mutation worktree and build (first use only)...", flush=True)
        r = run(["git", "-C", TOP, "worktree", "add", "--detach", MUT_SRC, ORACLE_TAG])
        if r.returncode != 0:
            sys.exit(r.stdout)
    if not os.path.exists(os.path.join(MUT_BUILD, "build.ninja")):
        r = run([os.path.join(TOP, "port/tools/pg-configure.sh"), MUT_SRC, MUT_BUILD, MUT_PREFIX])
        if r.returncode != 0:
            sys.exit(r.stdout)
    for target in ([], ["install"]):
        r = run(["ninja", "-C", MUT_BUILD] + target)
        if r.returncode != 0:
            sys.exit(r.stdout[-4000:])


def code_mask(text):
    """Return a copy of C source in which everything that must not be
    mutated is blanked out: comments, string and character literals,
    preprocessor lines, and anything outside a function body."""
    out = list(text)
    n = len(text)
    i = 0
    depth = 0
    line_start = True
    while i < n:
        c = text[i]
        two = text[i : i + 2]
        if two == "/*":
            end = text.find("*/", i + 2)
            end = n if end < 0 else end + 2
            for j in range(i, end):
                if out[j] != "\n":
                    out[j] = " "
            i = end
            continue
        if two == "//":
            end = text.find("\n", i)
            end = n if end < 0 else end
            for j in range(i, end):
                out[j] = " "
            i = end
            continue
        if c in "\"'":
            j = i + 1
            while j < n and text[j] != c:
                j += 2 if text[j] == "\\" else 1
            for k in range(i, min(j + 1, n)):
                if out[k] != "\n":
                    out[k] = " "
            i = j + 1
            line_start = False
            continue
        if c == "#" and line_start:
            # preprocessor line, with continuations
            j = i
            while j < n:
                end = text.find("\n", j)
                end = n if end < 0 else end
                cont = end > 0 and text[end - 1] == "\\"
                for k in range(j, end):
                    out[k] = " "
                j = end + 1
                if not cont:
                    break
            i = j
            line_start = True
            continue
        if c == "{":
            depth += 1
        elif c == "}":
            depth = max(0, depth - 1)
        elif depth == 0 and c != "\n":
            out[i] = " "
        if c == "\n":
            line_start = True
        elif not c.isspace():
            line_start = False
        i += 1
    return "".join(out)


# (name, pattern over the masked text, replacement)
OPERATORS = [
    ("== to !=", re.compile(r"=="), "!="),
    ("!= to ==", re.compile(r"!="), "=="),
    ("<= to <", re.compile(r"<="), "<"),
    (">= to >", re.compile(r">="), ">"),
    ("< to <=", re.compile(r"(?<![<\-=>]) < (?![<=])"), " <= "),
    ("> to >=", re.compile(r"(?<![>\-=]) > (?![>=])"), " >= "),
    ("&& to ||", re.compile(r"&&"), "||"),
    ("|| to &&", re.compile(r"\|\|"), "&&"),
    ("+ to -", re.compile(r"(?<=[\w\)\]]) \+ (?=[\w\(\*])"), " - "),
    ("- to +", re.compile(r"(?<=[\w\)\]]) - (?=[\w\(\*])"), " + "),
    ("true to false", re.compile(r"\btrue\b"), "false"),
    ("false to true", re.compile(r"\bfalse\b"), "true"),
    ("remove !", re.compile(r"(?<=\()!(?=[\w\(])"), ""),
]

INT_LITERAL = re.compile(r"(?<![\w.])(\d+)(?![\w.])")
# an assignment or a call that is a whole statement on one line
STATEMENT = re.compile(
    r"^(\t+)((?:[\w\->\.\[\]\*]+ [+\-|&]?= [^;\n]*|[\w\->\.]+\([^;\n]*\));)[ \t]*$",
    re.MULTILINE,
)


def candidates(path, text):
    """All mutants of one file: (path, offset, length, replacement, name)."""
    masked = code_mask(text)
    found = []
    for name, pattern, replacement in OPERATORS:
        for m in pattern.finditer(masked):
            found.append((path, m.start(), m.end() - m.start(), replacement, name))
    for m in INT_LITERAL.finditer(masked):
        value = int(m.group(1))
        found.append((path, m.start(), len(m.group(1)), str(value + 1), "constant + 1"))
    for m in STATEMENT.finditer(masked):
        start = m.start(2)
        found.append((path, start, len(m.group(2)), ";", "delete statement"))
    return found


def describe(text, offset, length):
    line = text.count("\n", 0, offset) + 1
    start = text.rfind("\n", 0, offset) + 1
    end = text.find("\n", offset)
    return line, text[start : end if end >= 0 else len(text)].strip()


def stop_servers(work):
    for side in ("a", "b"):
        data = os.path.join(work, side, "data")
        if os.path.isdir(data):
            run([os.path.join(MUT_PREFIX, "bin/pg_ctl"), "-D", data, "-m", "immediate", "stop"])


def test_mutant(tests, timeout):
    """Replay the regression suite: oracle against the mutant build."""
    work = tempfile.mkdtemp(prefix="oxm.")
    cmd = [
        os.path.join(TOP, "compat/run-regress.sh"),
        "--b",
        f"{MUT_PREFIX}:{MUT_BUILD}",
        "--work",
        work,
    ] + tests
    proc = subprocess.Popen(
        cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, start_new_session=True
    )
    try:
        out, _ = proc.communicate(timeout=timeout)
        code = proc.returncode
    except subprocess.TimeoutExpired:
        os.killpg(proc.pid, signal.SIGKILL)
        proc.communicate()
        stop_servers(work)
        shutil.rmtree(work, ignore_errors=True)
        return "killed", "timeout"
    shutil.rmtree(work, ignore_errors=True)
    if code == 0:
        return "survived", ""
    if code == 1:
        lines = out.splitlines()
        first = next((l for l in lines if "first difference" in l or "only in" in l), "")
        total = next((l for l in lines if l.startswith("compared ")), "")
        m = re.search(r"(\d+) recordings differ", total)
        return "killed", f"{m.group(1) if m else '?'} recordings differ, first {first.split(':')[0]}"
    return "killed", "server failure"


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("files", nargs="+")
    ap.add_argument("--count", type=int, default=20)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--out")
    ap.add_argument("--tests", default="", help="run only these regression tests")
    ap.add_argument("--timeout", type=int, default=600)
    args = ap.parse_args()

    setup()

    originals = {}
    pool = []
    for rel in args.files:
        full = os.path.join(MUT_SRC, rel)
        if not os.path.exists(full):
            sys.exit(f"{rel}: not in the pristine tree")
        with open(full, encoding="utf-8", errors="surrogateescape") as f:
            originals[rel] = f.read()
        pool.extend(candidates(rel, originals[rel]))

    # Control: with no mutation the two servers must agree.  If they do not,
    # every mutant would look killed.
    outcome, detail = test_mutant(args.tests.split(), args.timeout)
    if outcome != "survived":
        sys.exit(f"control run failed ({detail}): the unmutated build differs from the oracle")
    print("control run: unmutated build is identical to the oracle", flush=True)

    rng = random.Random(args.seed)
    rng.shuffle(pool)
    chosen = pool[: args.count]
    print(f"{len(pool)} possible mutants in {len(args.files)} file(s); testing {len(chosen)}", flush=True)

    results = []
    try:
        for rel, offset, length, replacement, name in chosen:
            text = originals[rel]
            line, source = describe(text, offset, length)
            mutated = text[:offset] + replacement + text[offset + length :]
            full = os.path.join(MUT_SRC, rel)
            with open(full, "w", encoding="utf-8", errors="surrogateescape") as f:
                f.write(mutated)

            r = run(["ninja", "-C", MUT_BUILD, "src/backend/postgres"])
            if r.returncode != 0:
                outcome, detail = "invalid", "does not compile"
            else:
                shutil.copy2(
                    os.path.join(MUT_BUILD, "src/backend/postgres"),
                    os.path.join(MUT_PREFIX, "bin/postgres"),
                )
                outcome, detail = test_mutant(args.tests.split(), args.timeout)

            with open(full, "w", encoding="utf-8", errors="surrogateescape") as f:
                f.write(text)
            results.append((rel, line, name, outcome, detail, source))
            print(f"{outcome:<9} {rel}:{line}  {name}  {detail}", flush=True)
    finally:
        for rel, text in originals.items():
            with open(os.path.join(MUT_SRC, rel), "w", encoding="utf-8", errors="surrogateescape") as f:
                f.write(text)
        run(["ninja", "-C", MUT_BUILD, "src/backend/postgres"])
        shutil.copy2(
            os.path.join(MUT_BUILD, "src/backend/postgres"),
            os.path.join(MUT_PREFIX, "bin/postgres"),
        )

    valid = [r for r in results if r[3] != "invalid"]
    killed = [r for r in valid if r[3] == "killed"]
    print(
        f"\n{len(killed)} of {len(valid)} mutants killed"
        + (f" ({100.0 * len(killed) / len(valid):.0f}%)" if valid else "")
        + f"; {len(results) - len(valid)} did not compile"
    )
    survivors = [r for r in valid if r[3] == "survived"]
    if survivors:
        print("survivors:")
        for rel, line, name, _outcome, _detail, source in survivors:
            print(f"  {rel}:{line}  {name}\n      {source}")

    if args.out:
        with open(args.out, "w", encoding="utf-8") as f:
            f.write("file\tline\tmutation\toutcome\tdetail\tsource\n")
            for r in results:
                f.write("\t".join(str(x) for x in r) + "\n")


if __name__ == "__main__":
    main()
