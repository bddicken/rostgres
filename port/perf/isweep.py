#!/usr/bin/env python3
"""Instructions retired by every workload of sqlbench.py, on several installs.

    port/perf/isweep.py [--out FILE.tsv] [--only REGEX] LABEL=INSTALL ...

The first install is the reference.  Each install gets a fresh data
directory with sqlbench.py's tables, then every workload runs once, in
order, in a single-user backend of its own, under /usr/bin/time -l.  The
cost of an idle backend (start, "select 1", shutdown) is measured per
install and subtracted.

Instructions retired hardly depend on what else the machine is doing, so
this is the comparison to run while other jobs are compiling; cycles are
printed too but move with load.  Fewer instructions is not always less
time: sqlbench.py on an idle machine has the last word.  macOS only.
"""
import argparse, math, os, re, shutil, subprocess, sys, tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import sqlbench


def statements(sql, tmp):
    """One statement per line, as the single-user backend reads them."""
    parts, cur, quote = [], "", None
    i = 0
    while i < len(sql):
        c = sql[i]
        if quote:
            if sql.startswith(quote, i):
                cur += quote
                i += len(quote)
                quote = None
                continue
        elif c == "'" or sql.startswith("$$", i):
            quote = "'" if c == "'" else "$$"
            cur += quote
            i += len(quote)
            continue
        elif c == ";":
            parts.append(cur)
            cur = ""
            i += 1
            continue
        cur += c
        i += 1
    parts.append(cur)
    out = []
    for s in parts:
        s = re.sub(r"\s+", " ", s).strip()
        if s:
            out.append(s.replace("@TMP@", tmp))
    return "\n".join(out) + "\n"


def todo(tmp):
    """The workloads, then the scripts (one line of a script is one query string)."""
    for name, sql in sqlbench.WORKLOADS:
        yield name, statements(sql, tmp)
    for name, gen in sqlbench.SCRIPTS:
        yield name, gen()


def run(prefix, data, text):
    p = subprocess.run(
        ["/usr/bin/time", "-l", os.path.join(prefix, "bin", "postgres"), "--single", "-D", data, "postgres"],
        input=text.encode(), stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    err = p.stderr.decode(errors="replace")
    ins = re.search(r"(\d+)\s+instructions retired", err)
    cyc = re.search(r"(\d+)\s+cycles elapsed", err)
    if p.returncode != 0 or not ins:
        sys.exit(f"backend failed in {data}:\n{err[-2000:]}")
    return int(ins.group(1)), int(cyc.group(1))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out")
    ap.add_argument("--only")
    ap.add_argument("installs", nargs="+", metavar="LABEL=INSTALL")
    args = ap.parse_args()
    only = re.compile(args.only) if args.only else None
    labels = [a.split("=", 1) for a in args.installs]
    work = tempfile.mkdtemp(prefix="rsis.", dir="/tmp")
    res = {}
    try:
        for label, prefix in labels:
            data = os.path.join(work, label)
            subprocess.run([os.path.join(prefix, "bin", "initdb"), "-D", data, "--auth", "trust", "--no-sync",
                            "--no-instructions", "--encoding=UTF8", "--locale=C"],
                           check=True, stdout=subprocess.DEVNULL)
            with open(os.path.join(data, "postgresql.conf"), "a") as f:
                f.write(sqlbench.SETTINGS)
            for name, sql in sqlbench.SETUP:
                run(prefix, data, statements(sql, data))
            idle = min(run(prefix, data, "select 1\n") for _ in range(3))
            for name, text in todo(data):
                if only and not only.search(name):
                    # still run it: later workloads depend on the data it leaves
                    run(prefix, data, text)
                    continue
                ins, cyc = run(prefix, data, text)
                res[name, label] = (ins - idle[0], cyc - idle[1])
            print(f"{label}: done", file=sys.stderr)
            shutil.rmtree(data)
    finally:
        shutil.rmtree(work, ignore_errors=True)

    names = [n for n, _ in todo("") if (n, labels[0][0]) in res]
    ref = labels[0][0]
    if args.out:
        with open(args.out, "w") as f:
            f.write("workload\tlabel\tinstructions\tcycles\n")
            for n in names:
                for label, _ in labels:
                    f.write(f"{n}\t{label}\t{res[n, label][0]}\t{res[n, label][1]}\n")
    print(f"{'instructions retired':34s} {ref + ' (M)':>12s}" + "".join(f" {l:>8s}" for l, _ in labels[1:]))
    logs = {l: [] for l, _ in labels[1:]}
    for n in names:
        a = res[n, ref][0]
        row = f"{n:34s} {a / 1e6:12.0f}"
        for l, _ in labels[1:]:
            r = res[n, l][0] / a
            logs[l].append(math.log(r))
            row += f" {r:8.3f}"
        print(row)
    print(f"{'geometric mean':34s} {'':12s}" + "".join(f" {math.exp(sum(v) / len(v)):8.3f}" for v in logs.values()))


if __name__ == "__main__":
    main()
