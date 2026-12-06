#!/usr/bin/env python3
"""After a take: unite leftover conflicts in the list-like files and drop
the duplicates that two ports adding the same thing leave behind.
Run from the top of the checkout.  Prints what it changed."""
import re, subprocess, sys, os
pat = re.compile(r"<<<<<<< ours\n(.*?)=======\n(.*?)>>>>>>> theirs\n", re.S)
def unite(p):
    s = open(p).read()
    if "<<<<<<< ours" in s:
        s = pat.sub(lambda m: m.group(1) + m.group(2), s)
        open(p, "w").write(s); print("united", p)
# 1. manual_cfgs.h
p = "src/pg_sys/manual_cfgs.h"; unite(p)
s = open(p).read()
# Drop the second and later copies of a cfg block; everything else in the
# file (comments, an #include a cfg needs before its #ifdef) stays as it is.
seen = set(); dropped = 0
def keep_first(m):
    global dropped
    if m.group(1) in seen:
        dropped += 1
        return ""
    seen.add(m.group(1))
    return m.group(0)
new = re.sub(r"^#ifdef (\w+)\nPG_MANUAL_CFG\(\1\)\n#endif\n", keep_first, s, flags=re.M)
if new != s: open(p, "w").write(new); print("manual_cfgs.h:", dropped, "duplicate cfg block(s) dropped")
# 2. build.rs arrays
p = "src/pg_sys/build.rs"; unite(p)
s = open(p).read()
for arr in ("const MANUAL_CFGS", "const CONFIG_CFGS", "const SYSTEM_ALLOWLIST", "const BLOCKLIST"):
    if arr not in s: continue
    i = s.index(arr); j = s.index("\n];", i)
    seen = set(); out = []
    for line in s[i:j].split("\n"):
        m = re.match(r'\s*"([^"]+)",\s*$', line)
        if m:
            if m.group(1) in seen: print("dup dropped:", arr, m.group(1)); continue
            seen.add(m.group(1))
        out.append(line)
    s = s[:i] + "\n".join(out) + s[j:]
open(p, "w").write(s)
# 3. wrapper.h and system_headers.h duplicate includes
for p in ("src/pg_sys/wrapper.h",):
    unite(p)
    L = open(p).read().split("\n"); seen = set(); out = []
    for l in L:
        if l.startswith("#include "):
            if l in seen: print("dup include dropped:", l); continue
            seen.add(l)
        out.append(l)
    open(p, "w").write("\n".join(out))
# 4. lib.rs: duplicate `pub use` lines, and duplicate `pub mod x;` lines
#    inside the same enclosing module block
p = "src/pg_sys/lib.rs"; unite(p)
L = open(p).read().split("\n"); out = []
stack = []; seen_mod = set(); seen_use = set()
for l in L:
    k = l.strip()
    m = re.match(r"pub mod (\w+) \{$", k)
    if m: stack.append(m.group(1))
    elif k == "}" and stack: stack.pop()
    m = re.match(r"pub mod (\w+);$", k)
    if m:
        key = ("/".join(stack), m.group(1))
        if key in seen_mod: print("dup mod dropped:", key); continue
        seen_mod.add(key)
    if re.match(r"pub use [\w:]+::\*;$", k):
        if k in seen_use: print("dup use dropped:", k); continue
        seen_use.add(k)
    out.append(l)
open(p, "w").write("\n".join(out))
# 5. crate.rs module lists: only where a conflict is left; unite and sort the conflict region
for top in ("src/backend", "src/timezone", "src/common", "src/port", "src/pl"):  # src/pl: added by p1
    for root, d, files in os.walk(top):
        if "crate.rs" in files:
            p = os.path.join(root, "crate.rs"); s = open(p).read()
            if "<<<<<<< ours" in s:
                def f(m):
                    # a #[cfg]/#[path] line stays with the module after it
                    units, attrs = [], []
                    for l in (m.group(1) + m.group(2)).strip("\n").split("\n"):
                        if l.startswith("#["):
                            attrs.append(l)
                        else:
                            units.append("\n".join(attrs + [l]))
                            attrs = []
                    units = sorted(set(units), key=lambda u: u.split("\n")[-1])
                    return "\n".join(units + attrs) + "\n"
                open(p, "w").write(pat.sub(f, s)); print("module list united", p)
# 6. shared C files (port/RULES.md section 13): port/shared-c.tsv and the
#    three Meson lists of the files the server takes from Rust are sorted
#    lists; a conflict left in them is united and sorted
p = "port/shared-c.tsv"
if os.path.exists(p):
    s = open(p).read()
    if "<<<<<<< ours" in s:
        s = pat.sub(lambda m: m.group(1) + m.group(2), s)
        head = [l for l in s.split("\n") if l.startswith("#")]
        rows = sorted(set(l for l in s.split("\n") if l and not l.startswith("#")))
        open(p, "w").write("\n".join(head + rows) + "\n"); print("united", p)
entry = r"(?:  '[^']*',\n)*"
lst = re.compile(r"<<<<<<< ours\n(" + entry + r")=======\n(" + entry + r")>>>>>>> theirs\n")
for p, var in (("src/backend/meson.build", "backend_sources_rust"),
               ("src/common/meson.build", "common_sources_rust"),
               ("src/port/meson.build", "pgport_sources_rust")):
    s = open(p).read()
    m = re.search(r"^" + var + r" = (?:files\(|\[)\n((?:.*\n)*?)(?:\)|\])\n", s, re.M)
    if m and "<<<<<<< ours" in m.group(1):
        body = lst.sub(lambda c: c.group(1) + c.group(2), m.group(1))
        if "<<<<<<<" not in body:
            body = "".join(sorted(set(re.findall(r"  '[^']*',\n", body))))
            s = s[: m.start(1)] + body + s[m.end(1):]
            open(p, "w").write(s); print("united", var, "in", p)
# 7. anything still carrying conflict markers
import subprocess as _sp
_out = _sp.run(["git", "grep", "-l", "-E", "^(<<<<<<< |>>>>>>> )", "--", "src", "port", "Cargo.toml"], capture_output=True, text=True).stdout.strip()
_wt = _sp.run("grep -rlE '^(<<<<<<< |>>>>>>> )' src/pg_sys src/backend src/timezone src/common src/port src/pl --include=*.rs --include=*.h --include=*.toml --include=*.build 2>/dev/null", shell=True, capture_output=True, text=True).stdout.strip()
if _out or _wt: print("CONFLICT MARKERS LEFT IN:\n" + "\n".join(sorted(set((_out + "\n" + _wt).split()))))
