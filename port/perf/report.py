#!/usr/bin/env python3
"""Summarise result files of the perf tools.

    port/perf/report.py sqlbench LABEL=FILE.tsv [LABEL=FILE.tsv ...]
        one column per run: B's median time relative to A's in that run
    port/perf/report.py behavior FILE.tsv [FILE.tsv ...]
        the behavior suite's --timings files: time in the tests' own
        statements ("script"), per directory of tests and in total, b over a
        (several files: medians per test first)
"""
import collections, math, statistics, sys


def gm(xs):
    return math.exp(sum(math.log(x) for x in xs) / len(xs))


def sqlbench(args):
    runs, names = [], []
    for arg in args:
        label, path = arg.split("=", 1)
        d = {}
        for line in open(path):
            if line.startswith("#") or line.startswith("workload\t"):
                continue
            f = line.rstrip("\n").split("\t")
            d[f[0]] = (float(f[1]), float(f[2]), float(f[3]), len(f[4].split(",")))
            if f[0] not in names:
                names.append(f[0])
        runs.append((label, d))
    print(f"{'workload':36s} {'A ms':>8s} " + " ".join(f"{l:>10s}" for l, _ in runs))
    for n in names:
        a = next((d[n][0] for _, d in runs if n in d), 0)
        cells = [f"{d[n][2]:10.3f}" if n in d else " " * 10 for _, d in runs]
        print(f"{n:36s} {a:8.1f} " + " ".join(cells))
    cells = []
    for _, d in runs:
        r = [v[2] for k, v in d.items() if v[3] > 1]
        cells.append(f"{gm(r):10.4f}" if r else " " * 10)
    print(f"{'geometric mean (timed workloads)':36s} {'':8s} " + " ".join(cells))


def behavior(paths):
    per = collections.defaultdict(lambda: collections.defaultdict(list))
    for path in paths:
        for line in open(path):
            f = line.rstrip("\n").split("\t")
            if f[0] == "test":
                continue
            per[f[0]][f[1]].append(float(f[3]))
    groups = collections.defaultdict(lambda: [0.0, 0.0, 0])
    ratios = []
    for test, sides in per.items():
        a, b = statistics.median(sides["a"]), statistics.median(sides["b"])
        g = groups[test.split("/")[0]]
        g[0] += a; g[1] += b; g[2] += 1
        if a > 0.05:
            ratios.append(b / a)
    ta = sum(g[0] for g in groups.values()); tb = sum(g[1] for g in groups.values())
    print(f"{'tests':24s} {'n':>4s} {'a s':>9s} {'b s':>9s} {'b/a':>7s}")
    for name, (a, b, n) in sorted(groups.items()):
        print(f"{name:24s} {n:4d} {a:9.2f} {b:9.2f} {b / a:7.3f}")
    print(f"{'all':24s} {len(per):4d} {ta:9.2f} {tb:9.2f} {tb / ta:7.3f}")
    print(f"geometric mean of per-test b/a (tests over 50 ms): {gm(ratios):.4f}")


if __name__ == "__main__":
    {"sqlbench": sqlbench, "behavior": behavior}[sys.argv[1]](sys.argv[2:])
