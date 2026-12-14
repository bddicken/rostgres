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
| `sqlbench.py` | 77 single statements and 2 scripts of short statements on both servers, in turn, alternating; medians of server-side time and B relative to A. About 3 minutes. `--only REGEX` selects workloads. `--in-turn` has only one server exist at any time (a whole pass on one, then on the other), which is how `suite.sh` runs it. |
| `pgbench.sh` | pgbench select-only and TPC-B-like, scale 20, 4 clients, on both servers in turn. |
| `profile.py` | samples the backend while it runs one sqlbench workload in a loop (macOS `sample`); prints the functions with the most self time. |
| `single.sh` | runs SQL in a single-user backend under `/usr/bin/time -l`: instructions retired, cycles, peak memory. Use it while the machine is busy, when wall-clock times are noise. |
| `isweep.py` | `single.sh` for every workload of `sqlbench.py` on several installs: a table of instructions retired relative to the first. The comparison to run between changes while other jobs are compiling. |
| `compat/run-behavior.sh --jobs 1 --sides-in-turn --timings FILE` | the behavior suite, timed per test and server (`compat/behavior/README.md`, "Timing"). About 7 minutes. |
| `report.py` | tables from the result files: `report.py sqlbench LABEL=FILE...` puts runs side by side, `report.py behavior FILE...` sums the behavior suite's timings per directory of tests. |
| `oltp.sh` | instructions retired by one backend on a fixed script of short statements: pgbench's select-only and TPC-B statements, prepared or simple protocol, and `sqlbench.py`'s two scripts. The measure for the OLTP path (below). |
| `tpch.py` | TPC-H: the 22 queries on a database larger than `shared_buffers`, on both servers in turn; median per query, B relative to A, and whether both returned the same rows. `tpch.py icount` gives instructions retired per query instead, for when the machine is busy. See "TPC-H" below. |
| `tpcc.py` | TPC-C: the five transactions in their standard mix, 30 warehouses (3.1 GB), driven by pgbench with 4 clients, on both servers in turn; transactions per second and B relative to A, with the specification's consistency conditions checked after every run. See "TPC-C" below. |
| `races.py` | draws the animated pictures of the top-level README from one label's result files: one SVG per benchmark in `races/`, a ball for each server. Run it again after a new measurement, and update the README's table to match. |
| `suite.sh` | `sqlbench.py`, `pgbench.sh`, `tpch.py` and `tpcc.py` one after the other on an idle machine, one server at a time, results into `results/`. About 25 minutes. |

Run the comparisons on an otherwise idle machine. A difference under about
2% in one workload is within the noise of a single run.

## x86-64

The performance work was written on arm64. Two tools check the parts of it
that depend on the CPU, for x86-64 as well as arm64:

- `x86-check.sh` builds and runs `x86-check/`, a host-side test of the
  byte-scanning routines: the ASCII-run and byte searches of
  `pg_wchar/byte_runs.rs`, COPY's `copy/scan.rs`, JSON's
  `json/escape_scan.rs` and `jsonapi/string_scan.rs`, and the Vector8 twins
  of `port/simd.rs` that they use. The test compiles these files where they
  are in the server tree, so it cannot go stale. It compares each routine,
  and the vector path and the word-at-a-time fallback separately, with a
  byte-by-byte reference, on every length from 0 to 130 and alignment
  from 0 to 15, with every byte value at every position. It also runs
  inputs that end or start next to an inaccessible page, so that an
  over-read crashes, and 3 million random inputs from a fixed seed. The
  script runs the test on the host (NEON on arm64), then as x86-64 (SSE2).
  That uses Rosetta 2 on macOS, or else a static Linux binary in Docker
  through binfmt emulation (colima: about 7 minutes). `X86_CHECK_EXTRA`
  adds other targets, e.g. `i686-unknown-linux-musl`, which runs the
  portable no-SIMD branches with a 32-bit usize. The toolchain needs the
  x86-64 standard library (`rustup target add x86_64-unknown-linux-musl`;
  Homebrew's rustc does not have it). The script's header says more.
- `x86-check/tailcalls.py` reads the compiled expression interpreter (an
  `.rlib` of `be_executor`, built for any target with the release or
  cassert profile) and fails if a step function calls another step, or
  makes a call in tail position, instead of jumping (`execExprInterp.rs`,
  the notes above `ExprInterpContext`). Building `be_executor` for x86-64
  on an arm64 Mac needs a `PG_BUILD_DIR` configured for x86-64. For macOS,
  a meson cross file with `c = ['clang', '-arch', 'x86_64']` and the
  Homebrew-only dependencies (ICU, OpenSSL, lz4, zstd, readline, libxml)
  disabled is enough, after `ninja` of the generated headers that
  `src/backend/meson.build` lists in `rostgres_rust_depends`. For Linux,
  the cross file also needs `--target=x86_64-linux-gnu --sysroot=...`, a
  Debian amd64 sysroot (libc6, libc6-dev, linux-libc-dev, libgcc-14-dev),
  `--ld-path` pointing at the toolchain's `gcc-ld/ld.lld`, and
  `BINDGEN_EXTRA_CLANG_ARGS=--sysroot=...` for cargo.

## Link-time optimisation

The Rust of a build without cassert is built with thin LTO (`Cargo.toml`,
Meson option `rostgres_lto`, `auto` by default: on without cassert, off with
it; `-Drostgres_lto=enabled` turns it on for a cassert build too). Measured
on arm64 macOS against the same tree without LTO, with `single.sh` on 16
sqlbench workloads: 0.98 of the instructions and 0.96 of the cycles
(geometric means; 0.99 and 0.98 leaving out the two sorts, which gain most
because LTO inlines the comparators that a section of their own keeps out of
line otherwise); pgbench select-only 1.02, TPC-B-like within its noise. A
clean build of the Rust takes 98 s instead of 76 s, an incremental build
after touching one backend file 51 to 58 s instead of 24 s (at `-j 3`, the
post-link check included in both), which is why a cassert build goes
without by default. LTO lets LLVM merge functions with identical bodies
across crates, which breaks code that compares function addresses;
`port/tools/fn-address-check.py`, run by every build, reads postgres's
machine code and fails the build unless each compared function the Rust
defines is in a section of its own, and unless the expression interpreter's
step functions keep distinct addresses and end in jumps (`port/RULES.md`,
section 3). It adds about 15 s to each link of postgres.

## Profile-guided optimisation

An optional build mode; nothing else builds this way, and without it the
build is what it was (the Meson option `rostgres_pgo` is `off` by default,
and `gate.sh`, `docker/test.sh` and `pg-configure.sh` never set it).

```sh
port/tools/pgo-build.sh . <build dir> <install prefix> [meson options]
```

builds the tree without cassert with the Rust instrumented
(`-Drostgres_pgo=generate`), installs it, runs the training workload
`port/perf/pgo-train.sh` against throwaway clusters, merges the counts
with `llvm-profdata`, and rebuilds and installs over it with the profile
and thin LTO (`-Drostgres_pgo=use -Drostgres_pgo_profile=<file>`). Only
the Rust is instrumented and optimized with the profile, the backend's
library and every module built from Rust; the C of the tree is built as
always. `PGO_PROFILE=<merged .profdata>` skips the first two stages.

What it needs: an `llvm-profdata` of rustc's LLVM (the script looks for
`LLVM_PROFDATA`, rustup's `llvm-tools` in the sysroot, Homebrew's
`llvm@<major>` and `llvm`, Debian's `llvm-<major>`, and checks the major
version; on this machine Homebrew's `llvm@23` for rustc's LLVM 23.1.5),
and rustc's `profiler_builtins`, which rustup's and Homebrew's rustc have.

How it works:

- `port/tools/cargo-build.sh --rustflags` adds `-Cprofile-generate` or
  `-Cprofile-use` to `RUSTFLAGS` and builds with the host as `--target`,
  so that build scripts and proc macros are left alone.
- rustc does not put its profiler runtime into a static library, so in
  `generate` the script adds `profiler_builtins`' C objects (rustc's own,
  so the runtime matches the compiler) to each library it builds. postgres
  loads its library whole; a module's link has `-u __llvm_profile_runtime`.
- A process writes its counts at `exit()`, which `proc_exit()` calls.
  `src/pg_sys/pgo_generate.c`, linked into an instrumented postgres only,
  resets the counts in each forked child (`pthread_atfork`), which would
  otherwise add the postmaster's counts again at every backend's exit.
  A process that leaves by `_exit()` (`quickdie()`) writes nothing;
  training stops servers with a fast shutdown. `LLVM_PROFILE_FILE` is
  `<build>/pgo-raw/%8m.profraw`: a pool of 8 files per binary into which
  processes merge their counts under a lock, not a file per process.
- The profile gives branch weights only. In `use`, no function or call
  counts as hot or cold (`-profile-summary-hot-count` out of reach,
  `-profile-summary-cold-count=0`), indirect call promotion is off
  (`-disable-icp`), and the expression interpreter's step functions are
  left out of the profile. Each of these was needed:
  - with hot call sites, the inliner took hot callees into recursive
    functions (`eval_const_expressions_mutator`'s frame went from 160 to
    1136 bytes, `make_op`'s from 144 to 880), and the behavior suite's
    `volume/large_values` failed: a 2000-term `1+1+...+1` and a 10000-deep
    JSON array, which 19.0 evaluates, ran out of stack;
  - with the step functions' counts, the inliner took
    `ExecEvalParamExtern` into `CASE_EEOP_PARAM_EXTERN`, whose dispatch
    became a call, not a jump (`fn-address-check.py` fails the build on
    it);
  - indirect call promotion turns a hot call through a pointer into
    `if p == f { f's body } else { p(..) }`: comparisons with function
    addresses everywhere, and in the interpreter a dispatch that is a call.
    It gained nothing measurable (0.949 of the instructions with it,
    0.938 without, on a build that had hot and cold).
- `fn-address-check.py` runs on both stages. In `use` it is given
  `--all-paths`: an operand counts as a function's address only if it is
  one on every path to the comparison. The profile's register allocation
  left registers holding a function's address on one path and a node
  pointer on another (`ReleaseSysCache` in `get_restriction_variable`),
  which the default reading took for comparisons; on the LTO build without
  a profile both readings find the same 16 functions. The check also knows
  split-off code (`name.cold.1`: none in the Rust of a PGO build; the C has
  198, as without PGO) and checks that a compared function's entry is in
  its own section in postgres itself.

The training workload (`port/perf/pgo-train.sh`) is not sqlbench.py's
statements: the core regression suite twice (as it runs, SQL_ASCII, and
with UTF8 databases), pgbench at scale 10 with 4 clients (TPC-B-like and
select-only, simple and prepared protocol, 30 s each), and the behavior
suite against the instrumented install. About 4 to 5 minutes. The UTF8 pass was
added after a first profile, trained without it, made the multibyte string
workloads of sqlbench up to 28% slower (`multibyte upper/position` 1.283,
`text lower` 1.145): the regression suite's databases are SQL_ASCII.

What it costs: from an empty build directory, at `-j 3`, a plain build
with thin LTO took 96 s; `pgo-build.sh` 427 s: the instrumented build
89 s, the training 263 s (regression suite twice 27 s, pgbench 122 s,
behavior suite 114 s), the optimized build, which rebuilds only the Rust
and relinks, 75 s. The raw profiles are about 28 MB, the merged one 3.5 MB.

Measured on arm64 macOS, against this tree with thin LTO and no profile
(L), with three other agents compiling on the machine:

| | instructions (isweep) | time (sqlbench, 9 rounds) | pgbench select / TPC-B tps |
|---|---|---|---|
| PGO, broad training, held out | 0.967 | 0.935 | 1.032 / 1.022 |
| PGO trained on sqlbench itself (overfit) | 0.934 | | |
| PGO with hot and cold (rejected, too little stack) | 0.905 | (cycles 0.88) | |
| C 19.0, no LTO (`$A`) | 1.292 | | |
| C 19.0 with PGO (same training) and thin LTO | 1.172 | | |

Geometric means over sqlbench's 66 workloads. No workload took more than
2.5% more instructions (`copy out text-heavy` 1.025); in time,
`case/coalesce expr` was 1.08. Against C 19.0 built with PGO and thin LTO
on the same training (clang `-fprofile-generate`/`-fprofile-use`,
`-flto=thin`), the PGO build takes 0.785 of the time on sqlbench and has
the same pgbench throughput (0.984 select, 0.994 TPC-B; pgbench's time is
mostly the client and the kernel). The C build was built with its hot and
cold counts, which is how clang does it; it has the stack problem above
(the deepest `1+1+...` it evaluates at `max_stack_depth = 2MB` is 1336
terms; 19.0 4352).

The deepest of each construct evaluated with `max_stack_depth = 2MB`:

| | 19.0 | L | PGO | PGO with hot/cold | C PGO |
|---|---|---|---|---|---|
| `1+1+...+1` | 4352 | 3520 | 2840 | 1672 | 1336 |
| `((((1))))` | 9984 | 9984 | 9984 | 9984 | 9984 |
| JSON array | 21760 | 13056 | 12992 | 12992 | 25728 |
| jsonb array | 18624 | 13056 | 12992 | 6848 | 6784 |
| nested scalar subselect | 634 | 590 | 576 | 522 | 520 |
| nested CASE | 1992 | 1992 | 1992 | 1832 | 1992 |

What a user gives up with a PGO build: the binary depends on the training
run, so two builds of the same source differ; the gain depends on how
close a workload is to the training mix, and code the training never
reaches is laid out as if its branches were unknown; the expression chain
above fits fewer terms than in L (the stack depth exemption of
`compat/EXEMPTIONS.md`); and the profile goes stale as the source changes
(rerun the script after a change; functions whose code changed lose their
profile and are built as without it). Linux is unbuilt in this mode.

## Measuring the OLTP path

pgbench's tps moves by a few percent between runs, more than the
difference between builds on short statements. `oltp.sh` counts the
instructions the backend retires instead:

```sh
port/perf/oltp.sh <install> <template dir> <script> [runs]
```

The scripts: `select` (30,000 executions of pgbench's select-only statement,
prepared, extended protocol), `tpcb` (6,000 pgbench TPC-B transactions,
prepared), `select-simple` and `tpcb-simple` (the same through the simple
protocol), `short` and `catalog` (`sqlbench.py`'s "12k short selects" and
"catalog queries and DDL"). The template data directory (scale-20 pgbench
tables plus `sqlbench.py`'s tables, autovacuum and fsync off) is made on
first use and only ever copied (an APFS clone on macOS), so every run and
every install starts from the same data; one template made with one install
serves all installs of the same on-disk format.

Two ways of counting, both excluding start-up and shutdown:

- **Server** (the plain script names). `oltpcount.c`, a libpq client, runs
  the script against a server started on a copy of the template, once to
  warm up and then measured, and reads the serving backend's counters from
  outside the process (`proc_pid_rusage` on macOS, `perf_event_open` on
  Linux). The prepared scripts are sent in pipelines of 100 statements, each
  with its own Sync (`OLTP_PIPELINE=0` sends them one at a time, as pgbench
  does). This is the path pgbench takes. The count includes the kernel's
  work for the backend (`send` for every statement, interrupts), so runs
  differ by 1 to 2% upward from a floor that repeats to about 0.1%: compare
  the minimum over several runs (the script prints it; `OLTP_REPEAT`
  measured runs per server start, default 3).
- **Single-user** (`select-single`, `tpcb-single`, ...). The same statements
  in a single-user backend, the prepared ones as `PREPARE`/`EXECUTE`, with
  `icount()` (`icount.c`, an SQL function built against the install's
  `pg_config` and loaded as a temporary function) called before and after
  the measured half. Fewer system calls, so less noise (about 0.1%; take the
  minimum of 5 runs on a busy machine), but no extended protocol, and the
  single-user output (`printf` of every row) is part of the count.

Both are macOS and Linux; on Linux the counters need `perf_event_paranoid`
at 2 or below (user-space counts only then). `OLTP_TOOLS` is where the
helper programs are built (default `/tmp/oltp-tools-$UID`).

## TPC-H

`sqlbench.py` is made of statements that each stress one thing on tables
that fit in memory. `tpch.py` is the opposite kind of measurement: 22
analytical queries, each a mix of scans, joins, aggregation and sorting,
on a database that does not fit in `shared_buffers`, with parallel workers.

```sh
python3 -m venv venv && venv/bin/pip install duckdb     # only "gen" needs it
venv/bin/python port/perf/tpch.py gen --sf 2 --data /scratch/tpch/sf2/csv
port/perf/tpch.py prepare --install $A --data /scratch/tpch/sf2/csv --template /scratch/tpch/sf2/template
port/perf/tpch.py run --a $A --b $B --template /scratch/tpch/sf2/template --out port/perf/results/tpch-LABEL.tsv
port/perf/tpch.py icount --template /scratch/tpch/sf2/template C=$A new=$B
```

`suite.sh` does the first three when run with `PERF_DATA_DIR=/scratch/tpch`
(and `PERF_PYTHON=venv/bin/python` the first time).

- The data comes from DuckDB's port of `dbgen`, and so do the query texts
  in `tpch/` (the specification's validation parameters).
- `prepare` loads the data once, with A, into a template data directory:
  the eight tables, their primary keys, and indexes on `o_custkey`,
  `(l_partkey, l_suppkey)` and `ps_suppkey`. `run` gives each server its
  own copy of that directory, so both have the same pages and the same
  statistics, and therefore the same plans.
- Scale factor 2 is a database of 3257 MB, against `shared_buffers = 1GB`
  (3.2 times), `work_mem = 64MB`, `jit = off`, up to 2 workers per Gather.
  The buffer pool turns over constantly. On a machine with 16 GB that is
  not disk I/O: the pages come from the kernel's page cache through
  `pread`. Real disk I/O needs a database larger than the machine's memory.
- Each server runs every query once untimed, then the rounds alternate
  which server goes first. A whole run at scale factor 2 with 3 rounds
  takes about 4 minutes; `icount` about 30 seconds per install.
- This is not an audited TPC-H result: one query stream, no refresh
  functions, single queries timed.

### Larger than memory

Scale factor 2 is what the suite runs. Scale factor 30 (`tpch.py gen
--sf 30`, `run --shared-buffers 4GB --no-warmup --progress`), a database of
48 GB on this machine's 16 GB of memory, was loaded and run once at
checkpoint 9 and stopped after one pass per server over the first 17
queries: C took 788 s and Rostgres 800 s. The time is the disk's (q09
alone: 494 s and 520 s of random reads at 31,000 a second, the backends
at 11% of a core), so both servers take the same; only q01, which reads
`lineitem` in order, differed (22.0 s and 12.1 s). A whole run of two
rounds would have taken about two hours, for a number that says nothing
about the server's code, so it is not part of the suite.

## TPC-C

`tpcc.py` is the write-heavy counterpart: short transactions that read
and update a few rows each through indexes, by several clients at once.

```sh
port/perf/tpcc.py prepare --install $A --template /scratch/tpch/tpcc30/template
port/perf/tpcc.py run --a $A --b $B --template /scratch/tpch/tpcc30/template --out port/perf/results/tpcc-LABEL.tsv
```

`suite.sh` does both when run with `PERF_DATA_DIR=/scratch/tpch`.

- `prepare` builds the nine tables for 30 warehouses with A, in SQL, as
  the specification's clause 4.3 describes them: 3 million stock rows, 9
  million order lines, 900,000 customers, a database of 3056 MB. It takes
  45 seconds. Every run starts from a copy of that directory, so both
  servers always start from the same pages.
- The client is A's pgbench, one script per transaction type (`-f
  script@weight`: 45 new-order, 43 payment, 4 order-status, 4 delivery, 4
  stock-level), prepared statements, 4 clients. What the specification
  gives to the terminal is done in the scripts with `\set`, `\if` and
  `\gset`: a new-order has 5 to 15 lines, each its own item lookup, stock
  `SELECT ... FOR UPDATE`, stock update and order-line insert; 1% roll
  back on an unknown item; 1% of the lines come from another warehouse;
  15% of the payments are by a customer of another warehouse; 60% of the
  customers are found by last name. Deadlocks are retried.
- The server has its default settings (so `fsync` and synchronous commit
  are on, autovacuum is on) except `shared_buffers = 1GB`, a third of the
  database, and `max_wal_size = 16GB`.
- A run is: start, read the copy's files once into the kernel's cache, 10
  seconds untimed, 60 seconds timed. Three rounds, alternating which
  server goes first; the result is the median. About 9 minutes.
- After every timed run the specification's consistency conditions 1 to 4
  are checked on what it left. At the end each server runs the same 3000
  transactions (one client, a fixed seed) from a fresh copy, and the
  contents of the eight tables they change are compared: they have to be
  identical.
- This is not an audited TPC-C result: there is no keying or think time,
  so the clients send as fast as the server answers and the throughput is
  not bounded by the number of warehouses (an audited run is limited to
  12.86 new-orders a minute per warehouse); each client picks a warehouse
  per transaction instead of being a terminal of one; there are no
  foreign keys.
