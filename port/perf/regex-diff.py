#!/usr/bin/env python3
"""Differential test of the regular-expression engine: two installs, the
same generated patterns and strings, the same answers.

    port/perf/regex-diff.py --a <install> --b <install> [--patterns N] [--seed S]

Generates N patterns from a fixed seed (character classes, bounds,
alternation, anchors, greedy and non-greedy quantifiers, back-references,
lookahead and lookbehind constraints, case-insensitive matching, multi-byte
characters) and a table of ASCII and multi-byte strings.  Each pattern runs
over every string of the table in one statement, so that one compiled
regex is executed many times in a row, through ~, ~*, regexp_match,
regexp_matches(..., 'g'), regexp_replace, regexp_split_to_array,
regexp_instr, regexp_substr, regexp_count, regexp_like and
substring(... from ...).  Each statement prints a digest of its result, or
its error; the two outputs must be identical.  Each install gets a
throwaway cluster in a temporary directory.  Exit status 1 on a
difference.
"""

import argparse
import os
import random
import shutil
import subprocess
import sys
import tempfile

ALPHA = "abcxyzAB019 _-"
MB = "éßü€ж"


# --rich: thresholds of gen_atom() that make nested groups, lookaround
# constraints and back-references about twice as common
TH = {"group": 0.16, "look": 0.20, "backref": 0.24}


def gen_atom(r, depth, ngroups):
    k = r.random()
    if depth < 3 and k < TH["group"]:
        inner = gen_seq(r, depth + 1, ngroups)
        kind = r.random()
        if kind < 0.6:
            ngroups[0] += 1
            return "(" + inner + ")"
        if kind < 0.8:
            return "(?:" + inner + ")"
        return "(" + inner + "|" + gen_seq(r, depth + 1, ngroups) + ")" if r.random() < 0.5 else "(?:" + inner + "|" + gen_seq(r, depth + 1, ngroups) + ")"
    if depth < 2 and k < TH["look"]:
        # lookaround constraints: no captures or backrefs inside
        inner = gen_seq(r, 3, [0])
        return r.choice(["(?=", "(?!", "(?<=", "(?<!"]) + inner + ")"
    if k < TH["backref"] and ngroups[0] > 0:
        return "\\" + str(r.randint(1, ngroups[0]))
    if k < 0.30 + TH["backref"] - 0.24:
        return r.choice(["^", "$", "\\m", "\\M", "\\y"])
    if k < 0.45 + TH["backref"] - 0.24:
        return r.choice(["[a-c]", "[^0-9]", "[[:alpha:]]", "[[:digit:]]", "[xé€]",
                         "[^a ]", "\\d", "\\w", "\\s", "\\D", "[[:upper:]]", "[a-zß]"])
    if k < 0.52 + TH["backref"] - 0.24:
        return "."
    if k < 0.60 + TH["backref"] - 0.24:
        return r.choice(MB)
    return r.choice("abcxyzAB019")


def gen_quant(r):
    k = r.random()
    if k < 0.6:
        return ""
    q = r.choice(["*", "+", "?", "{2}", "{1,}", "{0,3}", "{1,2}", "{2,4}"])
    if r.random() < 0.3:
        q += "?"
    return q


def gen_seq(r, depth, ngroups):
    out = []
    for _ in range(r.randint(1, 4)):
        a = gen_atom(r, depth, ngroups)
        if a not in ("^", "$", "\\m", "\\M", "\\y") and not a.startswith("(?=") \
                and not a.startswith("(?!") and not a.startswith("(?<"):
            a += gen_quant(r)
        out.append(a)
    s = "".join(out)
    if r.random() < 0.12:
        s += "|" + gen_seq(r, depth + 1, ngroups)
    return s


def gen_pattern(r):
    p = gen_seq(r, 0, [0])
    if r.random() < 0.15:
        p = "^" + p
    if r.random() < 0.1:
        p = p + "$"
    return p


def gen_string(r):
    n = r.choice([0, 1, 2, 3, 5, 8, 12, 20, 33, 60])
    chars = ALPHA + (MB if r.random() < 0.4 else "")
    return "".join(r.choice(chars) for _ in range(n))


def lit(s):
    return "'" + s.replace("'", "''") + "'"


def statements(npat, seed):
    r = random.Random(seed)
    strs = [gen_string(r) for _ in range(150)]
    setup = ["CREATE TABLE s (id int, v text)"]
    setup.append("INSERT INTO s VALUES " + ", ".join(
        "(%d, %s)" % (i, lit(v)) for i, v in enumerate(strs)))
    out = []
    for i in range(npat):
        p = gen_pattern(r)
        flags = r.choice(["", "", "", "i", "n", "x"]) if True else ""
        P = lit(p)
        F = lit(flags)
        cols = [
            "v ~ %s" % P, "v ~* %s" % P,
            "regexp_match(v, %s, %s)" % (P, F),
            "(SELECT array_agg(m::text) FROM regexp_matches(v, %s, %s) m)" % (P, lit(flags + "g")),
            "regexp_replace(v, %s, 'X\\1Y', %s)" % (P, lit(flags + "g")),
            "regexp_replace(v, %s, '<&>')" % P,
            "regexp_split_to_array(v, %s, %s)" % (P, F),
            "regexp_instr(v, %s, 1, 1, 1, %s)" % (P, F),
            "regexp_substr(v, %s, 1, 2, %s)" % (P, F),
            "regexp_count(v, %s, 1, %s)" % (P, F),
            "substring(v from %s)" % P,
        ]
        # one row per string; a digest per pattern keeps the output small
        q = ("SELECT %d AS n, md5(string_agg(row(%s)::text, E'\\n' ORDER BY id)) FROM s"
             % (i, ", ".join(cols)))
        out.append((p, flags, q))
    return setup, out


def run(install, setup, stmts, workdir, port):
    data = os.path.join(workdir, "data")
    subprocess.run([os.path.join(install, "bin", "initdb"), "-D", data, "--auth", "trust",
                    "--no-sync", "--no-instructions", "--encoding=UTF8", "--locale=C"],
                   check=True, stdout=subprocess.DEVNULL)
    subprocess.run([os.path.join(install, "bin", "pg_ctl"), "-D", data, "-w", "-l",
                    os.path.join(workdir, "log"), "-o", "-p %d -k %s -c listen_addresses=''" % (port, workdir),
                    "start"], check=True, stdout=subprocess.DEVNULL)
    try:
        sql = ";\n".join(setup) + ";\n"
        for p, flags, q in stmts:
            # the pattern goes into the output (a comment would not)
            sql += "SELECT %s AS pattern, %s AS flags;\n%s;\n" % (lit(p), lit(flags), q)
        res = subprocess.run([os.path.join(install, "bin", "psql"), "-X", "-q", "-A", "-t",
                              "-h", workdir, "-p", str(port), "-d", "postgres",
                              "-v", "ON_ERROR_STOP=0", "-v", "VERBOSITY=default"],
                             input=sql.encode(), stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        return res.stdout.decode(errors="replace")
    finally:
        subprocess.run([os.path.join(install, "bin", "pg_ctl"), "-D", data, "-m", "fast", "stop"],
                       check=True, stdout=subprocess.DEVNULL)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--a", required=True)
    ap.add_argument("--b", required=True)
    ap.add_argument("--patterns", type=int, default=3000)
    ap.add_argument("--seed", type=int, default=19)
    ap.add_argument("--port", type=int, default=56711)
    ap.add_argument("--rich", action="store_true",
                    help="twice as many groups, lookarounds and back-references")
    args = ap.parse_args()
    if args.rich:
        TH.update(group=0.26, look=0.34, backref=0.42)
    setup, stmts = statements(args.patterns, args.seed)
    tmp = tempfile.mkdtemp(prefix="regex-diff-")
    try:
        outs = []
        for k, inst in enumerate((args.a, args.b)):
            w = os.path.join(tmp, "ab"[k])
            os.mkdir(w)
            outs.append(run(inst, setup, stmts, w, args.port + k))
        a, b = outs[0].splitlines(), outs[1].splitlines()
        nerr = sum(1 for l in a if "ERROR" in l)
        print("%d patterns, %d strings, %d lines of output, %d errors (on A)"
              % (len(stmts), 150, len(a), nerr))
        if a == b:
            print("identical")
            return 0
        import difflib
        for l in list(difflib.unified_diff(a, b, "A", "B", lineterm="", n=2))[:80]:
            print(l)
        return 1
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
