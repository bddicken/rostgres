#!/usr/bin/env python3
"""Resolve the conflict blocks of a file one by one.

usage: resolve.py FILE CHOICE [CHOICE...]

One CHOICE per conflict block, in order: "ours", "theirs", "both" (ours
first) or "rboth" (theirs first).  The file is staged when every block has been given a choice.
"""

import subprocess
import sys

path, choices = sys.argv[1], sys.argv[2:]
out, ours, theirs, state, n = [], [], [], None, 0
for line in open(path, encoding="utf-8").read().split("\n"):
    if line.startswith("<<<<<<< "):
        state, ours, theirs = "ours", [], []
    elif line == "=======" and state == "ours":
        state = "theirs"
    elif line.startswith(">>>>>>> ") and state == "theirs":
        if n >= len(choices):
            sys.exit(f"{path}: more conflict blocks than choices")
        choice = choices[n]
        n += 1
        out += {
            "ours": ours,
            "theirs": theirs,
            "both": ours + theirs,
            "rboth": theirs + ours,
        }[choice]
        state = None
    elif state == "ours":
        ours.append(line)
    elif state == "theirs":
        theirs.append(line)
    else:
        out.append(line)
if n != len(choices):
    sys.exit(f"{path}: {n} conflict blocks but {len(choices)} choices")
open(path, "w", encoding="utf-8").write("\n".join(out))
subprocess.run(["git", "add", path], check=True)
print(f"{path}: {n} blocks resolved")
