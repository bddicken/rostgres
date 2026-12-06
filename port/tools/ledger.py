#!/usr/bin/env python3
"""Regenerate port/ledger.tsv, the list of every C file to be ported.

usage: ledger.py            rewrite port/ledger.tsv and print a summary
       ledger.py --check    exit 1 if port/ledger.tsv is out of date

One line per hand-written C file of the server, tab separated:

    path          source file, as in pristine PostgreSQL
    status        c          still C
                  ported     the .c file is gone and a .rs file of the same
                             name is in its place; or, for a file that
                             frontend programs also compile, it is listed
                             in port/shared-c.tsv and its .rs is next to it
                             (the server links the Rust, the frontend
                             programs the C: port/DECISIONS.md, decision 3)
                  staged     the .rs file is written, but the .c file has to
                             stay because C that is not ported yet #includes
                             it (levenshtein.c, by varlena.c); the Rust comes
                             into use when the includer is ported
                  not-built  no line in the baseline coverage run: not
                             compiled in the baseline configuration (other
                             platforms, disabled features), or compiled
                             but with no executable line of its own (only
                             data, or everything #ifdef'd out); such a
                             file is not in the queue
                  generated  machine-generated; to be regenerated as Rust
                             rather than ported by hand
                  frontend   not part of the server: compiled only into
                             frontend programs or libraries; stays C
                             (port/DECISIONS.md, decision 4); such a file
                             is not in the queue
                  MISSING    the .c file is gone and nothing replaced it
    text_lines    lines in the C file
    exec_lines    executable lines, as the compiler counts them
    line_pct      share of those the upstream test suites execute
    branch_pct    share of branch outcomes the suites take
    owner         who is porting it (maintained by hand)
    reviewer      who reviewed the port (maintained by hand)
    notes         (maintained by hand)

The facts come from three places: the pristine tree in .oracle/src, the
coverage baseline in port/coverage.tsv (see port/tools/coverage.py), and the
working tree.  The three hand-maintained columns are carried over from the
existing ledger.

"--check" (and the plain run, by its exit status) also fails when
port/shared-c.tsv and the tree disagree: a listed C file is gone, or has
no .rs next to it, or differs from the checksum the list gives (the C
changed after the port: make the same change to the Rust, then update the
checksum); or a C file of src/common or src/port has a .rs next to it but
is not listed.

Only the standard library is used, so this runs with any Python 3.
"""

import hashlib
import os
import sys

TOP = os.path.dirname(os.path.dirname(os.path.dirname(os.path.realpath(__file__))))
ORACLE = os.path.join(TOP, ".oracle", "src")
LEDGER = os.path.join(TOP, "port", "ledger.tsv")
COVERAGE = os.path.join(TOP, "port", "coverage.tsv")
SHARED = os.path.join(TOP, "port", "shared-c.tsv")

# What "the server" means for now: the backend and the code it shares with
# frontend programs, plus PL/pgSQL.  Client programs, libpq, contrib and the
# other procedural languages come later (PLAN.md, phase G).
SCOPE = [
    "src/backend",
    "src/common",
    "src/port",
    "src/timezone",
    "src/pl/plpgsql/src",
]

GENERATED = ["src/backend/snowball/libstemmer/"]

# Files in SCOPE that are not part of the server (port/DECISIONS.md,
# decision 4): zic is a program, the others are compiled only into the
# frontend libraries.  They stay C.
FRONTEND = [
    "src/timezone/zic.c",
    "src/common/fe_memutils.c",
    "src/common/logging.c",
    "src/common/restricted_token.c",
    "src/common/sprompt.c",
]

COLUMNS = [
    "path",
    "status",
    "text_lines",
    "exec_lines",
    "line_pct",
    "branch_pct",
    "owner",
    "reviewer",
    "notes",
]


def read_tsv(path):
    if not os.path.exists(path):
        return []
    with open(path, encoding="utf-8") as f:
        rows = [line.rstrip("\n").split("\t") for line in f if not line.startswith("#")]
    if not rows:
        return []
    header, rows = rows[0], rows[1:]
    return [dict(zip(header, row + [""] * (len(header) - len(row)))) for row in rows]


def pct(part, whole):
    return "" if whole == 0 else f"{100.0 * part / whole:.1f}"


def group_of(path):
    parts = path.split("/")
    if parts[1] == "backend":
        return "/".join(parts[:3])
    if parts[1] == "pl":
        return "src/pl/plpgsql"
    return "/".join(parts[:2])


def read_shared():
    """{path: sha256} from port/shared-c.tsv."""
    rows = {}
    if os.path.exists(SHARED):
        with open(SHARED, encoding="utf-8") as f:
            for line in f:
                if line.startswith("#") or not line.strip():
                    continue
                fields = line.rstrip("\n").split("\t")
                rows[fields[0]] = fields[1] if len(fields) > 1 else ""
    return rows


def check_shared():
    """Problems with port/shared-c.tsv against the tree, as messages."""
    problems = []
    shared = read_shared()
    for path, digest in sorted(shared.items()):
        full = os.path.join(TOP, path)
        if not os.path.exists(full):
            problems.append(f"{path}: listed in port/shared-c.tsv, but the C file is gone")
            continue
        if not os.path.exists(full[:-2] + ".rs"):
            problems.append(f"{path}: listed in port/shared-c.tsv, but has no .rs next to it")
        with open(full, "rb") as f:
            now = hashlib.sha256(f.read()).hexdigest()
        if now != digest:
            problems.append(
                f"{path}: the C file changed since it was ported (sha256 {now}, "
                f"port/shared-c.tsv has {digest}): make the same change to the Rust"
            )
    # A port in src/common or src/port whose C is still there but not
    # listed: landed without --shared, or not landed at all.
    for scope in ("src/common", "src/port"):
        for root, dirs, files in os.walk(os.path.join(TOP, scope)):
            dirs.sort()
            for name in sorted(files):
                if not name.endswith(".rs") or name in ("crate.rs", "build.rs"):
                    continue
                c = os.path.relpath(os.path.join(root, name[:-3] + ".c"), TOP)
                if os.path.exists(os.path.join(TOP, c)) and c not in shared:
                    problems.append(
                        f"{c}: has a .rs next to it but is not in port/shared-c.tsv: "
                        f"land it with port/tools/land.py --shared"
                    )
    return problems


def build():
    coverage = {row["path"]: row for row in read_tsv(COVERAGE)}
    previous = {row["path"]: row for row in read_tsv(LEDGER)}
    shared = read_shared()

    rows = []
    for scope in SCOPE:
        for root, dirs, files in os.walk(os.path.join(ORACLE, scope)):
            dirs.sort()
            for name in sorted(files):
                if not name.endswith(".c"):
                    continue
                full = os.path.join(root, name)
                rel = os.path.relpath(full, ORACLE)
                with open(full, "rb") as f:
                    text_lines = f.read().count(b"\n")

                here_c = os.path.exists(os.path.join(TOP, rel))
                here_rs = os.path.exists(os.path.join(TOP, rel[:-2] + ".rs"))
                cov = coverage.get(rel)
                if not here_c:
                    status = "ported" if here_rs else "MISSING"
                elif rel in shared and here_rs:
                    status = "ported"
                elif rel in FRONTEND:
                    status = "frontend"
                elif any(rel.startswith(g) for g in GENERATED):
                    status = "generated"
                elif here_rs:
                    status = "staged"
                elif cov is None:
                    status = "not-built"
                else:
                    status = "c"

                old = previous.get(rel, {})
                rows.append(
                    {
                        "path": rel,
                        "status": status,
                        "text_lines": str(text_lines),
                        "exec_lines": cov["lines"] if cov else "",
                        "line_pct": pct(int(cov["lines_hit"]), int(cov["lines"])) if cov else "",
                        "branch_pct": pct(int(cov["branches_taken"]), int(cov["branches"]))
                        if cov
                        else "",
                        "owner": old.get("owner", ""),
                        "reviewer": old.get("reviewer", ""),
                        "notes": old.get("notes", ""),
                        "_cov": cov,
                    }
                )
    return rows


def render(rows):
    out = [
        "# Generated by port/tools/ledger.py.  Edit only owner, reviewer and notes.",
        "\t".join(COLUMNS),
    ]
    for row in rows:
        out.append("\t".join(row[c] for c in COLUMNS))
    return "\n".join(out) + "\n"


def summary(rows):
    groups = {}
    for row in rows:
        g = groups.setdefault(
            group_of(row["path"]),
            {"files": 0, "text": 0, "ported": 0, "ported_text": 0, "exec": 0, "hit": 0, "low": 0},
        )
        g["files"] += 1
        g["text"] += int(row["text_lines"])
        if row["status"] in ("ported", "staged"):
            g["ported"] += 1
            g["ported_text"] += int(row["text_lines"])
        cov = row["_cov"]
        if cov and row["status"] != "generated":
            g["exec"] += int(cov["lines"])
            g["hit"] += int(cov["lines_hit"])
            if int(cov["lines"]) > 0 and int(cov["lines_hit"]) / int(cov["lines"]) < 0.8:
                g["low"] += 1

    print(f"{'subsystem':<28}{'files':>6}{'lines':>9}{'ported':>8}{'line cov':>10}{'<80%':>6}")
    total = {"files": 0, "text": 0, "ported": 0, "ported_text": 0, "exec": 0, "hit": 0, "low": 0}
    for name in sorted(groups):
        g = groups[name]
        for k in total:
            total[k] += g[k]
        cov = pct(g["hit"], g["exec"])
        print(
            f"{name:<28}{g['files']:>6}{g['text']:>9}{g['ported']:>8}"
            f"{(cov + '%') if cov else '-':>10}{g['low']:>6}"
        )
    cov = pct(total["hit"], total["exec"])
    print(
        f"{'total':<28}{total['files']:>6}{total['text']:>9}{total['ported']:>8}"
        f"{(cov + '%') if cov else '-':>10}{total['low']:>6}"
    )
    missing = [r["path"] for r in rows if r["status"] == "MISSING"]
    for path in missing:
        print(f"MISSING: {path} was removed but there is no .rs file in its place")
    problems = check_shared()
    for problem in problems:
        print(f"SHARED: {problem}")
    return not missing and not problems


def main():
    if not os.path.isdir(ORACLE):
        sys.exit(f"{ORACLE} does not exist: create the oracle worktree first")
    rows = build()
    text = render(rows)
    if len(sys.argv) > 1 and sys.argv[1] == "--check":
        problems = check_shared()
        current = open(LEDGER, encoding="utf-8").read() if os.path.exists(LEDGER) else ""
        if current != text:
            problems.append("port/ledger.tsv is out of date: run port/tools/ledger.py")
        if problems:
            sys.exit("\n".join(problems))
        return
    with open(LEDGER, "w", encoding="utf-8") as f:
        f.write(text)
    if not summary(rows):
        sys.exit(1)


if __name__ == "__main__":
    main()
