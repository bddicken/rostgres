#!/usr/bin/env python3
"""Check the shape of every PG_TRY block, and every sigsetjmp block, in ported Rust.

usage: try-audit.py [FILE.rs ...]        (default: every .rs under src/backend, src/timezone, src/common, src/port and src/pl)

In C a malformed PG_TRY block does not compile, because the macros open and
close braces.  The Rust form (port/RULES.md, section 7) is ordinary function
calls, so these mistakes compile and are silently wrong:

  - a PG_TRY with no PG_END_TRY: after PG_FINALLY the error is swallowed
  - `PG_TRY(move || ...)`: the body then writes to copies of the locals, and
    the handler sees the old values
  - `return` in the body: it ends the body as if it had finished
  - PG_CATCH used as anything but the whole condition of an `if`

This script rejects them.  It reads text, not syntax: it expects the spelling
RULES.md gives, and reports anything else, so that an unusual spelling gets
looked at rather than passed.

  let mut NAME = PG_TRY(|| {
      body
  });
  if PG_CATCH(&mut NAME) {        or        PG_FINALLY(&mut NAME);
      handler                               { cleanup }
  }
  PG_END_TRY(NAME);

The same goes for the sigsetjmp() block at the bottom of the exception
stack (RULES.md section 7), whose two closures are checked the same way:

  sigsetjmp_block(                 or     sigsetjmp_if_else(
      || {                                    || {
          recovery                                recovery
      },                                      },
      || {                                    || {
          rest of the function                    body
      },                                      },
  );                                      );
  }   <- sigsetjmp_block ends its function

  - `move` before either closure, or a `return` in either, is rejected
  - sigsetjmp_block must be the last statement of its function: when the
    rest returns, PG_exception_stack points into a frame that is gone

and sigsetjmp_into(<buffer>, || { body }), the sigsetjmp() into a buffer
the caller owns (pg_get_line.c's; added by c3), whose one closure is
checked as a PG_TRY body is.

What it cannot see: a `&mut` to a local the body writes, handed to a Rust
function or method inside the body, and a local that both closures of a
sigsetjmp block use without going through a raw pointer (the compiler
rejects most of those).  That is for the reviewer (PROCESS.md).

Only the standard library is used.
"""

import os
import re
import sys

TOP = os.path.dirname(os.path.dirname(os.path.dirname(os.path.realpath(__file__))))

# Comments, string literals and character literals, so that braces and words
# inside them are not counted.  A lifetime ('a) is not matched: it has no
# closing quote after one character.
NOISE = re.compile(
    r"""
      /\*.*?\*/                       # block comment (Rust nests them; ports do not)
    | //[^\n]*                        # line comment
    | b?r\#*"                         # raw string start, handled below
    | b?c?"(?:\\.|[^"\\])*"           # string
    | b?'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F]+\}|.)|[^'\\\n])'   # char
    """,
    re.S | re.X,
)

EVENT = re.compile(
    r"""
      (?P<try>   \blet\s+mut\s+(?P<tname>\w+)\s*=\s*PG_TRY\(\s*\|\|\s*\{ )
    | (?P<catch> \bif\s+PG_CATCH\(\s*&mut\s+(?P<cname>\w+)\s*\)\s*\{ )
    | (?P<fin>   \bPG_FINALLY\(\s*&mut\s+(?P<fname>\w+)\s*\)\s*; )
    | (?P<end>   \bPG_END_TRY\(\s*(?P<ename>\w+)\s*\)\s*; )
    | (?P<bad>   \bPG_(?:TRY|CATCH|FINALLY|END_TRY)\s*\( )
    """,
    re.X,
)


def blank(text):
    """Replace comments and literals by spaces, keeping every newline."""
    out = []
    pos = 0
    while True:
        m = NOISE.search(text, pos)
        if not m:
            out.append(text[pos:])
            break
        out.append(text[pos : m.start()])
        end = m.end()
        tok = m.group(0)
        if re.fullmatch(r'b?r#*"', tok):
            # raw string: runs to the quote followed by the same number of #
            close = '"' + "#" * tok.count("#")
            stop = text.find(close, end)
            end = len(text) if stop < 0 else stop + len(close)
        out.append(re.sub(r"[^\n]", " ", text[m.start() : end]))
        pos = end
    return "".join(out)


def body_end(text, open_brace):
    """Index of the brace closing the one at open_brace, or -1."""
    depth = 0
    for i in range(open_brace, len(text)):
        c = text[i]
        if c == "{":
            depth += 1
        elif c == "}":
            depth -= 1
            if depth == 0:
                return i
    return -1


def audit(path):
    text = blank(open(path, encoding="utf-8").read())
    problems = []

    def line(pos):
        return text.count("\n", 0, pos) + 1

    def say(pos, what):
        problems.append(f"{os.path.relpath(path, TOP)}:{line(pos)}: {what}")

    state = {}  # name -> ("tried" | "handled", position of its PG_TRY)
    for m in EVENT.finditer(text):
        if m.group("try"):
            name = m.group("tname")
            if name in state:
                say(m.start(), f"PG_TRY into `{name}` while the block at line {line(state[name][1])} has no PG_END_TRY")
            state[name] = ("tried", m.start())
            end = body_end(text, m.end() - 1)
            if end < 0:
                say(m.start(), "cannot find the end of the PG_TRY body")
            else:
                body = text[m.end() : end]
                r = re.search(r"\breturn\b", body)
                if r:
                    say(m.end() + r.start(), "`return` inside a PG_TRY body")
                if not re.match(r"\s*\)\s*;", text[end + 1 :]):
                    say(end, "the PG_TRY body is not followed by `);`")
        elif m.group("catch") or m.group("fin"):
            name = m.group("cname") or m.group("fname")
            which = "PG_CATCH" if m.group("catch") else "PG_FINALLY"
            if state.get(name, ("", 0))[0] != "tried":
                say(m.start(), f"{which}(&mut {name}) without a PG_TRY before it, or a second one for the same block")
            else:
                state[name] = ("handled", state[name][1])
        elif m.group("end"):
            name = m.group("ename")
            if state.get(name, ("", 0))[0] != "handled":
                say(m.start(), f"PG_END_TRY({name}) without a PG_CATCH or PG_FINALLY for that block before it")
            state.pop(name, None)
        else:
            say(m.start(), "PG_TRY, PG_CATCH, PG_FINALLY or PG_END_TRY not spelled as port/RULES.md section 7 gives it")
    for name, (_, pos) in state.items():
        say(pos, f"the PG_TRY block `{name}` has no PG_END_TRY")
    return problems


SJ_EVENT = re.compile(
    r"""
      (?P<good> \bsigsetjmp_(?P<kind>block|if_else)\(\s*\|\|\s*\{ )
    | (?P<bad>  \bsigsetjmp_(?:block|if_else)\s*\( )
    """,
    re.X,
)


def audit_sigsetjmp(path):
    text = blank(open(path, encoding="utf-8").read())
    problems = []

    def line(pos):
        return text.count("\n", 0, pos) + 1

    def say(pos, what):
        problems.append(f"{os.path.relpath(path, TOP)}:{line(pos)}: {what}")

    for m in SJ_EVENT.finditer(text):
        if m.group("bad"):
            say(m.start(), "sigsetjmp_block or sigsetjmp_if_else not spelled as port/RULES.md section 7 gives it")
            continue
        name = "sigsetjmp_" + m.group("kind")
        first_end = body_end(text, m.end() - 1)
        if first_end < 0:
            say(m.start(), f"cannot find the end of the first closure of {name}")
            continue
        second = re.match(r"\s*,\s*\|\|\s*\{", text[first_end + 1 :])
        if not second:
            say(first_end, f"the first closure of {name} is not followed by `, || {{`")
            continue
        second_open = first_end + 1 + second.end() - 1
        second_end = body_end(text, second_open)
        if second_end < 0:
            say(m.start(), f"cannot find the end of the second closure of {name}")
            continue
        for start, end, which in ((m.end(), first_end, "recovery"), (second_open + 1, second_end, "second")):
            r = re.search(r"\breturn\b", text[start:end])
            if r:
                say(start + r.start(), f"`return` inside the {which} closure of {name}")
        close = re.match(r"\s*,?\s*\)\s*;", text[second_end + 1 :])
        if not close:
            say(second_end, f"the second closure of {name} is not followed by `);`")
            continue
        if m.group("kind") == "block":
            after = second_end + 1 + close.end()
            brace = re.match(r"\s*\}", text[after:])
            if not brace or not closes_fn_body(text, after + brace.end() - 1):
                say(second_end, "sigsetjmp_block is not the last statement of its function")
    # added by c3: sigsetjmp_into(jmpbuf, || { body }), the sigsetjmp() of
    # pg_get_line_append() into its caller's buffer (src/pg_sys/pg_rust_try.c):
    # one closure, under the conditions of a PG_TRY body.
    for m in re.finditer(r"\bsigsetjmp_into\(", text):
        open_ = re.match(r"(?:[^(){};]|\([^(){};]*\))*,\s*\|\|\s*\{", text[m.end() :])
        if not open_:
            say(m.start(), "sigsetjmp_into not spelled `sigsetjmp_into(<buffer>, || { ... })`")
            continue
        if not re.search(r"\bif\s+$", text[max(0, m.start() - 16) : m.start()]):
            say(m.start(), "sigsetjmp_into is not the condition of an `if`")
        brace = m.end() + open_.end() - 1
        end = body_end(text, brace)
        if end < 0:
            say(m.start(), "cannot find the end of the closure of sigsetjmp_into")
            continue
        r = re.search(r"\breturn\b", text[brace + 1 : end])
        if r:
            say(brace + 1 + r.start(), "`return` inside the closure of sigsetjmp_into")
        if not re.match(r"\s*,?\s*\)\s*\{", text[end + 1 :]):
            say(end, "the closure of sigsetjmp_into is not followed by `) {`")
    # The C halves are called only through the twins, and the twins only by
    # their own names, so that every use is seen above.
    for m in re.finditer(
        r"\b(?:pg_rust_sigsetjmp_block|pg_rust_sigsetjmp_if_else|pg_rust_sigsetjmp_into|pg_rust_try)\b", text
    ):
        say(m.start(), "the C half of a PG_TRY or sigsetjmp twin used directly")
    for m in re.finditer(r"\bsigsetjmp_(?:block|if_else|into)\b(?!\s*\()", text):
        say(m.start(), "sigsetjmp_block, sigsetjmp_if_else or sigsetjmp_into named other than in a call")
    return problems


def closes_fn_body(text, close_brace):
    """True if the } at close_brace closes the body of a `fn` item."""
    depth = 0
    for i in range(close_brace, -1, -1):
        c = text[i]
        if c == "}":
            depth += 1
        elif c == "{":
            depth -= 1
            if depth == 0:
                head = text[max(0, i - 2000) : i]
                return re.search(r"\bfn\s+\w+\s*(?:<[^>{}]*>)?\s*\([^{}]*\)\s*(?:->\s*[^{};]+)?\s*$", head) is not None
    return False


def main():
    files = sys.argv[1:]
    if not files:
        for sub in ("backend", "timezone", "common", "port", "pl"):  # src/pl: added by p1
            for root, _, names in os.walk(os.path.join(TOP, "src", sub)):
                files += [os.path.join(root, n) for n in names if n.endswith(".rs")]
    problems = []
    blocks = 0
    sjblocks = 0
    for path in sorted(files):
        raw = open(path, encoding="utf-8").read()
        if "sigsetjmp_" in raw or "pg_rust_try" in raw:
            sjblocks += len(re.findall(r"\bsigsetjmp_(?:block|if_else|into)\(", blank(raw)))
            problems += audit_sigsetjmp(path)
        if "PG_TRY" not in raw:
            continue
        blocks += len(re.findall(r"=\s*PG_TRY\(", blank(raw)))
        problems += audit(path)
    for p in problems:
        print(p)
    if problems:
        sys.exit(1)
    print(f"try audit: {blocks} PG_TRY block(s) and {sjblocks} sigsetjmp block(s), all well formed")


if __name__ == "__main__":
    main()
