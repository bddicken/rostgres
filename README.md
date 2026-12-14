# Rostgres

Rostgres is PostgreSQL 19.0 with the server rewritten in Rust.

## Benchmarks

Rostgres against C PostgreSQL 19.0 on the same machine, 2026-12-14. In each
picture the faster server's ball crosses in one second, and the other one
is slower in proportion.

<p>
<img src="port/perf/races/tpch.svg" width="49%" alt="TPC-H: C PostgreSQL 14.94 s, Rostgres 11.96 s, 1.25x faster">
<img src="port/perf/races/tpcc.svg" width="49%" alt="TPC-C: C PostgreSQL 6,565 tps, Rostgres 7,116 tps, 1.08x faster">
<img src="port/perf/races/pgbench-select.svg" width="49%" alt="pgbench select-only: C PostgreSQL 224,418 tps, Rostgres 237,449 tps, 1.06x faster">
<img src="port/perf/races/pgbench-tpcb.svg" width="49%" alt="pgbench TPC-B: C PostgreSQL 30,214 tps, Rostgres 31,201 tps, 1.03x faster">
<img src="port/perf/races/scenarios.svg" width="49%" alt="159 scenario tests: C PostgreSQL 112.91 s, Rostgres 100.48 s, 1.12x faster">
<img src="port/perf/races/micro.svg" width="49%" alt="79 micro-benchmarks: C PostgreSQL 24.65 s, Rostgres 13.96 s, 1.77x faster">
</p>

Straight after the port, Rostgres ran level with C PostgreSQL. Since then
its hot paths have been optimised, with the same tests guarding behaviour.

| Benchmark | C PostgreSQL 19.0 | Rostgres | Speed-up |
|---|---|---|---|
| TPC-H queries, 3.3 GB, the 22 queries in total | 14.94 s | 11.96 s | 1.25x |
| TPC-H queries, geometric mean of the 22 | | | 1.18x |
| TPC-C-like, 30 warehouses (3.1 GB), transactions per second | 6,565 | 7,116 | 1.08x |
| pgbench select-only, transactions per second | 224,418 | 237,449 | 1.06x |
| pgbench TPC-B, transactions per second | 30,214 | 31,201 | 1.03x |
| The project's 159 scenario tests, time in their statements | 112.9 s | 100.5 s | 1.12x |
| 79 single-statement micro-benchmarks, in total | 24.65 s | 13.96 s | 1.77x |
| 79 single-statement micro-benchmarks, geometric mean | | | 1.66x |

How to read it:

- Both servers were built from source without assertions and measured on
  the same 8-core, 16 GB arm64 Mac, one server at a time, alternating
  which went first. Each figure is a median of several runs, except the
  scenario tests, which ran once.
- The micro-benchmarks were written during the optimisation work and
  cover the areas that were optimised, so they are the least independent
  number here. TPC-H, TPC-C and pgbench are standard workloads.
- Every database fits in the machine's memory, so none of this measures
  disk speed. The TPC runs are not audited results: TPC-C ran without
  think time, TPC-H as a single stream of queries.

What each benchmark does, and how to run it, is in
[`port/perf/README.md`](port/perf/README.md); the history of the
optimisation work, change by change, is in
[`port/perf/CHECKPOINTS.md`](port/perf/CHECKPOINTS.md). The pictures are
drawn from the result files by `port/perf/races.py`, and are also at
<https://ben-chmarks.com/rostgres/>.

## What it is

Rostgres is meant to be indistinguishable from the original: the same SQL, the
same wire protocol, the same on-disk files and the same write-ahead log. A
client, a data directory or a replica should not be able to tell the two
apart. The few known differences (file names and line numbers in error
reports, for example) are listed in [`compat/EXEMPTIONS.md`](compat/EXEMPTIONS.md).

This is an experiment, not a production database, and it is not affiliated
with the PostgreSQL project.

## What is Rust and what is not

- **Rust:** every hand-written C file that is compiled into the `postgres`
  server or into a module it loads, including PL/pgSQL: 906 files, 1.14
  million lines of C.
- **Still C:** the client programs and libraries (`psql`, `libpq`,
  `pg_dump`, `initdb` and the rest), `contrib`, code for platforms not
  built here (Windows, the LLVM JIT), and the external libraries Postgres
  links (ICU, OpenSSL, zlib and others).

## How it was done

The port was done in place. This repository is a fork of Postgres in which
one C file at a time was replaced by a Rust file next to it (`foo.c` became
`foo.rs`). Each Rust function keeps the C function's name and signature, so
the remaining C called it without knowing, and every commit along the way
was a complete, working Postgres.

The translation was done by a team of AI coding agents: one session
directed the work, porter agents translated a few files each by the rules
in [`port/RULES.md`](port/RULES.md), and reviewer agents checked every port
against the C it replaced. The server part took a week (2026-11-30 to
2026-12-07).

Nothing was committed until it passed three sets of tests:

- PostgreSQL's own regression, isolation and TAP test suites;
- a replay of the regression suite against a pristine 19.0 build, compared
  at the level of the wire protocol;
- 159 scenario tests written for this project (153,000 statements), each
  run on both servers and compared statement by statement, then by on-disk
  state, `pg_dump` and reload.

The result is a faithful translation, not idiomatic Rust: it uses raw
pointers, Postgres's memory contexts and Postgres's error handling, as the
C does.

## Building and testing

It builds with Meson, like PostgreSQL, plus a Rust toolchain. It is
developed and tested on arm64 macOS and arm64 Linux.

```sh
port/tools/pg-configure.sh . build "$PWD/build/install"   # once
port/tools/pg-test.sh build         # build, install, all upstream tests
compat/run-behavior.sh              # the scenario tests, against PostgreSQL 19.0
```

The comparison tests need a pristine PostgreSQL 19.0 build next to this
one; [`port/HANDOFF.md`](port/HANDOFF.md) ("Setting up another machine")
says how to set that up.

## More

- [`PLAN.md`](PLAN.md): the strategy and the test layers.
- [`port/RULES.md`](port/RULES.md): how a C file is translated.
- [`port/DECISIONS.md`](port/DECISIONS.md): the decisions taken along the way.
- [`compat/behavior/README.md`](compat/behavior/README.md): the scenario tests.

## License

Rostgres is derived from PostgreSQL and is distributed under the PostgreSQL
License; see [`COPYRIGHT`](COPYRIGHT). PostgreSQL's own documentation is at
<https://www.postgresql.org/docs/19/>.
