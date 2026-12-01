#!/usr/bin/env python3
"""Switch the build from a C file to its Rust port.

usage: land.py PATH.c [PATH.c ...]

For each file, which must already have its .rs next to it:
  - remove it from the meson.build in its directory
  - git rm it
  - add "pub mod <name>;" to the directory's crate.rs, keeping the list sorted

The directory must already be a crate.  A file whose name cannot be a Rust
module name (bool.c, char.c, enum.c) needs its module declared by hand with
a #[path] attribute first (see src/backend/utils/adt/crate.rs).

Only the standard library is used, so this runs with any Python 3.
"""

import os
import re
import subprocess
import sys

TOP = os.path.dirname(os.path.dirname(os.path.dirname(os.path.realpath(__file__))))


def land(rel):
    if not rel.endswith(".c"):
        sys.exit(f"{rel}: not a .c file")
    directory, base = os.path.split(rel)
    name = base[:-2]
    full_dir = os.path.join(TOP, directory)
    if not os.path.exists(os.path.join(full_dir, name + ".rs")):
        sys.exit(f"{rel}: no {name}.rs next to it")

    meson = os.path.join(full_dir, "meson.build")
    with open(meson, encoding="utf-8") as f:
        text = f.read()
    pattern = re.compile(r"^[ \t]*'" + re.escape(base) + r"',?[ \t]*\n", re.MULTILINE)
    if len(pattern.findall(text)) != 1:
        sys.exit(f"{rel}: expected exactly one entry in {directory}/meson.build")
    with open(meson, "w", encoding="utf-8") as f:
        f.write(pattern.sub("", text))

    crate = os.path.join(full_dir, "crate.rs")
    if not os.path.exists(crate):
        sys.exit(f"{directory} is not a crate yet (no crate.rs)")
    with open(crate, encoding="utf-8") as f:
        lines = f.read().split("\n")
    decl = f"pub mod {name};"
    # A module whose name is a keyword or a primitive type (bool, char, enum)
    # is declared by hand with a #[path] attribute; leave those alone.
    by_path = f'#[path = "{name}.rs"]' in lines
    if decl not in lines and not by_path:
        mods = [i for i, l in enumerate(lines) if re.match(r"pub mod \w+;$", l)]
        if not mods:
            sys.exit(f"{directory}/crate.rs has no 'pub mod' list to add to")
        at = mods[-1] + 1
        for i in mods:
            if lines[i] > decl:
                at = i
                break
        lines.insert(at, decl)
        with open(crate, "w", encoding="utf-8") as f:
            f.write("\n".join(lines))

    subprocess.run(["git", "-C", TOP, "rm", "-q", rel], check=True)
    print(f"landed {rel}")


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    for rel in sys.argv[1:]:
        land(os.path.relpath(os.path.realpath(rel), TOP) if os.path.isabs(rel) else rel)


if __name__ == "__main__":
    main()
