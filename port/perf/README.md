# Performance work

The port is finished and runs at the speed of C Postgres 19.0. This
directory holds the tools for making it faster than that, and the record of
what was tried (`RESULTS.md`).

The rule of the port still holds: a client, a data directory or a replica
must not be able to tell this server from 19.0. An optimisation changes how
long an answer takes, never the answer: not the rows, not their order where
19.0's order is deterministic, not an error message, not `EXPLAIN` output,
not a byte on disk or in the WAL.

## Builds

Speed is compared on builds **without cassert** (cassert builds carry
Rust's overflow and pointer checks, which C's `Assert` has no equivalent
of). Two installs are needed, configured identically:

```sh
# A: pristine 19.0 (the oracle's source), without cassert
port/tools/pg-configure.sh .oracle/src <dir>/a-build <dir>/a-install -Dcassert=false -Dinjection_points=false
ninja -C <dir>/a-build install
# B: this tree, without cassert
port/tools/pg-configure.sh . <dir>/b-build <dir>/b-install -Dcassert=false -Dinjection_points=false
ninja -C <dir>/b-build install
export PERF_A=<dir>/a-install PERF_B=<dir>/b-install
```

## Tools

| Tool | What it measures |
|---|---|
| `sqlbench.py` | 64 single statements and 2 scripts of short statements on both servers, in turn, alternating; medians of server-side time and B relative to A. About 3 minutes. `--only REGEX` selects workloads. |
| `pgbench.sh` | pgbench select-only and TPC-B-like, scale 20, 4 clients, on both servers in turn. |
| `profile.py` | samples the backend while it runs one sqlbench workload in a loop (macOS `sample`); prints the functions with the most self time. |
| `single.sh` | runs SQL in a single-user backend under `/usr/bin/time -l`: instructions retired, cycles, peak memory. Use it while the machine is busy, when wall-clock times are noise. |
| `isweep.py` | `single.sh` for every workload of `sqlbench.py` on several installs: a table of instructions retired relative to the first. The comparison to run between changes while other jobs are compiling. |
| `compat/run-behavior.sh --jobs 1 --sides-in-turn --timings FILE` | the behavior suite, timed per test and server (`compat/behavior/README.md`, "Timing"). About 7 minutes. |
| `report.py` | tables from the result files: `report.py sqlbench LABEL=FILE...` puts runs side by side, `report.py behavior FILE...` sums the behavior suite's timings per directory of tests. |

Run the comparisons on an otherwise idle machine. A difference under about
2% in one workload is within the noise of a single run.
