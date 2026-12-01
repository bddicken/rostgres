#!/usr/bin/env python3
"""Check the shape of every PG_TRY block in ported Rust.

usage: try-audit.py [FILE.rs ...]        (default: every .rs under src/backend)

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

What it cannot see: a `&mut` to a local the body writes, handed to a Rust
function or method inside the body.  That is for the reviewer (PROCESS.md).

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


def main():
    files = sys.argv[1:]
    if not files:
        for root, _, names in os.walk(os.path.join(TOP, "src", "backend")):
            files += [os.path.join(root, n) for n in names if n.endswith(".rs")]
    problems = []
    blocks = 0
    for path in sorted(files):
        raw = open(path, encoding="utf-8").read()
        if "PG_TRY" not in raw:
            continue
        blocks += len(re.findall(r"=\s*PG_TRY\(", blank(raw)))
        problems += audit(path)
    for p in problems:
        print(p)
    if problems:
        sys.exit(1)
    print(f"try audit: {blocks} PG_TRY block(s), all well formed")


if __name__ == "__main__":
    main()
