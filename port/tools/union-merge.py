#!/usr/bin/env python3
"""Resolve merge conflicts by keeping both sides.

usage: union-merge.py FILE...

For the files that every port appends to (module lists in crate.rs and
src/pg_sys/lib.rs, twin collections under src/pg_sys/include, libc.rs), two
ports brought in one after the other conflict simply because both added
lines at the same place.  The resolution is to keep both additions.  This
removes the conflict markers and nothing else, then stages the file.

Read the result afterwards: if both sides added the same item (two porters
writing the same twin), the build will report a duplicate definition, and
one copy has to go after checking it against the C header.
"""

import re
import subprocess
import sys

MARKER = re.compile(r"^(<<<<<<< |=======$|>>>>>>> )")

for path in sys.argv[1:]:
    with open(path, encoding="utf-8") as f:
        lines = f.read().split("\n")
    kept = [line for line in lines if not MARKER.match(line)]
    with open(path, "w", encoding="utf-8") as f:
        f.write("\n".join(kept))
    subprocess.run(["git", "add", path], check=True)
    print(f"{path}: {len(lines) - len(kept)} marker lines removed")
