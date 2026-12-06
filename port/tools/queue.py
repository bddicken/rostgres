#!/usr/bin/env python3
"""Regenerate port/queue.tsv, the order in which the server is ported.

usage: queue.py            rewrite port/queue.tsv and print progress
       queue.py --next     print the first segment that is not done

The queue is derived from port/ledger.tsv (run ledger.py first) and from the
policy in this file: the order of directories below, and how files in a
directory are grouped into segments.  A segment is a few files that are
ported, reviewed, tested and committed together before the next one starts.

Order follows PLAN.md: code whose mistakes are easy to detect first, storage
and durability last.  Within a directory the smallest files go first, so the
rules and the header twins grow on easy material.

Columns: segment, phase, directory, files, lines, done, status, names.
status is "done" when every file is ported, "partial", or "todo".

Only the standard library is used, so this runs with any Python 3.
"""

import os
import sys

TOP = os.path.dirname(os.path.dirname(os.path.dirname(os.path.realpath(__file__))))
LEDGER = os.path.join(TOP, "port", "ledger.tsv")
QUEUE = os.path.join(TOP, "port", "queue.tsv")

# A segment holds at most this much, unless a single file is larger.
MAX_LINES = 2500
MAX_FILES = 5

# (phase, path prefix), in porting order.  A file belongs to the first
# prefix that matches.  See PLAN.md section 6 for what the phases mean.
ORDER = [
    # A: leaves.  Self-contained, mostly SQL-callable, easy to compare.
    ("A", "src/backend/lib/"),
    ("A", "src/backend/utils/adt/"),
    ("A", "src/backend/utils/mb/"),
    ("A", "src/backend/utils/sort/"),
    ("A", "src/backend/utils/hash/"),
    ("A", "src/backend/regex/"),
    ("A", "src/backend/tsearch/"),
    # B: the query front half and backend plumbing.
    ("B", "src/backend/nodes/"),
    ("B", "src/backend/utils/fmgr/"),
    ("B", "src/backend/utils/error/"),
    ("B", "src/backend/utils/mmgr/"),
    ("B", "src/backend/utils/resowner/"),
    ("B", "src/backend/utils/misc/"),
    ("B", "src/backend/utils/init/"),
    ("B", "src/backend/utils/activity/"),
    ("B", "src/backend/utils/time/"),
    ("B", "src/backend/utils/cache/"),
    ("B", "src/backend/utils/"),
    ("B", "src/backend/parser/"),
    ("B", "src/backend/rewrite/"),
    ("B", "src/backend/catalog/"),
    # C: planning and execution.
    ("C", "src/backend/statistics/"),
    ("C", "src/backend/partitioning/"),
    ("C", "src/backend/optimizer/geqo/"),
    ("C", "src/backend/optimizer/util/"),
    ("C", "src/backend/optimizer/prep/"),
    ("C", "src/backend/optimizer/path/"),
    ("C", "src/backend/optimizer/plan/"),
    ("C", "src/backend/optimizer/"),
    ("C", "src/backend/executor/"),
    ("C", "src/pl/plpgsql/"),
    # D: commands and the process layer.
    ("D", "src/backend/foreign/"),
    ("D", "src/backend/commands/"),
    ("D", "src/backend/tcop/"),
    ("D", "src/backend/libpq/"),
    ("D", "src/backend/archive/"),
    ("D", "src/backend/bootstrap/"),
    ("D", "src/backend/postmaster/"),
    ("D", "src/backend/main/"),
    # E: storage and durability.
    ("E", "src/backend/port/"),
    ("E", "src/backend/storage/page/"),
    ("E", "src/backend/storage/freespace/"),
    ("E", "src/backend/storage/large_object/"),
    ("E", "src/backend/storage/file/"),
    ("E", "src/backend/storage/smgr/"),
    ("E", "src/backend/storage/sync/"),
    ("E", "src/backend/storage/aio/"),
    ("E", "src/backend/storage/buffer/"),
    ("E", "src/backend/storage/ipc/"),
    ("E", "src/backend/storage/lmgr/"),
    ("E", "src/backend/storage/"),
    ("E", "src/backend/access/rmgrdesc/"),
    ("E", "src/backend/access/common/"),
    ("E", "src/backend/access/tablesample/"),
    ("E", "src/backend/access/sequence/"),
    ("E", "src/backend/access/table/"),
    ("E", "src/backend/access/index/"),
    ("E", "src/backend/access/hash/"),
    ("E", "src/backend/access/brin/"),
    ("E", "src/backend/access/spgist/"),
    ("E", "src/backend/access/gist/"),
    ("E", "src/backend/access/gin/"),
    ("E", "src/backend/access/nbtree/"),
    ("E", "src/backend/access/heap/"),
    ("E", "src/backend/access/transam/"),
    ("E", "src/backend/access/"),
    ("E", "src/backend/backup/"),
    ("E", "src/backend/replication/"),
    # F: what is left of the backend.
    ("F", "src/backend/jit/"),
    ("F", "src/backend/snowball/"),
    ("F", "src/backend/"),
    # G: code shared with frontend programs.  These files are compiled into
    # client tools as well, so the C is kept for them and the server links
    # the Rust (port/DECISIONS.md, decision 3; port/tools/land.py --shared).
    # Files of these directories that the server does not compile at all
    # (zic.c, fe_memutils.c and the rest: decision 4) have the status
    # "frontend" in the ledger and are not queued.
    ("G", "src/timezone/"),
    ("G", "src/common/"),
    ("G", "src/port/"),
]

COLUMNS = ["segment", "phase", "directory", "files", "lines", "done", "status", "names"]


def read_ledger():
    rows = []
    with open(LEDGER, encoding="utf-8") as f:
        lines = [line.rstrip("\n") for line in f if not line.startswith("#")]
    header = lines[0].split("\t")
    for line in lines[1:]:
        rows.append(dict(zip(header, line.split("\t"))))
    return rows


def build():
    buckets = {}
    unassigned = []
    for row in read_ledger():
        if row["status"] in ("not-built", "generated", "frontend"):
            continue
        for index, (phase, prefix) in enumerate(ORDER):
            if row["path"].startswith(prefix):
                buckets.setdefault(index, []).append(row)
                break
        else:
            unassigned.append(row["path"])
    if unassigned:
        sys.exit("no place in the order for: " + ", ".join(unassigned))

    segments = []
    counters = {}
    for index in sorted(buckets):
        phase, prefix = ORDER[index]
        files = sorted(buckets[index], key=lambda r: (int(r["text_lines"]), r["path"]))
        current = []
        groups = []
        for row in files:
            size = int(row["text_lines"])
            total = sum(int(r["text_lines"]) for r in current)
            if current and (len(current) >= MAX_FILES or total + size > MAX_LINES):
                groups.append(current)
                current = []
            current.append(row)
        if current:
            groups.append(current)
        for group in groups:
            counters[phase] = counters.get(phase, 0) + 1
            done = sum(1 for r in group if r["status"] in ("ported", "staged"))
            segments.append(
                {
                    "segment": f"{phase}{counters[phase]:03d}",
                    "phase": phase,
                    "directory": prefix.rstrip("/"),
                    "files": str(len(group)),
                    "lines": str(sum(int(r["text_lines"]) for r in group)),
                    "done": str(done),
                    "status": "done" if done == len(group) else "partial" if done else "todo",
                    "names": " ".join(os.path.relpath(r["path"], prefix) for r in group),
                }
            )
    return segments


def main():
    segments = build()
    if len(sys.argv) > 1 and sys.argv[1] == "--next":
        for s in segments:
            if s["status"] != "done":
                print("\t".join(s[c] for c in COLUMNS))
                return
        print("the queue is empty")
        return

    with open(QUEUE, "w", encoding="utf-8") as f:
        f.write("# Generated by port/tools/queue.py from port/ledger.tsv.  Do not edit.\n")
        f.write("\t".join(COLUMNS) + "\n")
        for s in segments:
            f.write("\t".join(s[c] for c in COLUMNS) + "\n")

    print(f"{'phase':<7}{'segments':>9}{'done':>6}{'files':>7}{'ported':>8}{'lines':>10}")
    totals = [0, 0, 0, 0, 0]
    for phase in sorted({s["phase"] for s in segments}):
        mine = [s for s in segments if s["phase"] == phase]
        row = [
            len(mine),
            sum(1 for s in mine if s["status"] == "done"),
            sum(int(s["files"]) for s in mine),
            sum(int(s["done"]) for s in mine),
            sum(int(s["lines"]) for s in mine),
        ]
        totals = [a + b for a, b in zip(totals, row)]
        print(f"{phase:<7}{row[0]:>9}{row[1]:>6}{row[2]:>7}{row[3]:>8}{row[4]:>10}")
    print(f"{'total':<7}{totals[0]:>9}{totals[1]:>6}{totals[2]:>7}{totals[3]:>8}{totals[4]:>10}")


if __name__ == "__main__":
    main()
