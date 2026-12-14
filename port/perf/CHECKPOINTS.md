# Checkpoints of the performance work

One entry per checked state of the performance work, newest last (it was
done on a branch `perf`, which became `main` on 2026-12-14). Each has a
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
  checkpoint 1, so that it can be compared down the column. Checkpoint 7
  added 11 regex workloads; over all 79 the time is 0.759 at checkpoint
  6, 0.648 at 7 and 0.626 at 8, and instructions 0.764, 0.651 and 0.633.
  For 7 and 8 the instructions column is over the 68 workloads of
  checkpoint 6, which is at 0.735 on that scale.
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
| 7 | `perf-cp7` | e042ec5d95 | 0.692 | -5.8% | 0.686 | 1.06 / 1.03 |
| 8 | `perf-cp8` | bb79f615c8 | 0.690 | -0.2% | 0.677 | 1.06 / 1.04 |
| 9 | `perf-cp9` | ae988d9595 | 0.666 | -3.7% | 0.652 | 1.05 / 1.04 |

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

## Checkpoint 7: index probes, regex, tuple deform again, numeric and arrays, statement overhead (05:13)

| Commit | Change |
|---|---|
| 6e29d88725 | B-tree: an inline check for a scan whose only key is `IS NOT NULL` |
| bea732a378 | eleven regex workloads, and `regex-diff.py` |
| 7c881cf330 | `pg_utf2wchar_with_len`: a run of ASCII bytes at once |
| 1e9975a8f5 | regex: the DFAs of a compiled regex kept between executions |
| 740872fa42 | DECISIONS entry 18: what the kept DFAs cost in memory |
| 99bbc556f2 | `GetMemoryChunkSpace` from the chunk header |
| 0987e1d6ea | numeric: a short argument copied with two loads and stores |
| 6dccee5feb | tuple deform: the no-NULL path for every attribute |
| e996a6b3b9 | `heap_form_minimal_tuple`: a path for one by-value column |
| 919fb48cb6 | numeric: inline small copies, digits to text by pairs |
| 60ff0b5c7f | `string_to_array` builds the result array directly |
| ffd95bda45 | tuple hash table: one text key hashed and compared directly |
| 1ca7563b08 | `socket_putmessage`: one copy when the message fits |
| 85f4a9e02f | portals: the unnamed portal remembered; no commit scan of an empty table |
| e042ec5d95 | `check_log_duration`, `AtEOXact_GUC`: early return without a frame |

- Instructions 0.735 to 0.692 (-5.8%) on the 68 workloads of checkpoint 6;
  time 0.726 to 0.686 (-5.5%) on the 66 of checkpoint 1, in one run on an
  idle machine. The largest step since the first session.
- Largest in time, relative to C, before to after: text regex 0.99 to 0.33
  (-66%; the last workload that was level with C), the new regex workloads
  0.92..1.03 to 0.27..0.83, array ops 0.81 to 0.44 (-46%), numeric to text
  0.85 to 0.73 (-14%), recursive CTE 0.65 to 0.57 (-12%), numeric compare
  filter 0.77 to 0.69 (-10%); in instructions also hash aggregate text key
  0.87 to 0.69 (-20%), generate_series 0.70 to 0.62 (-11%), numeric
  add/sub, arithmetic, sum/avg, max -8 to -10%.
- Short statements, instructions of one backend relative to C (`oltp.sh`):
  12k short selects 0.846 to 0.723 (-15%: the planner's endpoint probe,
  83.7k instructions in C, now 32.3k), pgbench select-only prepared 0.816
  to 0.781 (-4.4%), TPC-B prepared 0.861 to 0.844 (-2.0%), select-only
  simple 0.857 to 0.848, catalog script 0.880 to 0.871.
- pgbench throughput 1.05 / 1.04 to 1.06 / 1.03 in the same run: level.
- `numeric mixed int` takes 8% fewer instructions and 2% more time than
  at checkpoint 6 (0.92 to 0.94 of C); its agent saw the same and did not
  find the cause. `merge join`, `sort ints`, `index only scan` read 2 to
  3% slower in this run on code that did not change: noise.
- A compiled regex now keeps its DFAs: up to 128 kB more memory per
  cached pattern in a backend that runs regexes (DECISIONS entry 18).
- Checks: gate passed on e042ec5d95. On the LTO build: replay identical,
  behavior suite 159 of 159, upstream tests 355 passed, 0 failed. The
  Linux check ran on 8e6e97be1a, three commits later, and passed.

## Checkpoint 8: text copies, the remaining regex DFAs, expression set-up (05:48)

| Commit | Change |
|---|---|
| 87d57ef24c | text conversion: small strings copied inline, the detoast test inline |
| 17865ab9fa | `pg_strtoint32_safe`, `pg_strtoint64_safe`: a frameless path for plain decimal input |
| 8e6e97be1a | regex: the sub-match, back-reference and lookaround DFAs kept too |
| bb79f615c8 | expression set-up: a fused sequence chosen without walking the big table |

- Instructions 0.692 to 0.690 (-0.2%) on the 68 workloads, 0.651 to 0.633
  (-2.8%) on all 79; time 0.686 to 0.677 (-1.3%) on the 66, 0.648 to 0.626
  (-3.4%) on all 79.
- Largest in time, relative to C, before to after: regexp_replace with a
  group 0.62 to 0.32 (-49%), regexp_match with groups 0.66 to 0.35 (-47%),
  back-reference 0.72 to 0.48 (-33%), lookahead 0.83 to 0.69 (-17%), int
  to text and back 0.78 to 0.71 (-9%), text upper/concat/length 0.37 to
  0.34 (-7%). (`create index int` 0.96 to 0.71 and `update 10%` 0.82 to
  0.77 are the disk, not these commits.)
- Short statements: unchanged in instructions (select-only prepared 0.779
  to 0.772 of C). The expression set-up change removes cache misses, not
  instructions; pgbench TPC-B 1.03 to 1.04, select-only level at 1.06.
- A fourth agent built an integer path for add, subtract and multiply of
  small numerics, proved it exact on 8.8 million operand pairs, measured
  no gain, and handed back nothing: for short numerics the cost is in
  argument handling, `make_result` and allocation, not in the digit loops.
- At this checkpoint no workload takes more than 0.94 of C's time
  (`numeric mixed int` 0.92 in this run; the catalog and DDL script 0.90,
  `create index text` 0.89, `text to numeric` 0.86); 20 of the 79 take
  less than half.
- Checks: gate passed on bb79f615c8. On the LTO build: replay identical,
  behavior suite 159 of 159, upstream tests 355 passed, 0 failed. Linux
  check passed on bb79f615c8.

## TPC-H added (after checkpoint 8, 2026-12-14 06:40)

No change to the server. `tpch.py` (see `README.md`, "TPC-H") runs the 22
TPC-H queries on both servers: scale factor 2, a database of 3257 MB
against `shared_buffers = 1GB` (3.2 times), `work_mem = 64MB`, median of 3
rounds. Tag `perf-cp8-tpch`. From here on every checkpoint has a TPC-H
line. All figures are relative to C PostgreSQL 19.0, below 1 is better;
"speed-up" is the inverse.

| Build | Time, geometric mean (2 workers) | Time, sum of the 22 | Time, no workers | Instructions |
|---|---|---|---|---|
| checkpoint 0 (before the performance work) | 1.016 (0.98x) | 1.000 (1.00x) | | 1.035 |
| checkpoint 8 | 0.901 (1.11x) | 0.881 (1.14x) | 0.871 (1.15x) | 0.851 |
| checkpoint 9 | 0.846 (1.18x) | 0.800 (1.25x) | 0.804 (1.24x) | 0.767 |

- Both servers returned the same rows for all 22 queries in every run.
- Sum of the 22 medians at checkpoint 8: C 14.94 s, Rostgres 13.16 s; with
  no parallel workers 28.19 s and 24.36 s.
- Per query at checkpoint 8 (2 workers): the largest gains are q13 0.81,
  q22 0.82, q18 0.85 (the heaviest query: 5.24 s to 4.46 s), q06 0.86,
  q19 0.86, q09 0.87; the smallest are q04 1.00, q11 0.97, q20 0.96.
- The gain is much smaller than on `sqlbench.py` (0.626 over its 79
  workloads). Nothing of the earlier work was aimed at these queries, and
  a third of the time of several of them (q04, q09, q21) is `pread`, which
  is the kernel's and the same for both.
- Where the Rostgres backend spends its time, from profiles of the twelve
  heaviest queries without parallel workers: tuple deforming of the
  16-column `lineitem` row (33% of q06, 25% of q13, 22% of q12, 20% of
  q10); numeric arithmetic and aggregation (`sub_abs`, `make_result`,
  `add_abs`, `mul_var_short`, `accum_sum_add`: 40% of q01); the hash
  aggregate's table and its spilling (q18, q13, q03); the hash join probe
  (`ExecScanHashBucket` 24% of q17); `bpchareq` and `= ANY` (31% of q12);
  LIKE (14% of q13); and page checksums, `_bt_binsrch` and the buffer
  read path under the `pread`s. These are the next batch's targets.
- Result files: `results/tpch-b0.tsv` (checkpoint 0), `tpch-b9.tsv`
  (checkpoint 8), `tpch-b9-serial.tsv` (no workers), `tpch-icount-b9.tsv`
  (instructions, C, checkpoint 0 and checkpoint 8).

## Checkpoint 9: the TPC-H batch (2026-12-14 08:05)

Five agents, each on one thing the TPC-H profile of checkpoint 8 showed.

| Commit | Change |
|---|---|
| 4638086dad | `char(n)` comparison: true length eight bytes at a time, short strings compared inline |
| 03fb438bc6 | `scalar = ANY (array)`: the comparison without fmgr for strings and integers |
| 4a8a3fa04d | numeric `+`, `-`, `*` and comparisons: short operands in 64-bit integers, in place |
| 287159aa49 | `sum(numeric)`, `avg(numeric)`: the transition in place, the final step without the subtraction |
| 0e03d6b65f | page checksum on arm64: NEON by hand (was 1.43 of C's time per page, now 0.77) |
| 8acc31bcd0 | hash join probe: the bucket walk inline, a call only at a hash match |
| 65cf56fae3 | hash aggregate spill: tuple formed from the input slot, one tape write, one tape read |
| bd2154076c | tuple deform: a loop for short varlenas after the cached offsets |
| 00b3d47735 | `ExecStoreBufferHeapTuple`: the common case inline and without a frame |
| ae988d9595 | `heap_getnextslot`: the next tuple on the same page with a small frame |

- **TPC-H**, scale factor 2, relative to C, checkpoint 8 to 9: time,
  geometric mean of the 22 queries with 2 workers, 0.901 to 0.846 (-6.1%;
  1.11x to 1.18x); sum of the 22, 0.881 to 0.800 (13.16 s to 11.93 s; C
  14.90 s); without parallel workers 0.871 to 0.804 (-7.7%; 1.15x to
  1.24x), sum 24.36 s to 21.78 s (C 28.77 s); instructions 0.851 to 0.767
  (-9.9%). Same rows on both servers for all 22 queries in both runs.
- Per query, time without parallel workers, relative to C, 8 to 9: q01
  0.94 to 0.54 (4.24 s for C, 2.29 s now), q03 0.83 to 0.71, q18 0.83 to
  0.75, q12 0.86 to 0.75, q06 0.84 to 0.76, q10 0.85 to 0.78, q14 0.85 to
  0.78, q15 0.85 to 0.79, q22 0.74 to 0.68, q19 0.94 to 0.85. Least moved:
  q11 0.96 to 0.92, q20 0.95 to 0.93, q13 0.81 to 0.81, q09 0.84 to 0.83.
  With 2 workers q01 is 0.53 and q04 0.98; no query is slower than C.
- `sqlbench.py`: instructions 0.690 to 0.666 (-3.7%) on the 68 workloads,
  0.634 to 0.612 on all 79; time 0.677 to 0.652 (-3.6%) on the 66, 0.626
  to 0.606 on all 79. Largest in time, relative to C, before to after:
  `numeric add/sub` 0.84 to 0.52, `numeric mixed int` 0.92 to 0.60 (it was
  the slowest workload at checkpoint 8), `numeric mul` 0.80 to 0.64,
  `numeric div` 0.80 to 0.65, `numeric arithmetic` 0.82 to 0.66, `numeric
  sum/avg` 0.81 to 0.70, `hash aggregate int key` 0.73 to 0.66.
  (`create index int` 0.71 to 0.87 is the disk again: instructions are
  unchanged.)
- One workload costs more: `recursive cte`, +2.6% in instructions (0.574
  to 0.578 of C in time). With thin LTO the executor crate's split into
  code units shifted and `ExecScan` is no longer inlined into
  `ExecWorkTableScan`; 19.0's C does not inline it there either.
- Short statements: unchanged (select-only prepared 0.777 to 0.778 of C
  in instructions, TPC-B 0.843 to 0.834); pgbench 1.05 / 1.04.
- What the agents found and did not change: LIKE is already at 0.65 of C
  on q13 (the skip to the next candidate byte exists); the `kill` calls in
  the profiles are the wake-ups of I/O workers, fewer per page than C
  sends; `_bt_binsrch`, the private reference counts and the read path
  are at or below C's cost; prefetching the next tuple of a page gave
  nothing (the hardware prefetcher keeps up).
- What the agents saw and left: a fused interpreter step for `char(n) =
  constant` (3% of q10); the constant array of an IN list is still decoded
  per row (5 to 8% of q12); spilled tuples written back without being
  re-formed (2% of q18); the first transition of a group still allocates
  (q18, q03, many groups); a batched or prefetching hash table lookup for
  the aggregate (q13, q18: the insert is cache misses); `ExecScan` as an
  inline twin for every scan node (2% for work-table, function and values
  scans, and it would undo the recursive CTE cost); an AVX2 checksum with
  the same reassociation, which needs x86 hardware.
- Measuring note: `tpch.py icount` is only valid on a quiet machine. Each
  install's copy of the template has its own pages in the kernel's cache,
  and when other jobs push them out the kernel's work for the reads is
  counted too: agents saw the same binary differ by a factor of 2 on q09.
  The figures above are from an idle machine and repeat to three digits.
- Checks: gate passed on ae988d9595. On the LTO build: replay identical
  (586 recordings), behavior suite 159 of 159, upstream tests 355 passed,
  0 failed. Linux check passed on efc486e992 (the same server code; the
  three commits between are benchmark tools).

## Checkpoint 9 measured one server at a time, with TPC-C (2026-12-14 09:40)

No change to the server: `perf-cp9` measured again by `suite.sh`, which
from efc486e992 on has only one server running at any time in every step
(`sqlbench.py` used to keep both up, the other one idle), and which now
includes TPC-C (`tpcc.py`, README "TPC-C"). Idle machine, C PostgreSQL
19.0 against Rostgres at ae988d9595.

| Benchmark | C 19.0 | Rostgres | Rostgres relative to C |
|---|---|---|---|
| `sqlbench.py`, 79 statements, geometric mean of time | | | 0.604 of the time (1.66x) |
| TPC-H, scale factor 2 (3.3 GB), geometric mean of 22 queries | | | 0.847 of the time (1.18x) |
| TPC-H, the 22 queries summed | 14.94 s | 11.96 s | 0.801 of the time (1.25x) |
| TPC-C, 30 warehouses (3.1 GB), 4 clients, transactions per second | 6565 | 7116 | 1.084 of the throughput |
| TPC-C, new-orders per minute | 177,555 | 191,955 | 1.081 |
| pgbench select-only, scale 20, 4 clients, transactions per second | 224,418 | 237,449 | 1.058 |
| pgbench TPC-B, the same | 30,214 | 31,201 | 1.033 |
| behavior suite, 159 tests, 153,073 steps, time in the tests' own statements | 112.9 s | 100.5 s | 0.890 of the time (1.12x) |

- TPC-C: three rounds of 60 s per server; every one of Rostgres's three
  runs (6911, 7267, 7116) is above every one of C's (6565, 6545, 6691).
  No transaction failed, the four consistency conditions held after every
  run on both servers, and the same 3000 seeded transactions left the
  same contents in all tables on both. None of the performance work was
  aimed at it; it has not been profiled.
- TPC-H: the same rows from both servers for all 22 queries.
- TPC-H at scale factor 30 (48 GB on 16 GB of memory) was started and
  stopped at the owner's word after one pass per server over 17 of the
  queries: 788 s for C, 800 s for Rostgres, the disk's time (README, "Larger
  than memory"). It is no longer a step of the suite.
- The behavior suite (`compat/run-behavior.sh --jobs 1 --sides-in-turn
  --timings`, one run): the tests were written to compare behaviour, not
  for speed, and none of the performance work looked at them. It was 0.998
  before the work and 0.959 at checkpoint 2 (`RESULTS.md`). Geometric mean
  over the tests of more than 50 ms: 0.926. Most of the time and of the
  gain is in `volume` (41.7 s to 34.3 s), `generated_queries` (12.9 s to
  10.4 s) and `soak` (12.2 s to 10.8 s); `databases` and `protocol`, which
  wait on the server rather than compute, are unchanged. The times include
  the client.
- Result files: `results/sqlbench-cp9.tsv`, `pgbench-cp9.tsv`,
  `tpch-cp9.tsv`, `tpcc-cp9.tsv`, `behavior-cp9.tsv`,
  `tpch-sf30-cp9-stopped.txt`.

## Where it stands, and what is open

Against C PostgreSQL 19.0 on this machine, checkpoint 9 takes 0.65 of the
time on the original 66 workloads (0.60 on all 79); TPC-H at scale factor 2
takes 0.85 of the time per query (geometric mean; 0.80 of the summed time,
and 0.80 and 0.76 without parallel workers); TPC-C at 30 warehouses runs at
1.08 of the throughput; a backend serving pgbench's prepared select retires
0.78 of the instructions, and pgbench at 4 clients runs at 1.06
(select-only) and 1.03 (TPC-B) of the throughput.

The performance work is paused here at the owner's word (2026-12-14).

Open, in the order they matter:

- **TPC-C has been measured and not looked at.** 1.08 is the by-product of
  work aimed elsewhere. Where a backend spends its time in a new-order or
  a payment (the extended protocol, row locks, B-tree inserts, WAL
  records, the snapshot per statement) has not been profiled.
- **Nothing has been measured where the disk matters.** The databases of
  TPC-H and TPC-C are three times `shared_buffers`, so the buffer pool
  turns over, but every read is served from the kernel's page cache. The
  one run on a database larger than memory (TPC-H, scale factor 30) took
  the same time on both servers.
- **The parallel paths are untouched.** With 2 workers the TPC-H gain is
  smaller than without (0.846 against 0.804): parallel hash join, parallel
  aggregation and the tuple queues between workers and leader run 19.0's
  code as translated.

- **x86-64 has been compiled and partly emulated, never run.** The byte
  scans were run as x86-64 under qemu and the interpreter's jumps checked in
  the compiled code (checkpoint 3), for the first session's changes only.
  The later vector code (private refcount search, fast-path lock groups)
  was checked by its agent on a small extract; the B-tree prefetch and the
  rest have x86-64 branches that have only been type-checked or not built at
  all. Run `port/docker/test.sh` on an x86-64 host, and `port/perf/x86-check.sh`.
- **The gate tests a build without LTO; the build people run has LTO.** Each
  checkpoint ran the replay, the behavior suite and the upstream tests on
  the LTO build by hand (`DECISIONS.md` entry 17). The gate should do it.
  On Linux, LTO has been built and tested once, by its agent.
- **Catalog-cache memos** (73cc599424, 534c346517): the riskiest kind of
  change made here. Two behavior tests fail if an invalidation is missed;
  they cover the catalogs the memos copy, not every way those catalogs can
  change.
- **The profile-guided build** is an option, off by default, never built on
  Linux; it measured 0.935 of the LTO build's time at checkpoint 4 and has
  not been measured since.
- `port/perf/x86-check/tailcalls.py` cannot read an `.rlib` built with
  thin LTO; `fn-address-check.py` checks the same property on the linked
  binary.
- Clippy has never been run on Linux; two warnings are known there
  (`src/pg_sys/libc.rs:1159`, `src/backend/port/sysv_shmem.rs:661`).
- pgbench throughput moved 5% while the backend's own instructions for
  the same statements fell 23%. To learn whether more backend work can
  show, measure with more clients than cores and over TCP, and profile
  the whole system rather than one backend.

Not done, from the agents' notes, largest first by their estimates:

- Lookahead regexes: memoise the plain-arc part of `miss()` (20 to 30%).
- `CoerceViaIO` in the interpreter calling input and output functions
  directly (8% of "int to text and back").
- From the TPC-H batch (checkpoint 9 has the list): the IN list's
  constant array decoded once, a fused step for `char(n) = constant`, a
  prefetching lookup in the aggregate's hash table, `ExecScan` inline in
  every scan node, the first transition of a numeric group.
- The top-N sort still uses the generic path.
- A three-step key for fused sequences; a memo for `pg_class_aclmask`;
  the 14 kB `BTScanOpaqueData` allocated per index scan;
  `read_stream_begin` for one-block scans; `pgstat_count_io_op` per
  buffer hit; `PgAioResult` bit-fields read as one word.
