#!/usr/bin/env python3
"""Check that the expression interpreter's step functions dispatch by jumps.

execExprInterp.rs runs an expression as a chain of step functions, each of
which ends by calling the next one in tail position (EEO_DISPATCH, whose
call `stepfunc(op, ctx)` is on one line of the source).  That is only the
C's computed goto if the compiler turns every such call into a jump; a real
call would take a stack frame per step, and a long expression would
overflow the stack.

This reads the disassembly of the compiled crate (an .rlib or .o files,
x86-64 or arm64, Mach-O or ELF, with debug line information, as the
release and cassert profiles build them) and, for every step function
(CASE_EEOP_*, the fused EEO_FUSED* instances), fails on:

  - an indirect call attributed to the dispatch line;
  - a call of another step function (by its relocation, also in any other
    function of the crate);
  - a call, direct or indirect, followed by nothing but an epilogue and a
    return (a call in tail position that was not made a jump, whatever line
    it is attributed to).

It counts the step functions that leave by an indirect jump that is not a
jump table (the dispatch), those that only return (EEOP_DONE_* and the
like) and those that never return (they end in an error), and lists the
direct jumps to other functions, ExecInterpExpr's own call of the first
step (the one real call, by design) and, without --quiet, the indirect
calls of the step functions (fmgr and other function pointers) by line.

usage: tailcalls.py [--quiet] FILE.rlib|FILE.o ...
Exit status 1 if anything fails.
"""

import collections
import os
import re
import shutil
import subprocess
import sys
import tempfile

SOURCE = "execExprInterp.rs"
MODULE = "be_executor::execExprInterp::"


def dispatch_line():
    """The line of `stepfunc(op, ctx)` in EEO_DISPATCH."""
    here = os.path.dirname(os.path.abspath(__file__))
    path = os.path.join(here, "../../../src/backend/executor", SOURCE)
    lines = open(path).read().split("\n")
    start = next(i for i, l in enumerate(lines) if l.startswith("unsafe fn EEO_DISPATCH("))
    for i in range(start, start + 20):
        if lines[i].strip() == "stepfunc(op, ctx)":
            return i + 1
    sys.exit("tailcalls.py: no `stepfunc(op, ctx)` in EEO_DISPATCH")


def archiver():
    """llvm-ar if there is one: macOS's ar cannot read the GNU archives
    that Linux targets get."""
    for cand in ("llvm-ar", "/opt/homebrew/opt/llvm/bin/llvm-ar", "/usr/local/opt/llvm/bin/llvm-ar"):
        if shutil.which(cand):
            return cand
    return "ar"


def objects(paths, tmp):
    out = []
    for p in paths:
        if p.endswith(".rlib") or p.endswith(".a"):
            d = tempfile.mkdtemp(dir=tmp)
            subprocess.run([archiver(), "x", os.path.abspath(p)], cwd=d, check=True)
            out += sorted(os.path.join(d, f) for f in os.listdir(d) if f.endswith(".o"))
        else:
            out.append(p)
    return out


FUNC_RE = re.compile(r"^[0-9a-f]+ <(.*)>:$")
LOC_RE = re.compile(r"^; (/.*):(\d+)$")
INSN_RE = re.compile(r"^\s+([0-9a-f]+):\s+(\S+)\s*(.*)$")
RELOC_RE = re.compile(r"^\s+[0-9a-f]+:\s+\S*RELOC\S*\s+(\S+)|^\s+[0-9a-f]+:\s+R_\S+\s+(\S+)")


class Insn:
    def __init__(self, addr, mn, ops, f, ln):
        self.addr, self.mn, self.ops, self.file, self.line = addr, mn, ops, f, ln
        self.reloc = ""


def parse(objfile):
    """Yield (function, [Insn]); a relocation names the target of its
    instruction (the calls and jumps of an object file are not resolved)."""
    text = subprocess.run(
        ["objdump", "-d", "-l", "-r", "-C", "--no-show-raw-insn", objfile],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    func = None
    insns = []
    loc = ("", 0)
    for line in text.split("\n"):
        m = FUNC_RE.match(line)
        if m:
            if func is not None:
                yield func, insns
            func, insns, loc = m.group(1), [], ("", 0)
            continue
        m = LOC_RE.match(line)
        if m:
            loc = (m.group(1), int(m.group(2)))
            continue
        m = RELOC_RE.match(line)
        if m and insns:
            insns[-1].reloc = m.group(1) or m.group(2)
            continue
        m = INSN_RE.match(line)
        if m and func is not None:
            insns.append(Insn(int(m.group(1), 16), m.group(2), m.group(3), loc[0], loc[1]))
    if func is not None:
        yield func, insns


def kind(mn, ops):
    """call / icall / jmp / ijmp / ret / other, for x86-64 and arm64."""
    mn = mn.lower()
    if mn in ("callq", "call"):
        return "icall" if ops.startswith("*") else "call"
    if mn in ("bl",):
        return "call"
    if mn in ("blr", "blraa", "blrab", "blraaz", "blrabz"):
        return "icall"
    if mn in ("jmpq", "jmp"):
        return "ijmp" if ops.startswith("*") else "jmp"
    if mn in ("b",):
        return "jmp"
    if mn in ("br", "braa", "brab", "braaz", "brabz"):
        return "ijmp"
    if mn in ("retq", "ret", "retaa", "retab"):
        return "ret"
    return "other"


def kind_of(x):
    """kind(), except that a call through the GOT (`call *foo@GOTPCREL(%rip)`,
    which Linux targets use for functions in other objects) is a call of the
    function its relocation names."""
    k = kind(x.mn, x.ops)
    if k == "icall" and x.reloc and "(%rip)" in x.ops:
        return "call"
    if k == "ijmp" and x.reloc and "(%rip)" in x.ops:
        return "jmp"
    return k


def is_epilogue(mn, ops):
    mn = mn.lower()
    if mn in ("popq", "pop", "nop", "nopw", "nopl"):
        return True
    if mn in ("addq", "add", "leaq", "lea", "movq", "mov") and ("%rsp" in ops or re.search(r"\bsp\b", ops)):
        return True
    if mn in ("ldp", "ldr", "autiasp", "autibsp", "add") and "sp" in ops:
        return True
    return False


def local_target(ops):
    m = re.match(r"(?:0x)?([0-9a-f]+)\b", ops)
    return int(m.group(1), 16) if m else None


STEP_NAMES = ("CASE_EEOP_", "EEO_FUSED")


def is_step(name):
    return name.startswith(MODULE) and any(n in name for n in STEP_NAMES)


def names_step(reloc):
    """A relocation's (mangled) symbol is a step function: v0 and legacy
    mangling both keep the identifiers."""
    return "execExprInterp" in reloc and any(n in reloc for n in STEP_NAMES)


def returns_at_once(insns, i, by_addr):
    """After the call at insns[i]: only an epilogue (following unconditional
    jumps inside the function) before a return?"""
    j = i + 1
    seen = set()
    while j < len(insns) and j not in seen:
        seen.add(j)
        x = insns[j]
        k = kind(x.mn, x.ops)
        if k == "ret":
            return True
        if k == "jmp" and not x.reloc:
            t = local_target(x.ops)
            if t in by_addr:
                j = by_addr[t]
                continue
            return False
        if is_epilogue(x.mn, x.ops):
            j += 1
            continue
        return False
    return False


TABLE_RE = re.compile(r"## 0x([0-9a-f]+) <")


def strip_jump_tables(insns):
    """x86-64 Mach-O keeps a switch's jump table in the text section after
    the function's code (`leaq table(%rip)`); what objdump decodes there is
    data.  Drop everything from the first such table on."""
    if not insns:
        return insns
    lo, hi = insns[0].addr, insns[-1].addr
    starts = []
    for x in insns:
        # (an unresolved address in an object file has a relocation and
        # shows as pointing at the next instruction: not a table)
        if x.mn.lower() in ("leaq", "lea") and not x.reloc:
            m = TABLE_RE.search(x.ops)
            if m:
                t = int(m.group(1), 16)
                if lo < t <= hi:
                    starts.append(t)
    if not starts:
        return insns
    cut = min(starts)
    return [x for x in insns if x.addr < cut]


def is_switch(insns, i):
    """An indirect jump through a jump table (a `match`), not a dispatch:
    x86-64 loads a 4-byte table entry (`movslq (%rX,%rY,4)`) just before,
    arm64 takes the table's address with `adr`."""
    for x in insns[max(0, i - 4):i]:
        mn = x.mn.lower()
        if mn in ("movslq", "movsxd") and ",4)" in x.ops:
            return True
        if mn == "adr":
            return True
    return False


def main():
    args = sys.argv[1:]
    quiet = False
    if args and args[0] == "--quiet":
        quiet, args = True, args[1:]
    if not args:
        sys.exit(__doc__)
    line = dispatch_line()
    failures = []
    nsteps = 0
    njumps = 0
    nreturn_only = 0
    noreturn = []
    return_only = []
    entry = []
    icall_lines = collections.Counter()
    tail_to_other = collections.Counter()
    with tempfile.TemporaryDirectory() as tmp:
        for obj in objects(args, tmp):
            for func, insns in parse(obj):
                insns = strip_jump_tables(insns)
                if func == MODULE + "ExecInterpExpr":
                    calls = [x for x in insns if kind_of(x) == "icall"]
                    entry.append((func, len(calls)))
                    continue
                if not is_step(func):
                    for x in insns:
                        if kind_of(x) == "call" and names_step(x.reloc):
                            failures.append(f"{func}: calls step function {x.reloc}")
                    continue
                nsteps += 1
                short = func[len(MODULE):]
                by_addr = {x.addr: i for i, x in enumerate(insns)}
                dispatches = 0
                rets = 0
                last_call = ""
                for i, x in enumerate(insns):
                    k = kind_of(x)
                    at_dispatch = x.file.endswith("/" + SOURCE) and x.line == line
                    if k == "icall" and at_dispatch:
                        failures.append(f"{short}: dispatch by {x.mn} {x.ops}")
                    if k == "call" and names_step(x.reloc):
                        failures.append(f"{short}: calls step function {x.reloc}")
                    if k in ("call", "icall") and returns_at_once(insns, i, by_addr):
                        failures.append(
                            f"{short}: {x.mn} {x.ops} {x.reloc} "
                            f"({os.path.basename(x.file)}:{x.line}) is a call in tail position"
                        )
                    if k == "icall" and not at_dispatch:
                        icall_lines[f"{os.path.basename(x.file)}:{x.line}"] += 1
                    if k == "call":
                        last_call = x.reloc
                    if k == "ijmp" and not is_switch(insns, i):
                        dispatches += 1
                    if k == "jmp" and x.reloc:
                        tail_to_other[x.reloc] += 1
                    if k == "ret":
                        rets += 1
                if dispatches:
                    njumps += 1
                elif rets:
                    nreturn_only += 1
                    return_only.append(short)
                else:
                    noreturn.append((short, last_call))
    print(f"tailcalls: {nsteps} step functions; {njumps} leave by an indirect jump "
          f"(the dispatch); {nreturn_only} only return (EEOP_DONE_* and the like); "
          f"{len(noreturn)} never return")
    for func, n in entry:
        print(f"  entry {func[len(MODULE):]}: {n} indirect call(s), the first dispatch (by design)")
    for short, last in noreturn:
        print(f"  never returns: {short} (ends in a call of {last or '?'})")
    if tail_to_other:
        print("  direct jumps to other functions (tail calls to helpers):")
        for name, n in sorted(tail_to_other.items()):
            print(f"    {name}: {n}")
    if not quiet:
        for short in return_only:
            print(f"  only returns: {short}")
        print("  indirect calls in step functions (fmgr and other function pointers), by line:")
        for loc, n in sorted(icall_lines.items()):
            print(f"    {loc}: {n}")
    if nsteps == 0:
        failures.append("no step function found (wrong file, or no debug line information?)")
    for f in failures:
        print("  FAIL " + f)
    print("tailcalls: " + ("FAILED" if failures else "no step function calls another; every dispatch is a jump"))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
