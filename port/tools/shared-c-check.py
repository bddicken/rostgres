#!/usr/bin/env python3
"""Check, before postgres is linked, that every shared C file is in exactly
one language in the server.

usage: shared-c-check.py --nm NM --list port/shared-c.tsv --stamp OUT
                         --rust librostgres_backend.a
                         --ported-c LIB.a [LIB.a ...]
                         --server-c LIB.a [LIB.a ...]

A file that frontend programs also compile (port/shared-c.tsv,
port/DECISIONS.md decision 3) is left out of the server's build by a list in
Meson (backend_sources_rust in src/backend/meson.build, common_sources_rust
in src/common, pgport_sources_rust in src/port), and its Rust port is linked
instead.  The same files are compiled once more as the server would compile
them, into libraries that nothing links (--ported-c: postgres_rust_c,
libpgcommon_srv_c, libpgport_srv_c).  The build fails here unless:

  1. every object in those libraries is a file listed in port/shared-c.tsv:
     the Meson lists name no file the list does not;
  2. every global symbol those objects define is defined by the Rust
     library: a file left out of the server whose Rust is not in the build
     (no "pub mod", a crate missing from src/backend/crate.rs, a function
     not ported) would otherwise pass the link whenever only loadable
     modules use it, and fail when one is loaded;
  3. no global symbol the Rust library defines is also defined by a C
     library linked on demand (--server-c: libpgcommon_srv, libpgport_srv):
     the linker takes nothing from such a library that the Rust library
     already defines, so a ported file still in the server's build would be
     dropped silently on macOS (ld64 loads the Rust library in whole first)
     and be a duplicate symbol on Linux only by the order of the command
     line.  For postgres_lib's own objects the link itself is the check,
     since they are linked as objects;
  4. a crate that holds only ports of listed files (SHARED_CRATES) defines
     no unmangled global symbol that those objects do not: no export the
     C does not have, and no Rust of a file that Meson does not compile on
     this platform (a replacement function of src/port whose C the C
     library makes unnecessary), which would otherwise take the C
     library's place in postgres unseen.

The stamp file is written only when all four hold.  nm is called as
"nm -g --defined-only", which both llvm-nm (macOS) and GNU nm accept.

Only the standard library is used, so this runs with any Python 3.
"""

import os
import re
import subprocess
import sys


# A member of the Rust library that belongs to Rust's own runtime crates.
RUNTIME_MEMBER = (
    r"\((core|compiler_builtins|alloc|std|panic_abort|panic_unwind|unwind|libc|"
    r"rustc_std_workspace_core|rustc_demangle|memchr|addr2line|gimli|object|"
    r"miniz_oxide|adler2?|hashbrown|std_detect|cfg_if)-[0-9a-f]+\."
)

# Crates that hold nothing but ports of files listed in port/shared-c.tsv
# (members of the Rust library are named <crate>-<hash>.<crate>...).
SHARED_CRATES = ("be_common-", "be_pgport-", "be_access_rmgrdesc-")


def defined_globals(nm, lib):
    """{member: set of symbols} for the global symbols each member defines."""
    proc = subprocess.run([nm, "-g", "--defined-only", lib], capture_output=True, text=True)
    out = proc.stdout
    if proc.returncode != 0:
        # Xcode's nm cannot read some members of Rust's own runtime crates
        # (core, compiler_builtins: LLVM bitcode of a newer LLVM than
        # Xcode's, "Unknown attribute kind"); it reports them and goes on
        # with the rest.  Those members are never a port.  A failure on any
        # other member is fatal; "no symbols" notes are not failures.
        bad = [
            l
            for l in proc.stderr.splitlines()
            if l.strip()
            and not l.endswith(": no symbols")
            and not re.search(RUNTIME_MEMBER, l)
        ]
        if bad or not out:
            sys.exit(f"shared-c-check: {nm} failed on {lib}:\n" + "\n".join(bad or [proc.stderr]))
    members = {}
    current = os.path.basename(lib)
    for line in out.splitlines():
        line = line.rstrip()
        if not line:
            continue
        if line.endswith(":") and " " not in line:
            # "lib.a(member.o):" (GNU nm) or "member.o:" (llvm-nm)
            name = line[:-1]
            if name.endswith(")") and "(" in name:
                name = name[name.index("(") + 1 : -1]
            # With thin LTO (Cargo.toml) rustc names each member after the
            # library's own crate first: rostgres_backend-<hash>.<crate>-
            # <hash>.<crate>...; drop that, so the name begins with the
            # member's crate as without LTO.
            m = re.match(r"[a-z0-9_]+-[0-9a-f]+\.([a-z0-9_]+-[0-9a-f]+\..*)$", name)
            current = m.group(1) if m else name
            members.setdefault(current, set())
            continue
        fields = line.split()
        if len(fields) < 2:
            continue
        kind, sym = fields[-2], fields[-1]
        # Undefined and weak symbols are not what this checks: a port's
        # exported functions and data are strong definitions, as the C's
        # are, while Rust's runtime (compiler_builtins) defines weak ones on
        # ELF that a C library could share a name with.
        if kind in ("U", "w", "v", "W", "V"):
            continue
        members.setdefault(current, set()).add(sym)
    return members


def main(argv):
    opts = {"--ported-c": [], "--server-c": []}
    key = None
    for arg in argv:
        if arg.startswith("--"):
            key = arg
            opts.setdefault(key, [])
            continue
        if key is None:
            sys.exit(__doc__)
        opts[key].append(arg)
    try:
        nm = opts["--nm"][0]
        listfile = opts["--list"][0]
        stamp = opts["--stamp"][0]
        rust = opts["--rust"][0]
    except (KeyError, IndexError):
        sys.exit(__doc__)

    listed = []
    with open(listfile, encoding="utf-8") as f:
        for line in f:
            if line.startswith("#") or not line.strip():
                continue
            listed.append(line.split("\t")[0])
    bases = [os.path.basename(p) for p in listed]

    errors = []

    # Rust's own runtime crates (compiler_builtins on ELF) define names a
    # port must not be credited with.
    rust_members = {
        m: s for m, s in defined_globals(nm, rust).items() if not re.search(RUNTIME_MEMBER, "(" + m)
    }
    rust_syms = set()
    for syms in rust_members.values():
        rust_syms |= syms
    ported_syms = set()

    for lib in opts["--ported-c"]:
        for member, syms in sorted(defined_globals(nm, lib).items()):
            if not member.endswith(".o") and not member.endswith(".obj"):
                continue
            ported_syms |= syms
            # Meson: [dir_]name.c.o; a thin archive (GNU ar, which Meson
            # uses on Linux for a library it does not install) names its
            # members by path: lib.a.p/name.c.o
            src = os.path.basename(member).rsplit(".", 1)[0]
            hits = [p for p, b in zip(listed, bases) if src == b or src.endswith("_" + b)]
            if len(hits) != 1:
                errors.append(
                    f"{os.path.basename(lib)}: {member} is left out of the server's "
                    f"build but matches {len(hits)} lines of {listfile}"
                )
                continue
            missing = sorted(syms - rust_syms)
            if missing:
                errors.append(
                    f"{hits[0]}: left out of the server's build, but the Rust library "
                    f"does not define {', '.join(missing)}"
                )

    for lib in opts["--server-c"]:
        for member, syms in sorted(defined_globals(nm, lib).items()):
            both = sorted(syms & rust_syms)
            if both:
                errors.append(
                    f"{os.path.basename(lib)}: {member} is still in the server's build, "
                    f"and the Rust library defines {', '.join(both)} too"
                )

    # 4. a crate that holds only ports of listed files exports nothing the
    # server's C build of those files does not define on this platform: no
    # extra export, and no Rust of a file that Meson does not compile here
    # (a replacement function of src/port that the C library provides).
    # A crate whose members cannot be found would pass this unseen: fat LTO
    # makes one member of the whole library (port/RULES.md, section 3).
    for crate in SHARED_CRATES:
        if not any(m.startswith(crate) for m in rust_members):
            errors.append(
                f"{os.path.basename(rust)} has no member of the crate {crate[:-1]}, "
                f"so check 4 cannot be made"
            )
    for member, syms in sorted(rust_members.items()):
        if not member.startswith(SHARED_CRATES):
            continue
        extra = sorted(
            s
            for s in syms - ported_syms
            if not re.match(r"_?_ZN\d", s)
            and not re.match(r"_?_R[A-Z]", s)
            and ".llvm." not in s
            and "anon." not in s
        )
        if extra:
            errors.append(
                f"{member}: the Rust defines {', '.join(extra)}, which no listed file's "
                f"C defines in the server's build here"
            )

    if errors:
        for e in errors:
            print("shared-c-check: " + e, file=sys.stderr)
        print(
            "shared-c-check: see port/tools/land.py --shared and port/shared-c.tsv",
            file=sys.stderr,
        )
        if os.path.exists(stamp):
            os.unlink(stamp)
        sys.exit(1)

    with open(stamp, "w", encoding="utf-8") as f:
        f.write("ok\n")


if __name__ == "__main__":
    main(sys.argv[1:])
