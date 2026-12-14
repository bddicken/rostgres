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
