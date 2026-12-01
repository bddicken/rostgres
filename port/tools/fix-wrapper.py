#!/usr/bin/env python3
"""Resolve a merge conflict in src/pg_sys/wrapper.h.

usage: fix-wrapper.py

wrapper.h is a sorted list of #include lines that every port adds to, so two
ports brought in one after the other usually conflict there.  The resolution
is always the same: keep every include from both sides, sorted, once.  This
rewrites the file that way and drops the conflict markers.  It is also safe
to run on a file with no conflict, to re-sort it.

The one exception is extra_decls.h, which stays last, after a blank line:
it holds prototypes copied from headers that are not in the list.
"""

import os
import re

TOP = os.path.dirname(os.path.dirname(os.path.dirname(os.path.realpath(__file__))))
PATH = os.path.join(TOP, "src", "pg_sys", "wrapper.h")

with open(PATH, encoding="utf-8") as f:
    lines = f.read().split("\n")

LAST = '#include "extra_decls.h"'

head = []
includes = set()
seen_first = False
for line in lines:
    if re.match(r"^(<<<<<<<|=======|>>>>>>>|\|\|\|\|\|\|\|)", line):
        continue
    m = re.match(r'^#include "(.*)"$', line)
    if m:
        if m.group(1) == "postgres.h":
            seen_first = True
            head.append(line)
        elif line != LAST:
            includes.add(line)
    elif not seen_first:
        head.append(line)

text = "\n".join(head).rstrip("\n") + "\n\n" + "\n".join(sorted(includes)) + "\n"
text += "\n" + LAST + "\n"
with open(PATH, "w", encoding="utf-8") as f:
    f.write(text)
print(f"wrapper.h: {len(includes)} includes")
