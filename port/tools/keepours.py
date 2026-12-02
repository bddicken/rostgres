#!/usr/bin/env python3
"""Resolve every conflict in FILE... to our side."""
import re, sys
pat = re.compile(r"<<<<<<< ours\n(.*?)=======\n(.*?)>>>>>>> theirs\n", re.S)
for p in sys.argv[1:]:
    s = open(p, encoding="utf-8").read()
    s2, n = pat.subn(lambda m: m.group(1), s)
    assert "<<<<<<<" not in s2
    open(p, "w", encoding="utf-8").write(s2)
    print(f"{p}: {n} conflict(s) resolved to ours")
