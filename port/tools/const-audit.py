#!/usr/bin/env python3
"""Find uses of C macro constants whose type bindgen got wrong.

usage: const-audit.py [BUILD-DIR]        (default: build)

Bindgen evaluates an object-like macro to a bare integer and gives it a
default type (i32, or i64 when the value does not fit).  That is right for a
plain `#define N 64`, and wrong when the C definition carries a type:
`((Size) 0x3fffffff)`, `sizeof(x)`, `offsetof(...)`, `0xFFFFFFFFU`.  Arithmetic
on the mistyped constant then follows the wrong conversion rules.

RULES.md section 4 says every such constant gets a typed twin and an entry in
BLOCKLIST before it is used.  This script enforces it: for each integer
constant in the generated bindings, it looks up the `#define` in the C
headers, and if the definition looks typed and a ported Rust file uses the
name, it reports the use.  Exit status 1 if anything is reported.

A constant that is flagged but really is a plain int can be listed in
port/const-audit.allow, one name per line, with a comment saying why.

Only the standard library is used, so this runs with any Python 3.
"""

import glob
import os
import re
import sys

TOP = os.path.dirname(os.path.dirname(os.path.dirname(os.path.realpath(__file__))))
build = os.path.realpath(sys.argv[1]) if len(sys.argv) > 1 else os.path.join(TOP, "build")

candidates = glob.glob(os.path.join(build, "rust-target", "*", "build", "pg_sys*", "**", "bindings.rs"), recursive=True)
if not candidates:
    sys.exit(f"no generated bindings under {build}/rust-target: build first")
bindings = max(candidates, key=os.path.getmtime)

CONST = re.compile(r"^pub const (\w+): (i32|i64|u32|u64) = ", re.MULTILINE)
with open(bindings, encoding="utf-8") as f:
    constants = {m.group(1): m.group(2) for m in CONST.finditer(f.read())}
# the time zone library's private headers, bound apart (src/pg_sys/tz_wrapper.h)
tz_bindings = os.path.join(os.path.dirname(bindings), "tz_bindings.rs")
if os.path.exists(tz_bindings):
    with open(tz_bindings, encoding="utf-8") as f:
        for m in CONST.finditer(f.read()):
            constants.setdefault(m.group(1), m.group(2))
# added by p1: plpgsql.h and pl_gram.h, bound by the module crate's own
# build script (src/pl/plpgsql/src/build.rs); the newest of each name
module_bindings = {}
for path in glob.glob(os.path.join(build, "rust-target", "*", "build", "mod_*", "**", "*_bindings.rs"), recursive=True):
    name = os.path.basename(path)
    if name not in module_bindings or os.path.getmtime(path) > os.path.getmtime(module_bindings[name]):
        module_bindings[name] = path
for path in module_bindings.values():
    with open(path, encoding="utf-8") as f:
        for m in CONST.finditer(f.read()):
            constants.setdefault(m.group(1), m.group(2))

# name -> definition body, from every header bindgen could have read
defines = {}
DEFINE = re.compile(r"^[ \t]*#[ \t]*define[ \t]+(\w+)[ \t]+(.*)$")
for root in (os.path.join(TOP, "src", "include"), os.path.join(build, "src", "include"), os.path.join(TOP, "src", "timezone"),
             os.path.join(TOP, "src", "pl"), os.path.join(build, "src", "pl")):  # src/pl: added by p1
    for dirpath, _dirs, files in os.walk(root):
        for name in files:
            if not name.endswith(".h"):
                continue
            with open(os.path.join(dirpath, name), encoding="utf-8", errors="replace") as f:
                text = f.read().replace("\\\n", " ")
            for line in text.split("\n"):
                m = DEFINE.match(line)
                if m and m.group(1) in constants:
                    body = re.sub(r"/\*.*?\*/", "", m.group(2)).strip()
                    defines.setdefault(m.group(1), set()).add(body)

TYPED = re.compile(
    r"\bsizeof\b|\boffsetof\b"            # size_t
    r"|\(\s*[A-Za-z_]\w*(\s+\w+)*\s*\*?\s*\)\s*[\w(~-]"  # a cast
    r"|\b(0[xX][0-9a-fA-F]+|\d+)[uUlL]+\b"  # a suffixed literal
    r"|\b(U?INT64CONST|UINT64_C|INT64_C)\b"
)


def typed(name, seen=()):
    """Does the definition of this macro carry a C type other than int?"""
    for body in defines.get(name, ()):
        if TYPED.search(body):
            return body
        # one constant defined in terms of another
        for other in re.findall(r"\b[A-Za-z_]\w*\b", body):
            if other in defines and other != name and other not in seen:
                found = typed(other, seen + (name,))
                if found:
                    return f"{body}   [via {other}: {found}]"
    return None


allow = set()
allow_path = os.path.join(TOP, "port", "const-audit.allow")
if os.path.exists(allow_path):
    with open(allow_path, encoding="utf-8") as f:
        for line in f:
            line = line.split("#")[0].strip()
            if line:
                allow.add(line)

suspect = {}
for name in constants:
    if name in allow:
        continue
    body = typed(name)
    if body:
        suspect[name] = body

# every hand-written Rust file that could use a constant
sources = []
for pattern in ("src/backend/**/*.rs", "src/timezone/**/*.rs", "src/common/**/*.rs", "src/port/**/*.rs", "src/pg_sys/include/**/*.rs", "src/pg_sys/*.rs",
                "src/pl/**/*.rs"):  # src/pl: added by p1
    sources += glob.glob(os.path.join(TOP, pattern), recursive=True)
# and the Rust that generator scripts write into the build directory for a
# ported file to include (gen_guc_tables.pl's guc_tables.inc.rs)
sources += glob.glob(os.path.join(build, "src", "include", "**", "*.rs"), recursive=True)
# added by p1: the Rust the keyword-list generator writes for src/pl
sources += glob.glob(os.path.join(build, "src", "pl", "**", "*.rs"), recursive=True)

WORD = re.compile(r"\b[A-Za-z_]\w*\b")
problems = []
for path in sorted(set(sources)):
    if path.endswith("build.rs"):
        continue
    with open(path, encoding="utf-8") as f:
        for number, line in enumerate(f, 1):
            code = line.split("//")[0]
            if code.lstrip().startswith(("/*", "*")):
                continue
            for word in WORD.findall(code):
                if word in suspect:
                    problems.append((os.path.relpath(path, TOP) if path.startswith(TOP) else path, number, word))

for path, number, word in problems:
    print(f"{path}:{number}: {word} is {constants[word]} in the bindings, but C defines it as: {suspect[word]}")
if problems:
    print(f"\n{len(problems)} use(s) of mistyped constants: give each a typed twin and a BLOCKLIST entry")
    sys.exit(1)
print(f"const audit: {len(constants)} constants in the bindings, {len(suspect)} with a typed C definition, none used")
