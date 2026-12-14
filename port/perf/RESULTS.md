# Performance work, session of 2026-12-13

This is the write-up of the first session only. The work went on the same
night; `CHECKPOINTS.md` has every later state, what each gained, and what
is open now.

What was changed, what it measured, and what is left. The tools are described
in `README.md`; the raw result files are in `results/`.

All times are on one 8-core Apple Silicon Mac, non-cassert builds, Rostgres
(`b`) against pristine C PostgreSQL 19.0 (`a`). A ratio below 1 means Rostgres
is faster. Nothing here was built or measured on Linux or on x86-64.

## Builds compared

| Label | Commit | Contents |
|---|---|---|
| b0 | 7130ff8494 | Rostgres before this work |
| b1 | b912da8287, cee3ab8407 and f508462ba7 on ab4f91ebdc | strings, COPY, expression interpreter, without the sort change |
| b2 | 59465e9041 | b1 plus sort, numeric, sequential scan, B-tree, JSON |

## Result

| Measure | b0 | b1 | b2 |
|---|---|---|---|
| `sqlbench.py`, geometric mean of b/a, 66 workloads, 4 rounds | 1.014 | 0.828 | 0.801 |
| pgbench select-only, tps b/a (higher is better) | 1.009 | | 1.000 |
| pgbench TPC-B, tps b/a (higher is better) | 1.039 | | 1.012 |
| behavior suite, sum of script times b/a | 0.998 | | 0.959 |

- 21 of the 66 `sqlbench.py` workloads were added during this work by the
  sub-agents, to exercise the code they were changing. The mean therefore
  leans toward the improved areas. On the 38 workloads that existed before
  the work started, b0 was 1.003.
- pgbench did not move: its two rounds of 15 s differ by more than the
  difference between the builds.
- The behavior suite figure for b0 is from the earlier session (117.81 s
  against 117.62 s). The b2 figure replaces 28 tests of the full run with a
  rerun: on the first run from a new install prefix, the tests that load
  modules (`contrib`, `encodings`, `foreign`, `xml`, ...) took up to 6 times
  as long on side b, and at parity on both reruns. That is a first-load cost
  of new dylibs on macOS, not a property of the build. The unreplaced total
  was 1.026. Both files are in `results/`.

## Per workload

Medians of 4 rounds, the two servers in turn. `A ms` is C PostgreSQL 19.0 in
the b0 run.

```
workload                                 A ms         b0         b1         b2
load t (2M rows, insert..select)       2346.7      0.954      0.997      0.957
load t primary key                      305.3      0.981      0.980      0.946
load u (1M rows)                        897.8      0.995      0.983      0.948
load j (300k jsonb)                     762.6      0.942      0.938      0.913
load m (500k multibyte text)            688.0      0.964      0.957      0.948
load w (300k text-heavy rows)           737.7      0.951      0.971      0.968
vacuum analyze                          296.4      1.020      1.019      1.033
copy t to file                          788.9      1.020      0.658      0.641
copy to more files                     1146.4      0.958      0.642      0.637
checkpoint                              181.2      1.035      1.020      1.007
seqscan filter count                     75.0      1.045      0.894      0.843
aggregate sum/avg/min/max               122.3      1.038      0.980      0.892
hash aggregate int key                  169.6      1.017      1.009      0.953
hash aggregate text key                 198.3      1.063      0.908      0.901
hash join 1M x 2M                       335.2      0.994      0.955      0.942
merge join                              120.9      0.898      0.900      0.893
nested loop index scan                  341.3      1.020      1.029      0.982
index only scan range                    43.6      0.968      0.927      0.904
sort ints                               349.1      0.996      0.982      0.893
sort text                               184.2      1.002      1.002      0.938
window row_number                       520.7      1.000      0.965      0.904
numeric arithmetic                      282.8      0.989      0.955      0.939
timestamp/date functions                225.7      0.994      0.715      0.702
text LIKE                               145.9      1.063      0.701      0.688
text regex                              653.8      1.012      1.001      0.997
text upper/concat/length                276.8      1.029      0.400      0.393
int to text and back                    143.7      0.999      0.854      0.810
jsonb extract                            35.4      1.003      0.948      0.942
jsonb containment                        31.9      1.012      0.941      0.942
jsonb out and parse                     350.9      0.983      0.975      0.915
generate_series expr                    214.4      1.039      0.950      0.907
case/coalesce expr                       88.8      1.038      0.839      0.870
subplan hashed IN                       171.0      1.010      0.961      0.940
distinct                                152.5      1.182      1.013      0.976
copy out                                631.0      0.989      0.579      0.552
copy out csv                            648.5      0.927      0.566      0.551
copy in                                 878.2      1.014      0.840      0.902
copy out narrow ints                    259.1      0.956      0.698      0.718
copy out text-heavy                     119.9      0.986      0.411      0.395
copy out csv text-heavy                 115.0      0.812      0.429      0.421
copy in csv                             884.9      1.015      0.851      0.848
copy in text-heavy                      182.4      0.931      0.653      0.644
copy in csv text-heavy                  227.7      0.985      0.545      0.550
insert select with index                207.6      0.979      0.976      0.932
create index int                        244.8      1.015      1.010      1.021
create index text                       548.4      1.022      0.998      0.978
update 10%                              420.7      1.024      1.000      0.954
delete 10%                               86.0      1.032      0.966      0.918
plpgsql loop                            152.0      0.941      0.806      0.788
sql function calls                      165.1      1.003      0.963      0.949
recursive cte                           120.7      1.065      0.934      0.913
array ops                               240.5      1.050      1.037      1.026
text length                             126.7      1.040      0.595      0.568
text lower                              127.6      1.036      0.668      0.646
text ILIKE                              264.5      1.020      0.574      0.585
text LIKE prefix                         77.0      1.177      0.899      0.843
text position/replace                   342.0      1.102      0.751      0.749
text substr middle                      174.2      1.019      0.517      0.503
text split_part                         132.5      1.155      0.988      0.953
text lpad/reverse/left                  705.8      1.016      0.718      0.705
multibyte length/substr                 110.2      1.019      0.535      0.522
multibyte LIKE                           41.2      1.077      0.737      0.731
multibyte upper/position                132.5      1.017      0.440      0.415
numeric add/sub                         203.8      1.024      1.008      1.002
numeric mul                             135.5      1.015      0.973      1.024
numeric div                             179.4      1.014      0.911      0.890
numeric round                           144.3      1.004      0.983      0.977
numeric sum/avg                          94.4      1.004      0.957      0.854
numeric max                             125.9      1.046      1.121      0.791
numeric compare filter                  101.3      1.052      0.930      0.780
numeric to text                         124.2      1.019      1.015      0.959
text to numeric                         220.8      1.028      0.896      0.875
numeric large values                    176.1      1.014      1.002      0.959
numeric mixed int                       244.1      1.006      0.956      0.964
script: 12k short selects               426.1      0.999      0.990      0.990
script: catalog queries and DDL         433.2      1.006      1.009      0.993
geometric mean (timed workloads)                  1.0145     0.8276     0.8014
```

Differences between b1 and b2 that looked like regressions were measured
again, b1 against b2 directly, 8 rounds: `copy in` 1.000, `case/coalesce expr`
0.994, `copy out narrow ints` 0.977 are noise. `numeric mul` is 1.028: the
numeric change made multiplication about 3% slower while making `numeric max`
26% faster. Not fixed.

Still at or above 1.0 against C in b2: `vacuum analyze` 1.03, `array ops`
1.03, `create index int` 1.02, `numeric mul` 1.02, `checkpoint` 1.01,
`numeric add/sub` 1.00, `text regex` 1.00.

## What was changed

Each change was made by one sub-agent in its own worktree and measured there
by instructions retired in a single-user backend (`single.sh`), which does not
depend on machine load. Those figures, against C 19.0:

| Commit | Change | Instructions retired, b/a |
|---|---|---|
| b912da8287 | Strings: count characters by ASCII runs, LIKE skips ahead, short-needle search, one-pass upper/lower, inline `texteq`, one-entry collation cache | upper/concat/length 0.45, LIKE 0.76, length 0.59, ILIKE 0.61, substr 0.56 |
| cee3ab8407 | COPY: scan for escapes a word at a time, direct output functions, cheaper date/time output | out 0.64, out csv 0.61, in 0.80, in csv 0.81, text-heavy 0.44 to 0.54 |
| f508462ba7 | Expression interpreter: one tail-called function per step, as C's computed goto, and 78 fused step sequences | distinct 1.00 (was 1.085), case 1.03 (was 1.11), seqscan 0.98, plpgsql 0.92 |
| 7d521961ea | Sort: built-in comparators called directly, specialised sort instances, prefetch | sort ints 0.89, window 0.94, sort text 0.97 |
| 434a81fe46 | Numeric: arguments and small results in stack buffers | arithmetic 0.92, filter 0.93, aggregate 0.97 |
| f9577c0700 | Sequential scan: inline `ResetExprContext` test, next-tuple-on-page fast path | count(*) 0.93, filter 0.94 |
| e91e53e791 | B-tree: built-in integer comparisons without fmgr | nested loop probes 0.94, count join 0.91 |
| 59465e9041 | JSON: one-copy escaping, in-place separators, one load per lexer chunk | jsonb to text 0.85, out and parse 0.93 |

The numeric and JSON agents each missed the bar they were given (0.80 and
0.85 on their main workload).

## Checks

`port/tools/gate.sh` passed on 59465e9041: regression replay identical,
behavior suite 157 of 157, upstream tests 378 OK and 0 failed.

One comparison was removed to get there: the expression interpreter change
uses less stack per level, so `infinite_recurse()` recurses deeper before the
stack depth error and its context has more lines. The stack depth exemption in
`compat/EXEMPTIONS.md` covers this; `compat/regress.volatile` now masks that
line. See `port/DECISIONS.md`, entry 16.

Three failures during earlier gate runs did not repeat and were load on the
machine: `subscription/037_except` (no shared memory left), and the behavior
test `psql/copy` (`\copy ... to program 'exit 4'`, a race in the client).

## Open

- **Linux and x86-64 are unbuilt.** The new SSE2 paths have never been
  compiled, and the interpreter depends on LLVM turning its step calls into
  jumps. `EEO_CHECK_STACK` asserts that in cassert builds, on this machine
  only. Run `port/docker/test.sh` before this goes anywhere.
- **`cargo clippy --workspace` fails on a non-cassert build** in three files
  this work did not touch (`access/common/tupdesc.rs:27`,
  `replication/logical/logical.rs:2352`, `tcop/postgres.rs:890`). The gate's
  clippy, on the cassert build, is clean.
- **Thin LTO** is on the branch `perf-lto-candidate` (2d8300a16c), not
  merged. Measured on the 38 original workloads against b0: instructions
  0.98, cycles 0.96 to 0.98. `codegen-units = 1` adds nothing on top; fat LTO
  is no better and makes an incremental build 6 times slower. The agent found
  the hazard behind the "no LTO" rule: fat LTO merged `btoid8fastcmp` into
  `ssup_datum_unsigned_cmp`, which breaks code that compares function
  addresses. Its fix gives each compared function its own linker section and
  adds `port/tools/fn-address-check.py`. Before merging: give the section
  attribute to the functions the sort change compares, check that the
  interpreter's step functions keep distinct addresses and stay jumps, and
  run the gate.
- **Profile-guided optimisation** measured 0.84 instructions and 0.82 cycles
  against b0, trained and measured on the same workloads, so that is an upper
  bound. It needs `llvm-profdata` from LLVM 23, the profiler runtime and a
  two-stage build. Not started.

## Not done, from the agents' notes

- Numeric: an integer fast path for small values; a reciprocal in
  `div_var_int`; the 3% lost on multiplication.
- Executor: an inline twin of `ExecStoreBufferHeapTuple`; a fast path for the
  hash join probe.
- Sort: `varstr_abbrev_convert` spends 12% of a text sort on hashing for its
  cardinality estimate; fetch the tiebreak column at a fixed offset.
- B-tree: prefetch in `_bt_binsrch`; a fast path in
  `index_deform_tuple_internal`.
- JSON: `JsonbIteratorNext` allocates a child iterator per container.
- Strings: the `PG_GETARG_TEXT_PP` check inline.
- COPY TO: batching the `fwrite` calls would change what a reader of the file
  sees mid-copy, so it was left alone.
- `sqlbench.py` has no workload for top-N sort or for wide rows.
