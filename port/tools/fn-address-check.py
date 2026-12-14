#!/usr/bin/env python3
"""Check, after postgres is linked, that every function whose address the
code compares has an address of its own, and that the expression
interpreter's step functions are distinct and end in jumps.

usage: fn-address-check.py --nm NM --objdump OBJDUMP --source-root DIR
                           --rust-lib LIBROSTGRES_BACKEND.A --stamp OUT
                           [--all-paths] POSTGRES

Where the C compares a function pointer with a function's address
(`ssup->comparator == ssup_datum_signed_cmp` in tuplesort.c,
`hashp->hash == string_hash` in dynahash.c), the port compares with that
function's address too (port/RULES.md, section 3).  That gives the C's
answer only while no other function has the same address.  rustc marks
every function `unnamed_addr`, so LLVM's function merging may give two
functions with identical bodies one address: within one module always,
and across crates under LTO once inlining has made their bodies the same.
Where the merged function is local, its symbol disappears and every use
of it becomes a use of the survivor, so a look for two symbols at one
address does not find that.  What prevents it is a section of its own:
LLVM never merges functions in different sections.  The C is not at risk:
clang neither marks C functions unnamed_addr nor merges them.

A.  Compared functions.  The functions are found twice:

  1. in the Rust source (src/, contrib/; build scripts left out): every
     `== Some(f)`, `!= Some(f)` (also `Some(f as <fn type>)`, and with
     the operands the other way round), `fn_addr_eq(.., f as <fn type>)`
     and `f as usize` (or `as *const`/`as *mut`) next to `==`/`!=`.
     These name the function in the source, so a comparison the
     optimizer removed, or one only a cassert build compiles, still
     counts;
  2. in the machine code of POSTGRES, whatever the source form (`==`,
     `as usize ==`, `PartialEq::eq`, a comparison of two pointers one of
     which inlining made constant, C comparing with a Rust function):
     the address of a function, materialized in a register (adrp+add,
     adr, a load from the GOT; lea, or an immediate, on x86-64) and
     carried through register moves along any path of the function's
     control flow, reaching an instruction that compares (cmp, cmn,
     ccmp, ccmn, subs, sub; cmp and sub on x86-64).

     With --all-paths (src/backend/meson.build gives it to a
     profile-guided build only), an operand counts only if it holds a
     function's address on every path to the comparison: the code of such
     a build reuses registers so that one holds a function's address on
     one path and a pointer on another, and the comparison of the pointer
     (cmp x8, x25 in get_restriction_variable) would otherwise count.  A
     comparison with an address hoisted out of a loop, or computed just
     before, still counts; on the LTO build without a profile both
     readings find the same functions.

  Then the check fails unless:

  3. every function of step 1 has, among the attributes right above its
     `extern "C" fn`, `#[unsafe(link_section =
     pg_sys::fn_address_section!("tag"))]`, with a tag of at most 9
     characters that no other function has;
  4. every function of step 1 or 2 that the Rust library defines is, in
     the Rust library, in a section named for that tag (__TEXT,__pgfa_tag
     in Mach-O, .text.pgfa.tag in ELF) and alone there;
  5. no other function symbol in POSTGRES has the address of a function
     of step 1 or 2 (a linker that folds identical code, which nothing
     here asks for, would give it one); and, on macOS, where sections
     survive the link, such a function of step 4 begins in its own section
     in POSTGRES too (code split off a function, below, may go elsewhere;
     its entry may not).

B.  The expression interpreter (execExprInterp.rs).  ExecReadyInterpretedExpr
  stores a step function's address in each step, ExecEvalStepOp maps the
  address back to the opcode through a table keyed by address, and each
  step function ends by jumping to the next one.  The check reads the
  entries of DISPATCH_TABLE and EEO_FUSIONS from the source and fails
  unless:

  6. each entry has its function in POSTGRES (a step merged into another
     has lost its symbol), at an address no other entry has, and does not
     begin with a branch to another entry (a thunk left by merging); only
     the opcodes whose C labels are one label (the helper
     CASE_A_OR_B_OR_C stands for EEO_CASE(A) EEO_CASE(B) EEO_CASE(C)) may
     share a function;
  7. no step function (every CASE_* and EEO_FUSED* function of the file)
     has a path from a call to a return that passes nothing but the
     epilogue: a step whose dispatch did not become a jump would call the
     next step and return its result, one stack frame per step.  Cassert
     builds also assert this at run time (EEO_CHECK_STACK).  A part the
     compiler split off a step function and placed elsewhere (name.cold,
     name.cold.1, name.part.1: hot/cold or machine function splitting, which
     a profile-guided build may do) is checked as the step function is.

The stamp file, written only when all hold, lists the compared functions
and the number of step functions checked.  nm is called as "nm -n" and
"nm -n -C" (llvm-nm on macOS, GNU nm on Linux; both demangle Rust's v0
names), objdump as "objdump -d --no-show-raw-insn" and "objdump -t"
(llvm-objdump or GNU objdump).  The GOT is read with dyld_info on macOS
and from the ELF file itself on Linux.  The machine-code steps know
AArch64 and x86-64; on any other architecture they fail, so that a port
to one starts by teaching them.  Only the standard library is used.
"""

import os
import re
import struct
import subprocess
import sys

# Directories of the Rust source.  The machine code checked is postgres's
# only; a module's comparisons are found in the source alone (none today).
RUST_DIRS = ("src", "contrib")

INTERP = "src/backend/executor/execExprInterp.rs"

IDENT = r"([A-Za-z_][A-Za-z_0-9]*)"
# `Some(f)` or `Some(f as unsafe extern "C" fn(...))`
SOME_FN = r"Some\(\s*" + IDENT + r"\s*(?:\)|as\s+(?:unsafe\s+)?(?:extern\s+\"C\"\s+)?fn\b)"
PATTERNS = (
    re.compile(r"(?:==|!=)\s*" + SOME_FN),
    re.compile(r"Some\(\s*" + IDENT + r"\s*\)\s*(?:==|!=)"),
    re.compile(r"Some\(\s*" + IDENT + r"\s+as\s[^;{}]*?\)\)\s*(?:==|!=)"),
    re.compile(r"fn_addr_eq\(\s*" + IDENT + r"\s+as\s"),
    re.compile(r"fn_addr_eq\([^;]*?,\s*" + IDENT + r"\s+as\s"),
    re.compile(r"(?:==|!=)\s*" + IDENT + r"\s+as\s+(?:usize|isize|\*const|\*mut)\b"),
    re.compile(r"\b" + IDENT + r"\s+as\s+(?:usize|isize|\*const\s+\w+|\*mut\s+\w+)\s*(?:==|!=)"),
)
CASTS = 5  # PATTERNS from here on match casts, which a variable can have too
TAG_RE = re.compile(r'link_section\s*=\s*pg_sys::fn_address_section!\("(\w+)"\)')
MAX_TAG = 9  # Mach-O: 16 characters for a section name, "__pgfa_" is 7
# A part of a function that the compiler split off and placed elsewhere
# (hot/cold splitting and machine function splitting, which profile-guided
# builds may do): name.cold, name.cold.1, name.part.1.
SPLIT = re.compile(r"\.(?:cold|split|part)(?:\.\d+)?$")


def fail(msg):
    sys.exit("fn-address-check: " + msg)


def run(cmd):
    proc = subprocess.run(cmd, capture_output=True, text=True, errors="replace")
    if proc.returncode != 0:
        fail(f"{' '.join(cmd)} failed:\n{proc.stderr}")
    return proc.stdout


# ---------------------------------------------------------------------------
# The source


def rust_sources(source_root):
    """(relative path, text) of each Rust source."""
    for top in RUST_DIRS:
        for root, dirs, files in os.walk(os.path.join(source_root, top)):
            dirs[:] = sorted(d for d in dirs if d != "target")
            for f in sorted(files):
                if not f.endswith(".rs") or f == "build.rs":
                    continue
                path = os.path.join(root, f)
                with open(path, encoding="utf-8", errors="replace") as fh:
                    yield os.path.relpath(path, source_root), fh.read()


def strip_comments(text):
    """text with // and /* */ comments blanked, lines kept."""
    return re.sub(
        r"//[^\n]*|/\*.*?\*/",
        lambda m: re.sub(r"[^\n]", " ", m.group(0)),
        text,
        flags=re.S,
    )


def compared_in_source(sources):
    """{name: [file:line, ...]} of each function compared by address."""
    found = {}
    for rel, text in sources:
        code = strip_comments(text)
        for k, pat in enumerate(PATTERNS):
            for m in pat.finditer(code):
                line = code.count("\n", 0, m.start()) + 1
                found.setdefault(m.group(1), []).append((f"{rel}:{line}", k >= CASTS))
    return found


def definitions(sources):
    """{name: [(file:line, tag or None, extern "C"), ...]} of each function
    defined at the start of a line."""
    defs = {}
    fn_re = re.compile(
        r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const\s+)?(?:unsafe\s+)?(extern\s+\"C\"\s+)?fn\s+"
        + IDENT
        + r"\s*[(<]",
        re.M,
    )
    for rel, text in sources:
        lines = text.split("\n")
        for m in fn_re.finditer(text):
            n = text.count("\n", 0, m.start())
            tag = None
            i = n - 1
            # the attributes and comments right above the definition
            while i >= 0 and lines[i].strip().startswith(("#[", "//", "/*", "*")):
                t = TAG_RE.search(lines[i])
                if t:
                    tag = t.group(1)
                i -= 1
            defs.setdefault(m.group(2), []).append((f"{rel}:{n + 1}", tag, bool(m.group(1))))
    return defs


def interp_entries(source_root):
    """The interpreter's table entries, from the source.

    Returns (entries, groups): entries is a list of (label, demangled name
    without paths), one per DISPATCH_TABLE and EEO_FUSIONS entry; groups
    maps a label to the set of labels whose C labels are one label.
    """
    with open(os.path.join(source_root, INTERP), encoding="utf-8") as fh:
        text = fh.read()
    m = re.search(r"^static DISPATCH_TABLE\b[^=]*=\s*\[(.*?)^\];", text, re.M | re.S)
    if not m:
        fail(f"no DISPATCH_TABLE in {INTERP}")
    entries = []
    for e in re.findall(r"(CASE_EEOP_\w+(?:::<\w+>)?)\s*,", strip_comments(m.group(1))):
        entries.append((e, e))
    m = re.search(r"^static EEO_FUSIONS\b[^=]*=\s*\[(.*?)^\];", text, re.M | re.S)
    if not m:
        fail(f"no EEO_FUSIONS in {INTERP}")
    for n, args in re.findall(r"fuse([1234])::<([^>]*)>\(\)", strip_comments(m.group(1))):
        args = ", ".join(a.strip() for a in args.split(","))
        entries.append((f"fuse{n}::<{args}>", f"EEO_FUSED{n}::<{args}>"))
    nf = re.search(r"const EEO_NFUSIONS: usize = (\d+);", text)
    nfused = sum(1 for label, _ in entries if label.startswith("fuse"))
    if not nf or int(nf.group(1)) != nfused:
        fail(f"read {nfused} entries of EEO_FUSIONS in {INTERP}, which says {nf.group(1) if nf else '?'}")
    groups = {}
    for helper in re.findall(r"fn CASE_(\w+_OR_\w+)\s*[(<]", text):
        labels = {"CASE_EEOP_" + part for part in helper.split("_OR_")}
        for label in labels:
            groups[label] = labels
    return entries, groups


# ---------------------------------------------------------------------------
# The binary


def is_label(name):
    """Assembler-local labels: Mach-O section starts "ltmp0", "l_...",
    "L...", ELF mapping symbols "$x", "$d", ".L..."."""
    return bool(re.match(r"(ltmp\d+$|l_|L|\$|\.L)", name))


def code_symbols(nm, binary, sections=None):
    """{address: [name, ...]} of every function symbol, local or global.
    On macOS, also fills sections ({name: section}): the sections survive
    the link there, so where a function's entry ended up can be read from
    postgres itself."""
    syms = {}
    if sys.platform == "darwin":
        # llvm-nm -m: "addr (__TEXT,__text) [external] name".  Code may
        # also be in __text_* sections (a profile-guided build's hot and
        # cold code, where the linker or compiler splits it).
        for line in run([nm, "-n", "-m", binary]).splitlines():
            m = re.match(r"([0-9a-f]+) \(__TEXT,(__text\w*|__pgfa_\w+)\) .*? (\S+)$", line)
            if m and not is_label(m.group(3)):
                syms.setdefault(int(m.group(1), 16), []).append(m.group(3))
                if sections is not None:
                    sections[m.group(3)] = m.group(2)
    else:
        for line in run([nm, "-n", binary]).splitlines():
            f = line.split()
            if len(f) == 3 and f[1] in ("t", "T", "W", "i") and not is_label(f[2]):
                syms.setdefault(int(f[0], 16), []).append(f[2])
    return syms


def demangled_symbols(nm, binary):
    """{mangled: demangled} of every symbol nm -n lists, in the same order."""
    plain = [line.split(None, 2) for line in run([nm, "-n", binary]).splitlines()]
    dem = [line.split(None, 2) for line in run([nm, "-n", "-C", binary]).splitlines()]
    if len(plain) != len(dem):
        fail(f"{nm} -n and {nm} -n -C list different numbers of symbols")
    out = {}
    for p, d in zip(plain, dem):
        if len(p) == 3 and len(d) == 3:
            out[p[2]] = d[2]
    return out


def got_slots(binary):
    """{slot address: target address} of the GOT slots that hold an address
    within the program itself."""
    slots = {}
    with open(binary, "rb") as fh:
        head = fh.read(4)
    if head == b"\x7fELF":
        slots = elf_got(binary)
    elif head in (b"\xcf\xfa\xed\xfe", b"\xfe\xed\xfa\xcf"):
        out = run(["dyld_info", "-fixups", binary])
        for line in out.splitlines():
            f = line.split()
            # __DATA_CONST __got 0x100B76CB8 rebase 0x10091121C
            if len(f) == 5 and f[1] in ("__got", "__auth_got") and f[3] == "rebase":
                slots[int(f[2], 16)] = int(f[4], 16)
    else:
        fail(f"{binary}: neither ELF nor Mach-O")
    return slots


def elf_got(binary):
    """The GOT of a 64-bit little-endian ELF file: each slot's value, or,
    in a position-independent program, its RELATIVE relocation's addend."""
    with open(binary, "rb") as fh:
        data = fh.read()
    if data[4] != 2 or data[5] != 1:
        fail(f"{binary}: only 64-bit little-endian ELF is read")
    shoff, = struct.unpack_from("<Q", data, 0x28)
    shentsize, shnum, shstrndx = struct.unpack_from("<HHH", data, 0x3A)
    secs = []
    for i in range(shnum):
        name, typ, _, addr, off, size, _, _, _, entsize = struct.unpack_from(
            "<IIQQQQIIQQ", data, shoff + i * shentsize
        )
        secs.append((name, typ, addr, off, size, entsize))
    stroff = secs[shstrndx][3]

    def secname(s):
        end = data.index(b"\0", stroff + s[0])
        return data[stroff + s[0] : end].decode()

    slots = {}
    gots = [s for s in secs if secname(s) in (".got", ".got.plt")]
    for s in gots:
        for a in range(0, s[4] - s[4] % 8, 8):
            slots[s[2] + a], = struct.unpack_from("<Q", data, s[3] + a)
    # R_AARCH64_RELATIVE (1027), R_X86_64_RELATIVE (8)
    for s in secs:
        if s[1] != 4:  # SHT_RELA
            continue
        for a in range(s[3], s[3] + s[4], 24):
            off, info, addend = struct.unpack_from("<QQq", data, a)
            if (info & 0xFFFFFFFF) in (1027, 8) and off in slots:
                slots[off] = addend
    return slots


def section_of(objdump, lib):
    """{name: {section, ...}} of every function symbol the Rust library
    defines.  A name that thin LTO promoted (name.llvm.<hash>) is listed
    under its name in postgres, which has no suffix on macOS."""
    out = {}
    line_re = re.compile(
        r"([0-9a-f]{8,16}) (.{7}) (\S+)\s+(?:[0-9a-f]{8,16}\s+)?(?:\.hidden\s+|\.protected\s+)?(\S+)$"
    )
    for line in run([objdump, "-t", lib]).splitlines():
        # "addr flags section [size] [.hidden] name"; flags are 7 characters
        m = line_re.match(line)
        if not m or "F" not in m.group(2) or m.group(3) in ("*UND*", "*ABS*"):
            continue
        if is_label(m.group(4)):
            continue
        for name in {m.group(4), re.sub(r"\.llvm\.\d+$", "", m.group(4))}:
            out.setdefault(name, set()).add(m.group(3))
    if not any(pgfa_tag(s) for secs in out.values() for s in secs):
        fail(f"read no function in a section of its own from {objdump} -t {lib}")
    return out


def pgfa_tag(section):
    m = re.match(r"(?:__TEXT,__pgfa_|\.text\.pgfa\.)(\w+)$", section)
    return m.group(1) if m else None


# ---------------------------------------------------------------------------
# Machine code


class Insn:
    __slots__ = ("addr", "op", "args")

    def __init__(self, addr, op, args):
        self.addr = addr
        self.op = op
        self.args = args


def functions(objdump, binary, want):
    """Yield (name, [Insn]) for each function of the binary's disassembly
    for which want(name) is true, and for the others (name, None)."""
    proc = subprocess.Popen(
        [objdump, "-d", "--no-show-raw-insn", binary],
        stdout=subprocess.PIPE,
        text=True,
        errors="replace",
    )
    name = None
    insns = None
    head = re.compile(r"([0-9a-f]+) <(.+)>:$")
    line_re = re.compile(r"\s*([0-9a-f]+):\s+(\S+)\s*(.*)$")
    for line in proc.stdout:
        line = line.rstrip("\n")
        m = head.match(line)
        if m:
            if name is not None:
                yield name, insns
            name = m.group(2)
            insns = [] if want(name) else None
            continue
        if insns is None:
            continue
        m = line_re.match(line)
        if m:
            insns.append(Insn(int(m.group(1), 16), m.group(2), m.group(3)))
    if name is not None:
        yield name, insns
    if proc.wait() != 0:
        fail(f"{objdump} -d {binary} failed")


def split_args(args):
    """Operands, split at commas outside brackets and parentheses, without
    a trailing comment."""
    args = re.split(r"\s(?://|;|#\s|##)\s", " " + args + " ", maxsplit=1)[0].strip()
    out, depth, cur = [], 0, ""
    for c in args:
        if c in "[(":
            depth += 1
        elif c in "])":
            depth -= 1
        if c == "," and depth == 0:
            out.append(cur.strip())
            cur = ""
        else:
            cur += c
    if cur.strip():
        out.append(cur.strip())
    return out


def target_of(args):
    """The address a branch, adr or adrp names ("0x1234 <sym>", "1234 <sym>")."""
    m = re.search(r"(?:^|,)\s*(?:0x)?([0-9a-f]+)(?:\s+<[^>]*>)?\s*$", args.split("//")[0])
    return int(m.group(1), 16) if m else None


def imm(s):
    s = s.strip().lstrip("#$")
    try:
        return int(s, 0)
    except ValueError:
        return None


class Arch:
    """What the analysis needs of an instruction set."""


class AArch64(Arch):
    CALLS = ("bl", "blr", "blraa", "blrab", "blraaz", "blrabz")
    RETS = ("ret", "retaa", "retab")
    JUMPS = ("br", "braa", "brab", "braaz", "brabz")
    NODEF = {
        "cmp", "cmn", "tst", "ccmp", "ccmn", "fcmp", "fcmpe", "fccmp", "fccmpe",
        "prfm", "prfum", "nop", "hint", "dmb", "dsb", "isb", "msr", "brk", "udf",
        "bti", "pacibsp", "paciasp", "autibsp", "autiasp", "sys", "clrex", "csdb",
        "yield", "sev", "sevl", "wfe", "wfi", "b", "cbz", "cbnz", "tbz", "tbnz",
    }
    COMPARES = ("cmp", "cmn", "ccmp", "ccmn")
    SUBTRACTS = ("subs", "sub", "adds")
    CLOBBERED = tuple(f"x{i}" for i in list(range(19)) + [30])
    REG = re.compile(r"^[xw](\d+)$")
    # a vector register, whole or one lane: v1, v1.2d, q1, d1, v1[0], v1.d[0]
    VREG = re.compile(r"^[vqdsh](\d+)(?:\.\w+)?(?:\[\d+\])?$")

    def reg(self, s):
        s = s.strip()
        m = self.REG.match(s)
        if m:
            return "x" + m.group(1)
        m = self.VREG.match(s)
        return "v" + m.group(1) if m else None

    def base(self, mnem):
        return mnem.split(".")[0]

    def value(self, operand, state):
        """What an operand may hold: a register's state, nothing for an
        immediate or the zero register."""
        r = self.reg(operand.split()[0].rstrip(","))
        if r is None:
            return frozenset()
        if "," in operand or " " in operand.strip():
            return frozenset({UNKNOWN})  # shifted or extended: not an address
        return state.get(r, frozenset({UNKNOWN}))

    def is_uncond(self, mnem):
        return mnem == "b" or mnem in self.JUMPS or mnem in self.RETS

    def branch_target(self, mnem, args):
        if mnem == "b" or mnem.startswith("b.") or mnem in ("cbz", "cbnz", "tbz", "tbnz"):
            return target_of(args)
        return None

    def defs(self, mnem, ops):
        """Registers an instruction writes."""
        b = self.base(mnem)
        out = []
        if b in self.CALLS:
            return list(self.CLOBBERED)
        wb = None
        for o in ops:
            m = re.match(r"\[(\w+)(?:,[^\]]*)?\]!$", o)
            if m:
                wb = m.group(1)
        # post-index: "[x8], #0x10"
        if len(ops) >= 2 and re.match(r"\[(\w+)\]$", ops[-2]) and imm(ops[-1]) is not None:
            wb = re.match(r"\[(\w+)\]$", ops[-2]).group(1)
        if wb:
            out.append(wb)
        if b in self.NODEF or b.startswith("b.") or b in self.JUMPS or b in self.RETS:
            return [self.reg(r) for r in out if self.reg(r)]
        if b.startswith("st"):
            if b.startswith(("stxr", "stlxr", "stxp", "stlxp")):
                out.append(ops[0])
            return [self.reg(r) for r in out if self.reg(r)]
        if b in ("ldp", "ldnp", "ldxp", "ldaxp", "ldpsw") or b.startswith(
            ("swp", "ldadd", "ldclr", "ldeor", "ldset", "ldsmax", "ldsmin", "ldumax", "ldumin")
        ):
            out += ops[:2]
        elif b.startswith("casp"):
            out += ops[:2]
        elif ops:
            out.append(ops[0])
        return [self.reg(r) for r in out if self.reg(r)]

    def transfer(self, insn, state, got, on_compare):
        """Update state ({reg: frozenset of ("p", page) or ("a", addr)}) for
        one instruction; call on_compare(values) at a comparison."""
        mnem = insn.op
        b = self.base(mnem)
        ops = split_args(insn.args)
        if b in self.COMPARES or b in self.SUBTRACTS:
            srcs = ops[:2] if b in self.COMPARES else ops[1:3]
            if len(srcs) == 2:
                on_compare(self.value(srcs[0], state), self.value(srcs[1], state), insn)
        new = None
        if b == "adrp" and len(ops) == 2:
            t = target_of(insn.args)
            if t is not None:
                new = frozenset({("p", t)})
        elif b == "adr" and len(ops) == 2:
            t = target_of(insn.args)
            if t is not None:
                new = frozenset({("a", t)})
        elif b == "add" and len(ops) == 3 and self.reg(ops[1]) in state and imm(ops[2]) is not None:
            k = imm(ops[2])
            new = frozenset(("a", v + k) for t, v in state[self.reg(ops[1])] if t == "p") or None
        elif b == "add" and len(ops) == 4 and self.reg(ops[1]) in state and ops[3] == "lsl #12":
            k = imm(ops[2]) << 12
            new = frozenset(("p", v + k) for t, v in state[self.reg(ops[1])] if t == "p") or None
        elif b == "ldr" and len(ops) == 2:
            m = re.match(r"\[(\w+)(?:,\s*#?([-0-9a-fx]+))?\]$", ops[1])
            if m and self.reg(m.group(1)) in state:
                # a register offset ("[x8, x9]") is not a GOT slot's
                k = imm(m.group(2)) if m.group(2) else 0
                if k is not None:
                    vals = {got[v + k] for t, v in state[self.reg(m.group(1))] if t == "p" and v + k in got}
                    new = frozenset(("a", v) for v in vals) or None
            elif not ops[1].startswith("["):
                t = target_of(insn.args)
                if t in got:
                    new = frozenset({("a", got[t])})
        elif b in ("mov", "ins") and len(ops) == 2 and "[" in ops[0] and self.reg(ops[0]):
            # one lane of a vector: the others keep what they held
            v = self.reg(ops[0])
            new = state.get(v, frozenset({UNKNOWN})) | state.get(self.reg(ops[1]), frozenset({UNKNOWN}))
        elif b in ("mov", "dup", "fmov") and len(ops) == 2 and self.reg(ops[1]) in state:
            new = state[self.reg(ops[1])]
        elif b == "cmeq" and len(ops) == 3:
            on_compare(self.value(ops[1], state), self.value(ops[2], state), insn)
        elif b == "orr" and len(ops) == 3 and ops[1] in ("xzr", "wzr") and self.reg(ops[2]) in state:
            new = state[self.reg(ops[2])]
        for r in self.defs(mnem, ops):
            state.pop(r, None)
        if new is not None and ops and self.reg(ops[0]):
            state[self.reg(ops[0])] = new

    EPILOGUE = re.compile(
        r"^(ldp\s+[xd]\d+, [xd]\d+, \[sp.*|ldr\s+[xd]\d+, \[sp.*|add\s+sp, sp, .*|"
        r"sub\s+sp, x29, .*|mov\s+sp, x29|nop|autiasp|autibsp|hint\s+#\d+)$"
    )

    def is_epilogue(self, insn):
        return bool(self.EPILOGUE.match(f"{insn.op} {insn.args.split('//')[0].split(';')[0].strip()}".strip()))


class X86_64(Arch):
    CALLS = ("call", "callq")
    RETS = ("ret", "retq")
    COMPARES = ("cmp", "cmpq", "cmpl")
    SUBTRACTS = ("sub", "subq")
    CLOBBERED = ("rax", "rcx", "rdx", "rsi", "rdi", "r8", "r9", "r10", "r11")
    NAMES = {}
    for _r in ("ax", "bx", "cx", "dx", "si", "di", "bp", "sp"):
        for _p in ("r", "e", ""):
            NAMES[_p + _r] = "r" + _r
    for _i in range(8, 16):
        for _s in ("", "d", "w", "b"):
            NAMES[f"r{_i}{_s}"] = f"r{_i}"
    for _i in range(32):
        for _p in ("x", "y", "z"):
            NAMES[f"{_p}mm{_i}"] = f"xmm{_i}"

    def base(self, mnem):
        return mnem

    def value(self, operand, state):
        if operand.startswith("$"):
            v = imm(operand)
            return frozenset({("a", v)}) if v is not None else frozenset()
        r = self.reg(operand)
        if r is None:
            return frozenset({UNKNOWN})  # memory
        return state.get(r, frozenset({UNKNOWN}))

    def reg(self, s):
        s = s.strip().lstrip("%")
        return self.NAMES.get(s)

    def is_uncond(self, mnem):
        return mnem in ("jmp", "jmpq") or mnem in self.RETS or mnem in ("ud2",)

    def branch_target(self, mnem, args):
        if mnem.startswith("j") and "*" not in args:
            return target_of(args)
        return None

    def defs(self, mnem, ops):
        if mnem in self.CALLS:
            return list(self.CLOBBERED)
        if mnem.startswith(("cmp", "test", "j", "push", "nop", "ret", "ud2", "bt")) or not ops:
            return []
        if mnem.startswith(("mov", "lea", "pop", "add", "sub", "and", "or", "xor", "shl", "shr",
                            "sar", "imul", "cmov", "set", "neg", "not", "inc", "dec")):
            r = self.reg(ops[-1])
            return [r] if r else []
        if mnem.startswith(("cqo", "cqto", "cltq", "cdq", "cltd")):
            return ["rax", "rdx"]
        if mnem.startswith(("div", "idiv", "mul")):
            return ["rax", "rdx"]
        r = self.reg(ops[-1])
        return [r] if r else []

    def transfer(self, insn, state, got, on_compare):
        mnem = insn.op
        ops = split_args(insn.args)
        comment = re.search(r"#+\s*(?:0x)?([0-9a-f]+)\s*<", insn.args)
        if (mnem in self.COMPARES or mnem in self.SUBTRACTS) and len(ops) == 2:
            on_compare(self.value(ops[0], state), self.value(ops[1], state), insn)
        new = None
        if mnem in ("lea", "leaq") and comment and "%rip" in insn.args:
            new = frozenset({("a", int(comment.group(1), 16))})
        elif mnem in ("mov", "movq") and comment and "%rip" in insn.args and len(ops) == 2 and self.reg(ops[1]):
            t = int(comment.group(1), 16)
            if t in got:
                new = frozenset({("a", got[t])})
        elif mnem in ("mov", "movq", "movl") and len(ops) == 2 and ops[0].startswith("$") and imm(ops[0]) is not None:
            new = frozenset({("a", imm(ops[0]))})
        elif mnem in ("mov", "movq", "vmovq", "movddup", "vmovddup", "vpbroadcastq") and len(
            ops
        ) == 2 and self.reg(ops[0]) in state:
            new = state[self.reg(ops[0])]
        elif mnem in ("pshufd", "vpshufd") and len(ops) == 3 and self.reg(ops[1]) in state:
            new = state[self.reg(ops[1])]
        elif mnem in ("punpcklqdq", "punpckhqdq") and len(ops) == 2 and self.reg(ops[1]):
            new = self.value(ops[0], state) | self.value(ops[1], state)
        elif mnem in ("pcmpeqq", "vpcmpeqq") and len(ops) >= 2:
            on_compare(self.value(ops[0], state), self.value(ops[1], state), insn)
        for r in self.defs(mnem, ops):
            state.pop(r, None)
        if new is not None and ops and self.reg(ops[-1]):
            state[self.reg(ops[-1])] = new

    def is_epilogue(self, insn):
        text = f"{insn.op} {insn.args}".strip()
        return bool(re.match(r"^(popq?\s+%\w+|addq?\s+\$\S+,\s*%rsp|leaveq?|nop\w*.*|"
                             r"movq?\s+%rbp,\s*%rsp|leaq?\s+-?\S*\(%rbp\),\s*%rsp)$", text))


def arch_of(binary):
    with open(binary, "rb") as fh:
        head = fh.read(20)
    if head[:4] == b"\x7fELF":
        machine, = struct.unpack_from("<H", head, 18)
        return {183: AArch64, 62: X86_64}.get(machine)
    if head[:4] == b"\xcf\xfa\xed\xfe":
        cputype, = struct.unpack_from("<I", head, 4)
        return {0x0100000C: AArch64, 0x01000007: X86_64}.get(cputype)
    return None


def blocks(arch, insns):
    """Basic blocks: (list of instruction indices, successor block starts)."""
    index = {insn.addr: i for i, insn in enumerate(insns)}
    leaders = {0}
    for i, insn in enumerate(insns):
        t = arch.branch_target(insn.op, insn.args)
        if t is not None and t in index:
            leaders.add(index[t])
        if t is not None or arch.is_uncond(insn.op) or insn.op in arch.CALLS:
            if i + 1 < len(insns):
                leaders.add(i + 1)
    starts = sorted(leaders)
    out = {}
    for k, s in enumerate(starts):
        end = starts[k + 1] if k + 1 < len(starts) else len(insns)
        last = insns[end - 1]
        succ = []
        t = arch.branch_target(last.op, last.args)
        if t is not None and t in index:
            succ.append(index[t])
        if not arch.is_uncond(last.op) and end < len(insns):
            succ.append(end)
        out[s] = (list(range(s, end)), succ)
    return out


UNKNOWN = ("u", 0)


def compares(arch, insns, got, fn_addrs, all_paths=False):
    """The comparisons in one function that may involve a function's
    address: (needs, pairs, where), where needs holds each function
    address compared, on some path, with a value that may be anything,
    pairs each two function addresses compared with each other, and where
    maps each to the instructions.

    A register's state is the set of what it may hold: ("p", page),
    ("a", address) or UNKNOWN; a register not in the state is UNKNOWN."""
    needs, pairs, where = set(), set(), {}
    bl = blocks(arch, insns)
    state_in = {0: {}}
    work = [0]

    def on_compare(a, b, insn):
        fa = {v for t, v in a if t == "a" and v in fn_addrs}
        fb = {v for t, v in b if t == "a" and v in fn_addrs}
        if all_paths:
            # an operand counts only if it holds a function's address on
            # every path to the comparison
            fa = fa if len(fa) == len(a) else set()
            fb = fb if len(fb) == len(b) else set()
        for f in fa | fb:
            where.setdefault(f, set()).add(insn.addr)
        if UNKNOWN in b:
            needs.update(fa)
        if UNKNOWN in a:
            needs.update(fb)
        for f in fa:
            for g in fb:
                if f != g:
                    pairs.add((min(f, g), max(f, g)))

    while work:
        s = work.pop()
        state = dict(state_in[s])
        for i in bl[s][0]:
            arch.transfer(insns[i], state, got, on_compare)
        for n in bl[s][1]:
            old = state_in.get(n)
            if old is None:
                merged = dict(state)
            else:
                merged = {}
                for r in set(old) | set(state):
                    merged[r] = old.get(r, frozenset({UNKNOWN})) | state.get(r, frozenset({UNKNOWN}))
            if merged != old:
                state_in[n] = merged
                work.append(n)
    return needs, pairs, where


def materializes(arch, insns, fn_pages, got):
    """Cheap filter: does the function load a page or an address that may
    lead to a function's address?"""
    if isinstance(arch, AArch64):
        for insn in insns:
            if insn.op in ("adrp", "adr") or (insn.op == "ldr" and "[" not in insn.args):
                t = target_of(insn.args)
                if t is not None and (t & ~0xFFF in fn_pages or t in got):
                    return True
        return False
    for insn in insns:
        if "%rip" in insn.args or "$0x" in insn.args:
            return True
    return False


def calls_then_returns(arch, insns):
    """Instructions that call and are followed, along some path, by nothing
    but the epilogue and a return: a call in tail position not made a jump."""
    index = {insn.addr: i for i, insn in enumerate(insns)}
    bad = []
    for i, insn in enumerate(insns):
        if arch.base(insn.op) not in arch.CALLS:
            continue
        todo, seen = [i + 1], set()
        while todo:
            j = todo.pop()
            while j < len(insns) and j not in seen:
                seen.add(j)
                nxt = insns[j]
                if nxt.op in arch.RETS:
                    bad.append(insn)
                    todo = []
                    break
                if arch.is_epilogue(nxt):
                    j += 1
                    continue
                t = arch.branch_target(nxt.op, nxt.args)
                if (nxt.op == "b" or nxt.op in ("jmp", "jmpq")) and t in index:
                    j = index[t]
                    continue
                break
    return bad


# ---------------------------------------------------------------------------


def main(argv):
    opts = {}
    rest = []
    it = iter(argv)
    keys = ("--nm", "--objdump", "--source-root", "--rust-lib", "--stamp")
    all_paths = False
    for arg in it:
        if arg == "--all-paths":
            all_paths = True
        elif arg in keys:
            opts[arg] = next(it, None)
        else:
            rest.append(arg)
    if None in opts.values() or len(opts) != len(keys) or len(rest) != 1:
        sys.exit(__doc__)
    binary = rest[0]
    nm, objdump, root = opts["--nm"], opts["--objdump"], opts["--source-root"]
    arch_cls = arch_of(binary)
    if arch_cls is None:
        fail(f"{binary}: the machine-code steps know AArch64 and x86-64 only")
    arch = arch_cls()

    errors = []
    sources = list(rust_sources(root))
    in_source = compared_in_source(sources)
    defs = definitions(sources)

    # 3: the attribute in the source.  A name the Rust does not define is
    # a C function, which needs nothing, or (after a cast) not a function.
    tags = {}
    source_compared = {}
    for name in sorted(in_source):
        rust_defs = [d for d in defs.get(name, []) if d[2] or not all(c for _, c in in_source[name])]
        if not rust_defs:
            continue
        source_compared[name] = ", ".join(loc for loc, _ in in_source[name])
        for loc, tag, _ in rust_defs:
            if tag is None:
                errors.append(
                    f"{name} (compared at {source_compared[name]}), defined at {loc}, needs "
                    f'#[unsafe(link_section = pg_sys::fn_address_section!("tag"))]'
                )
    for name, dl in sorted(defs.items()):
        for loc, tag, _ in dl:
            if tag is None:
                continue
            if len(tag) > MAX_TAG:
                errors.append(f"{name}, defined at {loc}: the tag {tag} is longer than {MAX_TAG} characters")
            elif tags.setdefault(tag, name) != name:
                errors.append(f"{name}, defined at {loc}: {tags[tag]} has the tag {tag} too")

    code_secs = {}
    syms = code_symbols(nm, binary, code_secs)
    by_name = {}
    for a, names in syms.items():
        for n in names:
            by_name.setdefault(n, a)
    fn_addrs = set(syms)
    fn_pages = {a & ~0xFFF for a in fn_addrs}
    got = {s: t for s, t in got_slots(binary).items() if t in fn_addrs}
    demangled = demangled_symbols(nm, binary)
    rust_sections = section_of(objdump, opts["--rust-lib"])

    # B: the interpreter's entries
    entries, groups = interp_entries(root)

    def short(d):
        d = re.sub(r"\.llvm\.\d+$", "", d)
        d = re.sub(r"\s*\(\.llvm\.\d+\)$", "", d)
        return re.sub(r"\b\w+::execExprInterp::", "", d)

    interp_syms = {}  # short demangled name -> [mangled]
    for mangled, d in demangled.items():
        if "execExprInterp::" in d:
            interp_syms.setdefault(short(d), []).append(mangled)
    step_names = {
        m for s, ms in interp_syms.items() if re.match(r"(CASE_|EEO_FUSED\d)", s) for m in ms if not SPLIT.search(m)
    }

    # 2 and 7: one pass over the machine code
    needs, pairs, where = set(), set(), {}
    tail_bad = []
    first = {}  # step symbol -> first instruction
    step_parts = []  # split-off parts of step functions (name.cold.1)
    for name, insns in functions(objdump, binary, lambda n: True):
        if not insns:
            continue
        part = SPLIT.search(name) and SPLIT.sub("", name) in step_names
        if part:
            step_parts.append(name)
        if name in step_names or part:
            if not part:
                first[name] = insns[0]
            for insn in calls_then_returns(arch, insns):
                tail_bad.append(f"{demangled.get(name, name)}: the call at {insn.addr:#x} is followed by a return")
        if materializes(arch, insns, fn_pages, got):
            n, p, w = compares(arch, insns, got, fn_addrs, all_paths)
            needs |= n
            pairs |= p
            for f, addrs in w.items():
                where.setdefault(f, []).extend(f"{demangled.get(name, name)} at {a:#x}" for a in sorted(addrs))

    def pinned(sym):
        """True if no other function can be given sym's address: it is the
        C's, or in a section of its own."""
        secs = rust_sections.get(sym) or rust_sections.get(re.sub(r"\.llvm\.\d+$", "", sym))
        if secs is None and re.match(r"_{1,2}(R|ZN)", sym):
            errors.append(f"{show(sym)} is Rust, and not in {opts['--rust-lib']}")
            return True
        return secs is None or any(pgfa_tag(s) for s in secs)

    def show(sym):
        return demangled.get(sym, sym)

    # 4 and 5
    compared = {}  # symbol -> description
    # a function found in the source, by its name: unmangled, or the last
    # component of a Rust path (its section was checked in step 3)
    by_last = {}
    for sym in by_name:
        d = re.sub(r"\s*\(\.llvm\.\d+\)$", "", demangled.get(sym, sym))
        if "<" not in d:
            by_last.setdefault(d.rsplit("::", 1)[-1].lstrip("_") if "::" in d else d, []).append(sym)
    for name, locs in source_compared.items():
        for sym in {name, "_" + name} & set(by_name) or by_last.get(name, []):
            compared[sym] = f"compared at {locs}"
    for a in needs:
        for sym in syms[a]:
            compared.setdefault(sym, f"compared in {'; '.join(where[a][:3])}")
    for sym, why in sorted(compared.items()):
        a = by_name[sym]
        others = [o for o in syms[a] if o != sym]
        if others:
            errors.append(f"{show(sym)} ({why}) shares its address {a:#x} with {', '.join(map(show, others))}")
        if not pinned(sym):
            errors.append(
                f"{show(sym)} ({why}) is in {', '.join(sorted(rust_sections.get(sym, ())))} in the Rust library; "
                f'its definition needs #[unsafe(link_section = pg_sys::fn_address_section!("tag"))]'
            )
        # The entry itself, in postgres, must still be in the function's
        # own section (on macOS, where sections survive the link): code a
        # profile-guided build splits off goes elsewhere, the entry may not.
        own = {pgfa_tag(x) for x in rust_sections.get(sym, ())} - {None}
        if own and code_secs and code_secs.get(sym) not in {"__pgfa_" + t for t in own}:
            errors.append(
                f"{show(sym)} ({why}) begins in {code_secs.get(sym, 'no code section')} in {binary}, "
                f"not in its own section __pgfa_{'/'.join(sorted(own))}"
            )
    for f, g in sorted(pairs):
        if not any(pinned(sym) for sym in syms[f]) and not any(pinned(sym) for sym in syms[g]):
            errors.append(
                f"{show(syms[f][0])} and {show(syms[g][0])} are compared with each other in "
                f"{'; '.join(sorted(set(where[f]) & set(where[g]))[:3])}; one of them needs "
                f'#[unsafe(link_section = pg_sys::fn_address_section!("tag"))]'
            )
    seen_sec = {}
    for sym, secs in rust_sections.items():
        for s in secs:
            if pgfa_tag(s):
                seen_sec.setdefault(s, set()).add(sym)
    for s, ss in sorted(seen_sec.items()):
        if len(ss) > 1:
            errors.append(f"the section {s} holds {', '.join(sorted(ss))} in the Rust library: one function each")

    # 6
    addr_of = {}
    missing = []
    for label, name in entries:
        ms = interp_syms.get(name, [])
        base = label.split("::<")[0]
        if not ms:
            if base in groups:
                continue  # merged with another label of its group
            missing.append(label)
            continue
        addrs = {by_name[m] for m in ms if m in by_name}
        if len(addrs) != 1:
            errors.append(f"interpreter: {label} has {len(addrs)} addresses")
            continue
        addr_of[label] = addrs.pop()
    for label in missing:
        errors.append(f"interpreter: {label} has no function in {binary} (merged into another?)")
    for base in {g for gs in groups.values() for g in gs}:
        members = [lbl for lbl, _ in entries if lbl.split("::<")[0] in groups and lbl.split("::<")[0] in groups[base]]
        if members and not any(lbl in addr_of for lbl in members):
            errors.append(f"interpreter: none of {', '.join(members)} has a function in {binary}")
    by_addr = {}
    for label, a in addr_of.items():
        by_addr.setdefault(a, []).append(label)
    for a, labels in sorted(by_addr.items()):
        bases = {lbl.split("::<")[0] for lbl in labels}
        if len(labels) > 1 and not (len(bases) == len(labels) and all(
            b in groups and bases <= groups[b] for b in bases
        )):
            errors.append(f"interpreter: {', '.join(labels)} share the address {a:#x}")
    entry_addrs = set(addr_of.values())
    for name, insn in first.items():
        t = arch.branch_target(insn.op, insn.args)
        if (insn.op == "b" or insn.op in ("jmp", "jmpq")) and t in entry_addrs and t != insn.addr:
            errors.append(f"interpreter: {demangled.get(name, name)} only jumps to another step function")
    if len(step_names) == 0:
        errors.append(f"interpreter: no step function of {INTERP} found in {binary}")
    for e in tail_bad:
        errors.append("interpreter: " + e)

    if errors:
        sys.exit(
            "fn-address-check: a function whose address is compared must have an "
            "address of its own, and the interpreter's step functions must be distinct "
            "and end in jumps (port/RULES.md, section 3):\n  " + "\n  ".join(errors)
        )
    with open(opts["--stamp"], "w", encoding="utf-8") as f:
        for sym in sorted(compared):
            f.write(f"{demangled.get(sym, sym)}\t{compared[sym]}\n")
        f.write(f"interpreter: {len(addr_of)} table entries, {len(step_names)} step functions")
        f.write(f", {len(step_parts)} split-off parts\n" if step_parts else "\n")


if __name__ == "__main__":
    main(sys.argv[1:])
