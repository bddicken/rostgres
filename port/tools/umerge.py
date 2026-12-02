#!/usr/bin/env python3
"""Union-resolve conflicts, closing the item that the conflict cut in two.

usage: umerge.py FILE...
A conflict usually falls where two ports appended an item each; the shared
closing line (`}` of a function, `#endif`, ` */`...) follows the conflict.
Keep ours, then the shared closer and a blank line (and the opener the
closer belongs to, when it is a C comment), then theirs.
"""
import re, sys
pat = re.compile(r"<<<<<<< ours\n(.*?)=======\n(.*?)>>>>>>> theirs\n", re.S)
for p in sys.argv[1:]:
    s = open(p, encoding="utf-8").read()
    n = 0
    def f(m):
        global n
        n += 1
        ours, theirs = m.group(1), m.group(2)
        after = s[m.end():].split("\n", 1)[0]
        before = s[:m.start()].rstrip("\n").rsplit("\n", 1)[-1]
        if after == "}" and not ours.rstrip().endswith("}"):
            return ours + "}\n\n" + theirs
        if after.strip() == "#endif" and ours.rstrip().endswith("#endif") is False and "#if" in ours:
            return ours + "#endif\n\n" + ("/*\n" if before.strip() == "/*" else "") + theirs
        if before.strip() == "/*" and ours.rstrip().endswith("#endif"):
            return ours + "\n/*\n" + theirs
        return ours + theirs
    s2 = pat.sub(f, s)
    assert "<<<<<<<" not in s2 and ">>>>>>>" not in s2, p
    open(p, "w", encoding="utf-8").write(s2)
    print(f"{p}: {n} conflict(s) united")
