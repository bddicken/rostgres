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
  checkpoint before, taken from a sweep that measured both. From
  checkpoint 4 on the sweep has 68 workloads (two sort workloads were
  added), which puts checkpoint 3 at 0.775 on that scale.
- The time column is always over the 66 workloads that existed at
  checkpoint 1, so that it can be compared down the column.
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
| 2 | `perf-cp2` | 2769626143 | 0.778 | -4.2% | 0.771 | 1.00 / 1.01 |
| 3 | `perf-cp3` | 71f13eca27 | 0.769 | -1.7% | 0.755 | 1.01 / 1.02 |
| 4 | `perf-cp4` | 490b809032 | 0.758 | -2.2% | 0.739 | 1.03 / 1.01 |
| 5 | `perf-cp5` | 121a25c0cd | 0.755 | -0.4% | 0.736 | 1.03 / 1.03 |
| 6 | `perf-cp6` | 9a48eefd70 | 0.733 | -2.5% | 0.728 | 1.05 / 1.03 |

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

The time column for checkpoints 2 to 5 was measured in one run on an idle
machine at 01:07 to 01:30: in time, checkpoint 2 is 3.8% below checkpoint
1, checkpoint 3 2.1% below 2, checkpoint 4 2.1% below 3, checkpoint 5 0.4%
below 4. Against C 19.0, checkpoint 5 takes 26% less time on the benchmark.

Wall-clock movers from checkpoint 1 to 2 (time relative to C, before to
after): DISTINCT 0.98 to 0.73 (-25%), recursive CTE 0.91 to 0.74 (-19%),
generate_series 0.91 to 0.75 (-18%), hash aggregate int key 0.95 to 0.79
(-17%), numeric mul 1.02 to 0.90 (-13%), hash join 0.94 to 0.83 (-12%),
subplan hashed IN 0.94 to 0.83 (-12%). From 2 to 3 (LTO): text
lpad/reverse/left 0.70 to 0.62 (-12%), text ILIKE 0.58 to 0.53 (-8%),
recursive CTE 0.74 to 0.69 (-7%), index-only scan 0.87 to 0.82 (-6%).

## Checkpoint 4: sorting and index scans, second round; PGO as an option (00:52)

| Commit | Change |
|---|---|
| 7b2c69cdef | sorting: second key at a fixed offset, inline put and get, cheaper abbreviation |
| bcd976c88c | index scans: leaf prefetch at pin, all-pass pages, rightmost insert |
| 490b809032 | an opt-in profile-guided build (off by default: changes nothing) |

- Instructions 0.775 to 0.758 (-2.2%); time 0.755 to 0.739 (-2.1%).
- Largest in time, relative to C, before to after: sort ints 0.84 to 0.61
  (-28%), window row_number 0.85 to 0.68 (-20%), nested loop index scan
  0.98 to 0.84 (-15%), index-only scan 0.82 to 0.70 (-15%), insert select
  with index 0.88 to 0.80 (-9%), merge join 0.85 to 0.78 (-9%), sort wide
  rows 0.91 to 0.83 (-9%).
- pgbench select-only 1.01 to 1.03: the first movement there. TPC-B level.
- The profile-guided build is not part of these numbers. Measured by its
  agent against the LTO build, trained on a mix that excludes the
  benchmark: 0.935 of the time, 0.967 of the instructions, pgbench 1.03 and
  1.02. Trained on the benchmark itself it shows twice the gain, which is
  overfitting. Not built on Linux.
- Checks: gate passed on 490b809032. On the LTO build: replay identical,
  behavior suite 157 of 157, upstream tests 355 passed, 0 failed. No Linux
  check of this commit on its own; checkpoint 5 contains it.

## Checkpoint 5: short statements (01:05)

| Commit | Change |
|---|---|
| 14bd0288f6 | `oltp.sh`: instructions of a backend serving short statements |
| 15a87278c5 | B-tree: first key compared inline in the page binary search |
| 73cc599424 | catalog caches: a memo of `pg_type` and `pg_amop` fields, inlined lookups |
| 15db7fcd4d | visibility: a hinted tuple decided at the top of `HeapTupleSatisfiesMVCC` |
| d342f1202f | pruning: `PruneState` left uninitialized, as the C does |
| 73d2967e4e | `hash_bytes`: a straight path for 16- and 20-byte keys |
| 121a25c0cd | `pq_getmessage`: no `PG_TRY` when the buffer cannot need to grow |

- Instructions 0.758 to 0.755 (-0.4%) over the benchmark, which is mostly
  long statements; time 0.739 to 0.736 (-0.4%).
- On what it was aimed at, instructions of one backend relative to C
  (`oltp.sh`), before to after: pgbench select-only prepared 0.942 to 0.901
  (-4.4%), TPC-B prepared 0.972 to 0.935 (-3.8%), select-only simple
  protocol 0.960 to 0.943, TPC-B simple 0.948 to 0.937, 12k short selects
  0.951 to 0.928 (-2.4%).
- pgbench throughput: TPC-B 1.01 to 1.03, select-only unchanged at 1.03.
  The 4% fewer instructions per select did not become more transactions:
  at 4 clients on a socket most of a transaction's time is not the
  backend's own instructions.
- Other movers in time: jsonb containment 0.86 to 0.78 (-8%), COPY in csv
  0.80 to 0.75 (-6%), array ops 0.89 to 0.85 (-4%), hash aggregate int key
  0.78 to 0.75 (-4%). `create index int` went 0.90 to 0.96; it has moved
  by that much between runs of one build before and is I/O bound, so it
  is watched, not explained.
- Nothing is above 1.0 against C in time; the closest is text regex, 0.99.
- A new behavior test, `types/type_changes_under_prepared`, covers the
  memo's invalidation: the suite is now 158 tests.
- Checks: gate passed on 121a25c0cd. On the LTO build: replay identical,
  behavior suite 158 of 158, upstream tests 355 passed, 0 failed. Linux
  check passed on 90ca554cc2 (this checkpoint plus this file).

## Checkpoint 6: write path, operators in the interpreter, planner memos, buffer and lock managers (03:40)

| Commit | Change |
|---|---|
| 6ee2accc78 | line pointers read and written as one 32-bit unit |
| c61ef5b08e | CRC-32C on macOS: the PMULL routine when the CPU has it |
| 43a6559646 | WAL insertion: CRC in one pass after the copy, positions by addition |
| f52b3c9ed8 | heap delete and update: packed sort of TIDs, large buffers out of the frame |
| b00f48bf7e | B-tree insert: `_bt_split` kept out of `_bt_insertonpg`'s frame |
| de767673db | set-returning functions: no per-row usage accounting when off |
| d79acfc957 | interpreter: built-in operators and aggregate transitions computed in the step |
| c8edcb393c | `downcase_identifier` eight bytes at a time |
| 0734d7af2d | `enforce_generic_type_consistency`: array left uninitialized, as in C |
| 534c346517 | catalog caches: memos for operators, functions, names, operator families |
| d498d791e0 | dynahash: a search for tables with plain byte keys |
| b7d1941299 | LWLocks: uncontended acquire and release without a stack frame |
| 7651b57e9a | resource owners: enlarge and forget-last without a stack frame |
| 3662e9ad51 | buffer manager: cheaper pin, lock and release of a cached page |
| 615fa33c94 | lock manager: cheaper relation locks |
| 9a48eefd70 | predicate locks: test for a serializable transaction before the call |

- Instructions 0.752 to 0.733 in the same sweep (-2.5%); time 0.738 to
  0.728 in the same run (-1.4%).
- Largest in time, relative to C, before to after: update 10% 0.92 to 0.80
  (-13%), index-only scan 0.69 to 0.62 (-10%), generate_series 0.72 to 0.66
  (-9%), merge join 0.78 to 0.71 (-9%), sql function calls 0.88 to 0.81
  (-8%), delete 10% 0.89 to 0.83 (-7%), nested loop index scan 0.82 to 0.77
  (-6%), seqscan filter count 0.86 to 0.81 (-6%), catalog script 0.95 to
  0.91 (-4%).
- Short statements, instructions of one backend relative to C (`oltp.sh`,
  idle machine, minimum of 5 to 15 runs), before to after:

  | Script | Checkpoint 5 | Checkpoint 6 |
  |---|---|---|
  | pgbench select-only, prepared | 0.858 | 0.821 (-4.3%) |
  | pgbench TPC-B, prepared | 0.906 | 0.857 (-5.4%) |
  | pgbench select-only, simple protocol | 0.907 | 0.857 (-5.5%) |
  | pgbench TPC-B, simple protocol | 0.914 | 0.874 (-4.4%) |
  | 12k short selects | 0.885 | 0.846 (-4.4%) |
  | catalog queries and DDL | 0.936 | 0.883 (-5.6%) |

  The backend's cycles for the prepared select are 0.84 of C's and its
  elapsed time for the pipelined script 0.76.
- pgbench throughput 1.04 / 1.02 to 1.05 / 1.03 in the same run. It moves
  far less than the backend's own cost: with 4 clients on a socket, the
  client, the kernel's socket work and scheduling are most of a
  transaction.
- Three of the four agents missed the aims they were given (5 to 8%
  fewer instructions on their targets; they reached 1 to 5%).
- Looked slower in the benchmark run and were measured again, checkpoint 5
  against 6 directly, 8 rounds: int to text and back 1.009, COPY in csv
  1.008, text upper/concat/length 1.004, text to numeric 0.989. Noise or
  under 1%. `create index int` read 1.09 against C: in that run both
  servers took 370 to 520 ms for what takes 245 ms (the disk was busy);
  its instructions are 0.86 of C's.
- The behavior suite gained `queries/catalog_changes_under_planning` (159
  tests), which fails if any of the new memos is not invalidated.
- Checks: gate passed on 9a48eefd70. On the LTO build: replay identical,
  behavior suite 159 of 159, upstream tests 355 passed, 0 failed. Linux
  check passed on 9a48eefd70.
