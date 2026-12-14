# Checkpoints of the performance work

One entry per checked state of the branch `perf`, newest last. Each has a
local tag (`git checkout perf-cp2`, `git diff perf-cp1 perf-cp2`), so any of
them can be gone back to. What each change is and what its agent measured is
in the commit messages; `RESULTS.md` is the write-up of the first session.

How to read the numbers:

- **Instructions** is the geometric mean, over the 66 workloads of
  `sqlbench.py`, of instructions retired relative to C PostgreSQL 19.0
  (`isweep.py`). It does not depend on machine load, so it is measured at
  every checkpoint. Below 1 is better. Sweeps differ by about 0.005 from
  one run to the next (the same build gave 0.778 and 0.782).
- **Time** is the same mean of wall-clock medians (`sqlbench.py`, 4 rounds,
  idle machine). It is the number that counts, and is measured when the
  machine is idle between batches; "pending" means not yet.
- **pgbench** is throughput relative to C (above 1 is better), scale 20, 4
  clients, prepared statements: select-only / TPC-B.
- "vs previous" is the change of the instructions figure from the
  checkpoint before.
- **Checks**: the gate (`port/tools/gate.sh`: regression replay against C
  19.0 at wire level, behavior suite, all upstream tests, on a build with
  assertions), the Linux check (`port/docker/test.sh`, arm64; "passes"
  means the six failures C has in that container and no other), and from
  checkpoint 3 on the same replay, behavior suite and upstream tests on the
  build without assertions, which is the one with LTO.

| | Tag | Commit | Instructions | vs previous | Time | pgbench |
|---|---|---|---|---|---|---|
| 0 | `perf-cp0` | 7130ff8494 | 1.007 | | 1.014 | 1.01 / 1.04 |
| 1 | `perf-cp1` | fb1d26dabe | 0.812 | -19.4% | 0.801 | 1.00 / 1.01 |
| 2 | `perf-cp2` | 2769626143 | 0.778 | -4.2% | pending | pending |
| 3 | `perf-cp3` | 71f13eca27 | 0.769 | -1.7% | pending | pending |

## Checkpoint 0: before the performance work

Rostgres as the port left it: the speed of the C, a little slower on
expression-heavy statements (DISTINCT 1.18, LIKE 1.06, aggregates 1.04).

## Checkpoint 1: the first session (2026-12-13, about 16:30 to 18:50)

Eight changes: strings, COPY, the expression interpreter, sort, numeric,
sequential scan, B-tree comparisons, JSON. Details and the full table are in
`RESULTS.md`.

- Instructions 1.007 to 0.812 (-19.4%); time 1.014 to 0.801 (-21%).
- Largest: string functions 0.39 to 0.75 of C's time, COPY out 0.40 to
  0.72, COPY in 0.55 to 0.90, timestamp output 0.70, PL/pgSQL loop 0.79,
  DISTINCT 1.18 to 0.98.
- pgbench did not move.
- Checks: gate passed on 59465e9041. Linux check passed on fb1d26dabe.

## Checkpoint 2: memory contexts, hash join and aggregate, tuple deform (21:50)

| Commit | Change |
|---|---|
| b6bc86a72a | clippy clean on a build without assertions |
| 711d9e1994 | memory contexts: frameless fast paths, inline zeroing, cheaper `lappend` |
| 9f248015be | hash join and hash aggregate: integer keys without fmgr, prefetched build |
| 3e1fbc6767 | tuple deform and form: one pass, no double zeroing, fast paths without NULLs |
| 2769626143 | `isweep.py` |

- Instructions 0.812 to 0.778 (-4.2%).
- Largest, instructions relative to C, before to after: hash aggregate int
  key 0.90 to 0.75 (-17%), hash join 0.95 to 0.79 (-17%), DISTINCT 0.98 to
  0.76 (-22%), recursive CTE 0.98 to 0.80 (-19%), generate_series 0.97 to
  0.82 (-15%), subplan hashed IN 0.93 to 0.83 (-10%), index-only scan 0.94
  to 0.87 (-7%), sort ints 0.88 to 0.83 (-6%), 12k short selects 0.97 to
  0.94 (-3%).
- No workload above 1.0 in instructions.
- Checks: gate passed on 3e1fbc6767. Linux check passed on 2769626143.

## Checkpoint 3: x86-64 verified, thin LTO (22:50)

| Commit | Change |
|---|---|
| ccadbece23 | clippy clean when built for x86-64 or Linux |
| 3dc4c3a94c | `x86-check`: the byte scans and the interpreter verified for x86-64 |
| 71f13eca27 | thin LTO for builds without assertions, with `fn-address-check.py` |

- Instructions 0.782 to 0.769 in the same sweep (-1.7%), all of it from
  LTO.
- Largest: text lpad/reverse/left 0.69 to 0.58 (-16%), generate_series 0.81
  to 0.76 (-7%), text position/replace 0.90 to 0.85 (-5%), recursive CTE
  0.80 to 0.77 (-4%), sql function calls 0.92 to 0.89 (-3%).
- x86-64: no bug found. The SSE2 paths agree with a byte-by-byte reference
  when run as x86-64 under emulation; all 197 interpreter steps leave by a
  jump on x86-64 macOS and Linux. Not yet run on x86-64 hardware.
- Checks: gate passed on 71f13eca27. On the build without assertions (thin
  LTO): regression replay identical, behavior suite 157 of 157, upstream
  tests 355 passed, 0 failed, 35 skipped. Linux check passed on 71f13eca27
  (assert build, so without LTO; the function-address check ran there).
