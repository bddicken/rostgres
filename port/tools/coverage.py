#!/usr/bin/env python3
"""Summarize test coverage of the C sources from a coverage build.

usage: coverage.py COV_BUILD_DIR SOURCE_DIR > port/coverage.tsv

COV_BUILD_DIR is a Meson build directory configured with -Db_coverage=true
whose tests have been run, so that it contains .gcda files.  SOURCE_DIR is
the source tree it was built from.

Output: one line per C source file, tab separated:

    path  lines  lines_hit  branches  branches_taken

"lines" counts executable lines as the compiler sees them, not lines of
text.  A file that is compiled more than once (src/common and src/port are
built for the backend, for frontend programs and for shared libraries)
reports the build in which most lines were hit.

Only the standard library is used, so this runs with any Python 3.
"""

import os
import re
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor


def llvm_cov():
    if sys.platform == "darwin":
        out = subprocess.run(
            ["xcrun", "--find", "llvm-cov"], capture_output=True, text=True
        )
        if out.returncode == 0 and out.stdout.strip():
            return [out.stdout.strip(), "gcov"]
    return ["llvm-cov", "gcov"]


FILE_RE = re.compile(r"^File '(.*)'$")
LINES_RE = re.compile(r"^Lines executed:([0-9.]+)% of (\d+)$")
TAKEN_RE = re.compile(r"^Taken at least once:([0-9.]+)% of (\d+)$")


def summarize(tool, gcda, workdir):
    """Yield (source path, lines, lines hit, branches, branches taken)."""
    out = subprocess.run(
        tool + ["-b", "-n", gcda],
        capture_output=True,
        text=True,
        cwd=workdir,
        errors="replace",
    )
    results = []
    current = None
    for line in out.stdout.splitlines():
        m = FILE_RE.match(line)
        if m:
            current = {"path": m.group(1), "lines": 0, "hit": 0, "br": 0, "taken": 0}
            results.append(current)
            continue
        if current is None:
            continue
        m = LINES_RE.match(line)
        if m:
            current["lines"] = int(m.group(2))
            current["hit"] = round(float(m.group(1)) * int(m.group(2)) / 100)
            continue
        m = TAKEN_RE.match(line)
        if m:
            current["br"] = int(m.group(2))
            current["taken"] = round(float(m.group(1)) * int(m.group(2)) / 100)
    return results


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    build = os.path.realpath(sys.argv[1])
    source = os.path.realpath(sys.argv[2])
    tool = llvm_cov()

    gcdas = []
    for root, _dirs, files in os.walk(build):
        for name in files:
            if name.endswith(".gcda"):
                gcdas.append(os.path.join(root, name))
    if not gcdas:
        sys.exit(f"no .gcda files under {build}: run the tests first")

    best = {}
    with tempfile.TemporaryDirectory() as workdir:
        with ThreadPoolExecutor(max_workers=os.cpu_count() or 4) as pool:
            for results in pool.map(lambda g: summarize(tool, g, workdir), gcdas):
                for r in results:
                    path = r["path"]
                    if not os.path.isabs(path):
                        path = os.path.join(build, path)
                    path = os.path.realpath(path)
                    # Only hand-written C in the source tree: not headers
                    # (inline functions are counted once per includer), and
                    # not generated code in the build directory.
                    if not path.startswith(source + os.sep) or not path.endswith(".c"):
                        continue
                    rel = os.path.relpath(path, source)
                    old = best.get(rel)
                    if old is None or r["hit"] > old["hit"]:
                        best[rel] = r

    print("path\tlines\tlines_hit\tbranches\tbranches_taken")
    for rel in sorted(best):
        r = best[rel]
        print(f"{rel}\t{r['lines']}\t{r['hit']}\t{r['br']}\t{r['taken']}")


if __name__ == "__main__":
    main()
