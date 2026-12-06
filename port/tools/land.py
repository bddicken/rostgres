#!/usr/bin/env python3
"""Switch the build from a C file to its Rust port.

usage: land.py PATH.c [PATH.c ...]
       land.py --shared PATH.c [PATH.c ...]

For each file, which must already have its .rs next to it:
  - remove it from the meson.build in its directory
  - git rm it
  - add "pub mod <name>;" to the directory's crate.rs, keeping the list sorted
    (a new line goes above the #[cfg]/#[path] lines of the module it is put
    before, which belong to that module)

A file of a loadable module whose shared_module() keeps a source list of
its own (plpgsql: src/pl/plpgsql/src/pl_funcs.c in plpgsql_sources) is
landed this way too, once the module's crate exists (port/RULES.md section
12): its line leaves the module's list, its pub mod goes into the module's
crate.rs.  A module under rust_modules in src/backend/meson.build whose C
file was its only source (the conversion procedures) has no source list
left, and nothing for this tool to land: its crate, its rust_modules entry
and the removal of the C file are done by hand, as section 12 says.

With --shared, for a file that frontend programs also compile
(port/DECISIONS.md, decision 3), the C file is kept, unchanged, for them,
and only the server switches to the Rust:
  - add its name to the list of files the server takes from Rust:
    common_sources_rust in src/common/meson.build for src/common,
    pgport_sources_rust in src/port/meson.build for src/port, and
    backend_sources_rust in src/backend/meson.build for every other file
    (src/backend, src/timezone); the frontend programs' own lists are not
    touched
  - add "pub mod <name>;" to the directory's crate.rs, as above
  - add the file to port/shared-c.tsv with the SHA-256 of the C file, which
    "ledger.py --check" compares with the C file from then on

Without --shared, a file that looks shared is refused: one in src/common or
src/port, one listed in port/shared-c.tsv, one that a meson.build of
another directory names, or one in a list that a meson.build of another
directory uses (rmgr_desc_sources, xlogreader_sources).  With --shared, a
file of src/backend or src/timezone that does not look shared is refused,
and so is a file outside those directories and src/common and src/port; a
file of port/DECISIONS.md decision 4 is refused in both modes.  Every check
is made before anything is written.

The directory must already be a crate.  A file whose name cannot be a Rust
module name (bool.c, char.c, enum.c) needs its module declared by hand with
a #[path] attribute first (see src/backend/utils/adt/crate.rs).

Only the standard library is used, so this runs with any Python 3.
"""

import hashlib
import os
import re
import subprocess
import sys

TOP = os.path.dirname(os.path.dirname(os.path.dirname(os.path.realpath(__file__))))
SHARED_LIST = os.path.join(TOP, "port", "shared-c.tsv")

# Directories every file of which frontend programs also compile.
SHARED_DIRS = ("src/common/", "src/port/")

# Where --shared applies: the server's own directories (RUST_LISTS).
SHARED_SCOPE = ("src/backend/", "src/timezone/", "src/common/", "src/port/")

# Not part of the server: never landed (port/tools/ledger.py's FRONTEND;
# port/DECISIONS.md, decision 4).
FRONTEND = (
    "src/timezone/zic.c",
    "src/common/fe_memutils.c",
    "src/common/logging.c",
    "src/common/restricted_token.c",
    "src/common/sprompt.c",
)

# Lists of the files the server takes from Rust: (meson.build, variable,
# directory the entries are relative to), by the file's directory.
RUST_LISTS = [
    ("src/common/", "src/common/meson.build", "common_sources_rust", "src/common"),
    ("src/port/", "src/port/meson.build", "pgport_sources_rust", "src/port"),
    ("src/", "src/backend/meson.build", "backend_sources_rust", "src/backend"),
]


def read_shared_list():
    rows = []
    if os.path.exists(SHARED_LIST):
        with open(SHARED_LIST, encoding="utf-8") as f:
            for line in f:
                if line.startswith("#") or not line.strip():
                    continue
                rows.append(line.rstrip("\n").split("\t"))
    return rows


def write_shared_list(rows):
    with open(SHARED_LIST, "w", encoding="utf-8") as f:
        f.write(
            "# C files that frontend programs also compile, whose server build is\n"
            "# their Rust port (port/DECISIONS.md, decision 3).  Written by\n"
            "# port/tools/land.py --shared; checked by port/tools/ledger.py --check.\n"
            "# path\tsha256 of the C file when it was ported\n"
        )
        for row in sorted(rows):
            f.write("\t".join(row) + "\n")


def sha256(path):
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def meson_files():
    out = subprocess.run(
        ["git", "-C", TOP, "ls-files", "*meson.build"], check=True, capture_output=True, text=True
    ).stdout
    return [l for l in out.splitlines() if l]


def list_variable(text, offset):
    """The variable assigned by the list that the entry at offset is in."""
    before = text[:offset]
    found = None
    for m in re.finditer(r"^(\w+)\s*\+?=\s*(?:files\()?\[?", before, re.MULTILINE):
        found = m.group(1)
    return found


def looks_shared(rel, directory, base, text, offset):
    """A reason why rel is compiled by frontend programs too, or None."""
    if rel.startswith(SHARED_DIRS):
        return f"{directory} is compiled for frontend programs too"
    if any(row[0] == rel for row in read_shared_list()):
        return "it is listed in port/shared-c.tsv"
    var = list_variable(text, offset)
    for m in meson_files():
        if os.path.dirname(m) == directory:
            continue
        with open(os.path.join(TOP, m), encoding="utf-8") as f:
            other = re.sub(r"#.*", "", f.read())
        if re.search(r"['/]" + re.escape(base) + r"'", other):
            return f"{m} names {base}"
        if var and var not in ("backend_sources",) and re.search(r"\b" + re.escape(var) + r"\b", other):
            return f"{m} uses {var}, the list it is in"
    return None


def add_pub_mod(rel, directory, name):
    crate = os.path.join(TOP, directory, "crate.rs")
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
        if mods:
            at = mods[-1] + 1
            for i in mods:
                if lines[i] > decl:
                    at = i
                    # above the attributes of that module (#[cfg(...)],
                    # #[path]), which belong to it
                    while at > 0 and lines[at - 1].startswith("#["):
                        at -= 1
                    break
            lines.insert(at, decl)
        else:
            # The first module of a new crate: after the crate attributes.
            while lines and lines[-1] == "":
                lines.pop()
            lines += ["", decl, ""]
        with open(crate, "w", encoding="utf-8") as f:
            f.write("\n".join(lines))


def add_to_rust_list(rel):
    for prefix, meson, var, base_dir in RUST_LISTS:
        if rel.startswith(prefix):
            break
    entry = os.path.relpath(rel, base_dir)
    path = os.path.join(TOP, meson)
    with open(path, encoding="utf-8") as f:
        text = f.read()
    m = re.search(
        r"^" + re.escape(var) + r" = (?:files\(|\[)\n((?:  '[^']*',\n)*)(\)|\])\n", text, re.MULTILINE
    )
    if not m:
        sys.exit(f"{rel}: no list {var} in {meson}")
    entries = re.findall(r"  '([^']*)',\n", m.group(1))
    if entry in entries:
        sys.exit(f"{rel}: already in {var} in {meson}")
    entries = sorted(entries + [entry])
    body = "".join(f"  '{e}',\n" for e in entries)
    text = text[: m.start(1)] + body + text[m.end(1) :]
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


def own_entry(rel, directory, base):
    """(meson.build path, its text, the match of the file's entry)."""
    meson = os.path.join(TOP, directory, "meson.build")
    if not os.path.exists(meson):
        sys.exit(f"{rel}: no meson.build in {directory}: land it by hand")
    with open(meson, encoding="utf-8") as f:
        text = f.read()
    pattern = re.compile(r"^[ \t]*'" + re.escape(base) + r"',?[ \t]*\n", re.MULTILINE)
    found = list(pattern.finditer(text))
    if len(found) != 1:
        sys.exit(f"{rel}: expected exactly one entry in {directory}/meson.build")
    return meson, text, found[0]


def land(rel, shared):
    if not rel.endswith(".c"):
        sys.exit(f"{rel}: not a .c file")
    directory, base = os.path.split(rel)
    name = base[:-2]
    full_dir = os.path.join(TOP, directory)
    if not os.path.exists(os.path.join(TOP, rel)):
        sys.exit(f"{rel}: no such file")
    if rel in FRONTEND:
        sys.exit(f"{rel}: not part of the server; it stays C (port/DECISIONS.md, 4)")
    if not os.path.exists(os.path.join(full_dir, name + ".rs")):
        sys.exit(f"{rel}: no {name}.rs next to it")
    if not os.path.exists(os.path.join(full_dir, "crate.rs")):
        sys.exit(f"{directory} is not a crate yet (no crate.rs)")

    if shared:
        if not rel.startswith(SHARED_SCOPE):
            sys.exit(f"{rel}: --shared is for src/backend, src/timezone, src/common and src/port")
        rows = read_shared_list()
        if any(row[0] == rel for row in rows):
            sys.exit(f"{rel}: already in port/shared-c.tsv")
        if not rel.startswith(SHARED_DIRS):
            _meson, text, entry = own_entry(rel, directory, base)
            if looks_shared(rel, directory, base, text, entry.start()) is None:
                sys.exit(f"{rel}: no frontend program compiles it: land it without --shared")
        add_to_rust_list(rel)
        add_pub_mod(rel, directory, name)
        rows.append([rel, sha256(os.path.join(TOP, rel))])
        write_shared_list(rows)
        print(f"landed {rel} for the server (the C stays for frontend programs)")
        return

    meson, text, entry = own_entry(rel, directory, base)
    why = looks_shared(rel, directory, base, text, entry.start())
    if why:
        sys.exit(f"{rel}: frontend programs compile it too ({why}): use --shared")
    with open(meson, "w", encoding="utf-8") as f:
        f.write(text[: entry.start()] + text[entry.end() :])

    add_pub_mod(rel, directory, name)

    subprocess.run(["git", "-C", TOP, "rm", "-q", rel], check=True)
    print(f"landed {rel}")


def main():
    args = sys.argv[1:]
    shared = False
    if args and args[0] == "--shared":
        shared = True
        args = args[1:]
    if not args:
        sys.exit(__doc__)
    for rel in args:
        land(os.path.relpath(os.path.realpath(rel), TOP) if os.path.isabs(rel) else rel, shared)


if __name__ == "__main__":
    main()
