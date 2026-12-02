#!/usr/bin/env python3
"""Drop duplicate top-level fn items that a clean 3-way merge left in twin files.

usage: dedupfn.py [FILE...]   (default: every .rs under src/pg_sys/include and src/pg_sys/libc.rs)
For a name defined more than once at column 0 with no #[cfg] on any copy,
keep the copy whose text is in HEAD's version of the file (else the first),
drop the rest.  Reports what it did; reports, without touching, names whose
copies differ in code (comments and blank lines ignored).
"""
import re, subprocess, sys, glob, os
FN = re.compile(r'^pub (?:const )?(?:unsafe )?(?:extern "C" )?fn (\w+)')
def items(lines):
    out = []
    for i, l in enumerate(lines):
        m = FN.match(l)
        if not m:
            continue
        s = i
        while s > 0 and (lines[s-1].startswith("///") or lines[s-1].startswith("#[")):
            s -= 1
        e = i
        if not l.rstrip().endswith("}"):   # one-line fn bodies end on the same line
            while e < len(lines) and lines[e] != "}":
                e += 1
        out.append((m.group(1), s, e))
    return out
def code(lines):
    return [l.strip() for l in lines if l.strip() and not l.lstrip().startswith("//")]
files = sys.argv[1:] or sorted(glob.glob("src/pg_sys/include/**/*.rs", recursive=True)) + ["src/pg_sys/libc.rs"]
for p in files:
    lines = open(p, encoding="utf-8").read().split("\n")
    if any(l.startswith(("<<<<<<< ", ">>>>>>> ")) for l in lines):
        print(f"{p}: CONFLICT MARKERS, not touched")
        continue
    its = items(lines)
    by = {}
    for it in its:
        by.setdefault(it[0], []).append(it)
    dups = {n: v for n, v in by.items() if len(v) > 1}
    if not dups:
        continue
    head = subprocess.run(["git", "show", f"HEAD:{p}"], capture_output=True, text=True).stdout
    drop = []
    for n, v in dups.items():
        texts = ["\n".join(lines[s:e+1]) for _, s, e in v]
        if any("#[cfg" in t for t in texts):
            continue
        codes = [code(lines[s:e+1]) for _, s, e in v]
        if any(c != codes[0] for c in codes[1:]):
            print(f"{p}: {n}: {len(v)} copies DIFFER in code; left alone")
            continue
        keep = next((k for k, t in enumerate(texts) if t in head), 0)
        for k, it in enumerate(v):
            if k != keep:
                drop.append(it)
        print(f"{p}: {n}: kept copy {keep+1} of {len(v)}")
    for _, s, e in sorted(drop, key=lambda x: -x[1]):
        end = e + 1
        if end < len(lines) and lines[end] == "":
            end += 1
        del lines[s:end]
    if drop:
        open(p, "w", encoding="utf-8").write("\n".join(lines))
