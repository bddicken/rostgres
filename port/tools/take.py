#!/usr/bin/env python3
"""Bring a porter's work into the main checkout.

usage: take.py BASE-TREE PORTER-TREE

Applies the difference between the tree the porter started from and the tree
it handed back, as a three-way merge into the index and working tree.  Then:
  - resolves src/pg_sys/wrapper.h if it conflicted (fix-wrapper.py)
  - copies any notes the porter wrote in port/ledger.tsv into the ledger here
  - prints the conflict blocks that are left, to be settled with resolve.py
"""

import os
import subprocess
import sys

TOP = os.path.dirname(os.path.dirname(os.path.dirname(os.path.realpath(__file__))))
os.chdir(TOP)
base, tree = sys.argv[1], sys.argv[2]


def git(*args, **kw):
    return subprocess.run(["git", *args], capture_output=True, text=True, **kw)


git("add", "-A")
patch = git("diff", "--binary", base, tree, "--", ".", ":!port/ledger.tsv").stdout
stat = git("diff", "--shortstat", base, tree).stdout.strip()
print(stat)
if patch:
    r = subprocess.run(["git", "apply", "--3way", "--index"], input=patch, capture_output=True, text=True)
    if r.returncode != 0 and "with conflicts" not in r.stderr:
        sys.exit(r.stderr)

conflicted = git("diff", "--name-only", "--diff-filter=U").stdout.split()
if "src/pg_sys/wrapper.h" in conflicted:
    subprocess.run([sys.executable, "port/tools/fix-wrapper.py"], check=True)
    git("add", "src/pg_sys/wrapper.h")
    conflicted.remove("src/pg_sys/wrapper.h")


def notes(rev):
    out = {}
    for line in git("show", f"{rev}:port/ledger.tsv").stdout.split("\n"):
        f = line.split("\t")
        if len(f) >= 9 and f[0].startswith("src/"):
            out[f[0]] = f[8]
    return out


before, after = notes(base), notes(tree)
changed = {p: n for p, n in after.items() if n and n != before.get(p, "")}
if changed:
    lines = open("port/ledger.tsv", encoding="utf-8").read().split("\n")
    for i, line in enumerate(lines):
        f = line.split("\t")
        if f[0] in changed:
            f += [""] * (9 - len(f))
            f[8] = changed[f[0]]
            lines[i] = "\t".join(f)
    open("port/ledger.tsv", "w", encoding="utf-8").write("\n".join(lines))
    git("add", "port/ledger.tsv")
    print(f"ledger notes taken for {len(changed)} file(s)")

for path in conflicted:
    print(f"=== {path}")
    inside = False
    for line in open(path, encoding="utf-8").read().split("\n"):
        if line.startswith("<<<<<<< "):
            inside = True
        if inside:
            print(line[:120])
        if line.startswith(">>>>>>> "):
            inside = False
if not conflicted:
    print("no conflicts left")
