#!/usr/bin/env python3
"""Draw the races of the top-level README: one animated SVG per benchmark,
with a ball for C Postgres and a ball for Rostgres.

    port/perf/races.py [--label cp9] [--results port/perf/results] [--out port/perf/races]

It reads the result files of one label (sqlbench-LABEL.tsv, tpch-LABEL.tsv,
tpcc-LABEL.tsv, pgbench-LABEL.tsv, behavior-LABEL.tsv), prints the figures,
and writes tpch.svg, tpcc.svg, pgbench-select.svg, pgbench-tpcb.svg,
scenarios.svg and micro.svg.

In a picture the faster server's ball crosses in one second and the other
one is slower in proportion, whether the benchmark measures a time or a
rate. The pictures are plain SVG with a CSS animation and no script, which
is what GitHub shows in a README; they stand still for a reader who asked
for reduced motion, each ball where it is when the faster one arrives.
"""
import argparse, collections, html, pathlib, statistics

HERE = pathlib.Path(__file__).resolve().parent
# Purple for Rostgres, and a green that goes with it for Postgres.
SIDES = (("a", "Postgres", "#2fd6a1"), ("b", "Rostgres", "#7c5cff"))

# The picture, in its own units: a frame, a heading, and two lanes, each a
# dark label and a track that runs to the inside of the frame.
W, PAD, BORDER = 520, 16, 2
HEAD = 44                      # height of the heading above the lanes
LANE, GAP = 58, 4
LABEL = 132                    # as wide as its two lines need, and no wider
R = (LANE + GAP) / 2           # a ball fills its lane and the gap: the two touch
H = PAD + HEAD + 2 * LANE + GAP + PAD + 6
FONT = "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace"


def rows(path):
    return [line.rstrip("\n").split("\t") for line in open(path)
            if not line.startswith("#")]


def figures(results, label):
    """[(file name, heading, unit, decimals, higher is faster, a, b)]"""
    f = lambda name: results / f"{name}-{label}.tsv"

    q = [r for r in rows(f("tpch"))[1:] if r[0].startswith("q")]
    tpch = [sum(float(r[i]) for r in q) for i in (1, 2)]

    tpcc = next(r for r in rows(f("tpcc")) if r[0] == "all")

    tps = collections.defaultdict(list)
    for script, side, _, value in rows(f("pgbench")):
        tps[script, side].append(float(value))
    pgbench = {k: statistics.median(v) for k, v in tps.items()}

    spent = collections.defaultdict(float)
    tests = set()
    head, *body = rows(f("behavior"))
    for r in body:
        r = dict(zip(head, r))
        spent[r["side"]] += float(r["script"])
        tests.add(r["test"])

    # Setup steps run once; a timed workload has several runs.
    timed = [r for r in rows(f("sqlbench"))[1:] if "," in r[4]]
    micro = [sum(float(r[i]) for r in timed) / 1000 for i in (1, 2)]

    return [
        ("tpch", f"TPC-H, {len(q)} queries", "s", 2, False, *tpch),
        ("tpcc", "TPC-C", "tps", 0, True, float(tpcc[1]), float(tpcc[2])),
        ("pgbench-select", "pgbench, select-only", "tps", 0, True,
         pgbench["select", "a"], pgbench["select", "b"]),
        ("pgbench-tpcb", "pgbench, TPC-B", "tps", 0, True,
         pgbench["tpcb", "a"], pgbench["tpcb", "b"]),
        ("scenarios", f"{len(tests)} scenario tests", "s", 2, False, spent["a"], spent["b"]),
        ("micro", f"{len(timed)} micro-benchmarks", "s", 2, False, *micro),
    ]


def gain(higher, a, b):
    """How many times as fast B is as A."""
    return b / a if higher else a / b


def said(g):
    return f"{g:.2f}× faster" if g >= 1 else f"{1 / g:.2f}× slower"


def svg(heading, unit, decimals, higher, a, b):
    value = {"a": a, "b": b}
    cost = {s: (1 / v if higher else v) for s, v in value.items()}
    best = min(cost.values())
    order = sorted(SIDES, key=lambda side: cost[side[0]])   # the faster on top
    left = PAD + LABEL + R                      # the ball's centre at the start
    travel = W - BORDER - R - left
    text = lambda s: html.escape(s, quote=True)
    shown = {s: f"{v:,.{decimals}f} {unit}" for s, v in value.items()}
    alt = (f"{heading}: C Postgres {shown['a']}, Rostgres {shown['b']}, "
           f"Rostgres is {said(gain(higher, a, b))}")
    out = [
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" '
        f'height="{H}" role="img" aria-label="{text(alt)}">',
        f"<title>{text(alt)}</title>",
        "<style>"
        f"text {{ font-family: {FONT}; letter-spacing: -0.04em; }}"
        ".ball { animation: race linear infinite alternate; }"
        f"@keyframes race {{ from {{ transform: translateX(0); }} "
        f"to {{ transform: translateX({travel:g}px); }} }}"
        "@media (prefers-reduced-motion: reduce) { .ball { animation: none; } }"
        "</style>",
        f'<rect x="{BORDER / 2}" y="{BORDER / 2}" width="{W - BORDER}" height="{H - BORDER}" '
        f'rx="6" fill="#f2f1f7" stroke="#bcb9cb" stroke-width="{BORDER}"/>',
        f'<text x="{PAD}" y="{PAD + 24}" font-size="19" font-weight="700" fill="#0b0b0b">'
        f"{text(heading)}</text>",
        f'<text x="{W - PAD}" y="{PAD + 24}" font-size="19" fill="#52514e" text-anchor="end">'
        f"{text(said(gain(higher, a, b)))}</text>",
    ]
    for i, (side, name, colour) in enumerate(order):
        y = PAD + HEAD + i * (LANE + GAP)
        seconds = cost[side] / best
        rest = travel * best / cost[side]
        out += [
            f'<rect x="{PAD}" y="{y}" width="{LABEL}" height="{LANE}" rx="4" fill="#3b3948"/>',
            f'<text x="{PAD + LABEL / 2}" y="{y + 26}" font-size="21" fill="#fff" '
            f'text-anchor="middle">{text(name)}</text>',
            f'<text x="{PAD + LABEL / 2}" y="{y + 47}" font-size="15.5" fill="#ddd" '
            f'text-anchor="middle">{text(shown[side])}</text>',
            f'<circle class="ball" cx="{left:g}" cy="{y + LANE / 2:g}" r="{R - 0.5:g}" '
            f'fill="{colour}" stroke="#1c163c" stroke-opacity=".3" stroke-width="1" '
            f'style="transform:translateX({rest:.1f}px);animation-duration:{seconds:.3f}s"/>',
        ]
    out.append("</svg>")
    return "\n".join(out) + "\n"


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--label", default="cp9")
    ap.add_argument("--results", type=pathlib.Path, default=HERE / "results")
    ap.add_argument("--out", type=pathlib.Path, default=HERE / "races")
    args = ap.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    for name, heading, unit, decimals, higher, a, b in figures(args.results, args.label):
        (args.out / f"{name}.svg").write_text(svg(heading, unit, decimals, higher, a, b),
                                              encoding="utf-8")
        print(f"{name + '.svg':20} {heading:24} {a:>12,.{decimals}f} {b:>12,.{decimals}f} {unit:4}"
              f" {said(gain(higher, a, b))}")


if __name__ == "__main__":
    main()
