# Rostgres: porting PostgreSQL 19 to Rust

Status: plan agreed 2026-11-30. Milestone 0 is under way; see section 7 for what is done.

## 1. Decisions

| Decision | Choice | Notes |
|---|---|---|
| Approach | Port in place | Fork Postgres, link Rust into its build, replace C one file at a time until none is left. Every commit is a working Postgres. |
| Baseline | `REL_19_0` (commit `5c839a2a`, stamped 2026-11-16) | Minor releases (19.1, ...) are merged as they ship; see section 9. |
| Compatibility that must hold forever | Client-visible behaviour, on-disk format, WAL | Wire protocol, SQL results, catalogs, error codes and text; can open a Postgres 19 data directory; can replicate physically with real Postgres in both directions. |
| Compatibility that may be dropped later | C extension ABI | It stays alive through the whole port anyway, because upstream's own test modules and contrib are C extensions. It may be broken only in the cleanup phase (section 6, phase F). |
| Defaults I picked (say so if you disagree) | Backend and PL/pgSQL first; `psql`, `libpq`, `pg_dump` and friends stay C until the backend is done | They double as unmodified test clients, which keeps the number of moving parts down. |
| | macOS (dev) and Linux (via Docker, later CI) | Linux is required, not optional: the `io_uring` I/O path only exists there. Windows is deferred. |
| | Build without LLVM JIT for now | JIT inlines LLVM bitcode compiled from the backend's C. It needs its own design once that C is Rust. |
| | External C libraries stay (ICU, OpenSSL, zlib, lz4, zstd, libxml2) | "No C" means none of Postgres's own code. |

## 2. What we are porting

Measured from the 19.0 tree.

| Area | Lines (.c/.h/.y/.l) |
|---|---|
| `src/backend` | 1,186,303 in 899 `.c` files |
| `src/include` | 167,778 |
| `src/bin` (psql, pg_dump, initdb, ...) | 141,036 |
| `src/interfaces` (libpq, ecpg) | 78,231 |
| `src/pl` | 54,572 |
| `src/common` + `src/port` | 39,494 |
| `contrib` | 120,538 |

Backend by subsystem: `utils` 299K (of which `utils/adt`, the built-in types and functions, is 202K), `access` 166K, `commands` 114K, `optimizer` 99K, `executor` 80K, `storage` 67K, `parser` 61K, `snowball` 59K (generated), `replication` 50K, `catalog` 47K, everything else under 20K each.

Backend file sizes: 372 files under 500 lines, 362 between 500 and 2,000, 126 between 2,000 and 5,000, 39 over 5,000. The largest are `tablecmds.c` (23.4K), `ruleutils.c` (13.9K) and `numeric.c` (12.2K).

Other numbers that drive the design:

- 11,010 `ereport`/`elog` call sites and 60 `PG_TRY` blocks in the backend.
- 1,075 `static inline` functions and about 1,540 function-like macros in headers. Bindgen does not translate these.
- `gram.y` is 20,077 lines with 743 rules.
- Catalog data: 3,415 functions, 805 operators, 163 aggregates, 269 SQLSTATE codes.
- Upstream tests: 245 regression SQL files (303K lines of expected output), 141 isolation specs, 301 TAP scripts (58 recovery, 39 logical replication), 215 contrib SQL files, 62 test modules.

## 3. How a port in place works

The C symbol table is the seam. A ported function keeps its exact C name and signature and is exported from Rust with `#[no_mangle] extern "C"`. The `.c` file is removed from the build in the same commit. Callers, whether still C or already Rust, do not change. This means files can be ported in any order, and a large file can be ported a group of functions at a time.

### Repository layout

The repository is a real fork of `postgres/postgres` with full history, so upstream fixes can be merged.

```
Cargo.toml                    workspace root
src/backend/utils/adt/int8.rs Rust sits next to the C it replaces
src/backend/<subsystem>/Cargo.toml   one crate per backend subsystem
src/pg_sys/                   bindgen output plus hand-ported macros and inlines
port/RULES.md                 translation rules (section 4)
port/ledger.tsv               one line per C file: status, coverage, owner, reviewer
port/BASELINE.md              what pristine Postgres does on our configurations
port/tools/                   configure, test, coverage and ledger scripts
compat/                       the new compatibility suite (section 5)
.oracle/                      pristine 19.0 checkout and builds (not in git)
```

Subsystem crates do not depend on each other at the Rust level during the port. They all depend on `pg_sys` and call each other through `extern "C"` declarations, exactly as the C does. This sidesteps the backend's cyclic dependencies. All crates are linked into one static library that Meson links into the `postgres` binary.

### Things kept deliberately C-shaped until the end

- **Process model.** One process per connection, shared memory, signals, `fork` without `exec`. No threads in the backend.
- **Memory.** `palloc` and memory contexts. Backend Rust does not use `Box`, `Vec` or `String`.
- **Errors.** `ereport(ERROR)` is a `longjmp`. Jumping over Rust frames is only defined when those frames have no destructors to run. So the rule is: no type with `Drop` may be live across a call that can raise. Using context-allocated memory everywhere is what makes this hold, and a lint enforces it.
- **Struct layout.** Shared memory, disk pages and WAL records are read by both languages during the port, so every such struct is `#[repr(C)]` and layout-checked against the C definition at build time.

## 4. Translation rules

`port/RULES.md` is the binding reference for every porting session. Version 1 was written during milestone 0 from the first four ports. The table below is the part of it that was known up front: places where idiomatic Rust silently produces different observable behaviour.

| Topic | Rule |
|---|---|
| Sorting | Port `sort_template.h` and `qsort` exactly. Never use `slice::sort`. The order of equal elements is visible in query output. |
| Hashing | Bit-identical ports of every hash function. Hash indexes and hash partitioning put the values on disk. |
| Number formatting | Port `src/port/snprintf.c` and the shortest-float code in `src/common`. Never use `format!` for anything a client can see. |
| Text | Server text is bytes in the server encoding, not UTF-8. No `str` or `String` for user data. |
| Integer arithmetic | State the intended semantics at each site: `wrapping_*` where C relies on unsigned wraparound, `checked_*` where C uses `pg_add_s32_overflow` and friends. No implicit reliance on Rust's overflow checks. |
| Panics | A panic is a crash-restart of the whole cluster. No `unwrap`, no unchecked indexing on untrusted lengths; use an assertion macro that maps to Postgres's `Assert`. |
| Randomness, time zones, regex | Port `pg_prng`, `src/timezone` and `src/backend/regex` exactly. No substitute crates; their semantics differ. |
| Padding bytes | Zero structures the same way the C does before they reach a page or a WAL record. Padding is covered by checksums and by our byte comparisons. |
| Names and messages | Function names, message text, SQLSTATE, detail, hint and context are preserved exactly. Comments are carried over. |
| Header macros and inlines | Each one gets a Rust twin in `pg_sys`, tested against the C original through a generated wrapper. |

## 5. Test strategy

Two terms: the **oracle** is a pristine Postgres 19.0 built from the pinned tag. The **subject** is our tree. Almost every new test is differential: send the same input to both and compare. Test cases are inputs only; there are no golden files to maintain, so generated corpora can be very large.

The suite is proven before it is trusted: the oracle compared with itself, and with a build of this tree, must show zero differences.

**Deferred (decided 2026-11-30):** measuring the suite's strength by injecting deliberate bugs into the C. A first trial showed each injected bug costs a rebuild plus a full regression replay, which is too slow to be routine. The tool is kept (`port/tools/mutate.py`) and stronger testing will be added later. Until then the safeguards are the upstream suites, the wire-level replay, the coverage numbers in the ledger, and independent review of each port.

### Layers

| Layer | What it is | When it runs |
|---|---|---|
| Upstream suites, unmodified | Regression, isolation, TAP, contrib, PL and test-module suites through `meson test`. A hard gate. | Every commit |
| Differential replay | `compat/` puts a recording proxy between any client and each server and compares every protocol message. First workload: upstream's regression suite, run serially (`compat/run-regress.sh`). | Every commit (core), nightly (full) |
| Behavior suite | Scenario tests written for this project (`compat/behavior/`): long sequences of reads, writes, schema changes, several sessions and restarts on loaded data, sent by a client of our own to a fresh cluster per test and server. Compared per statement, then the state left behind (row placement, catalogs, `pg_dump`). `compat/run-behavior.sh`. | Every commit |
| Protocol | Raw wire-protocol scripts, byte-compared. | Every commit |
| Storage and WAL | Cross-binary and byte-level checks. | Every commit once storage work starts, nightly before |
| Function-level | The C and Rust versions of one function linked into the same harness and fuzzed against each other. | Per ported file |
| Stress builds | ASan, UBSan, `cassert`, `debug_discard_caches`, `wal_consistency_checking=all`, forced parallel query. | Nightly |
| Performance | pgbench plus micro-benchmarks for hot paths, with a tolerance gate. | Per ported file on hot paths, nightly overall |

### What the differential runner compares

Everything the server sends, at the protocol level: result rows, column metadata (names, table and type OIDs, typmods, formats), command tags, every field of every error, warning and notice including cursor position and routine name, parameter status changes, COPY data. `EXPLAIN` output including costs comes along for free and is a cheap, very sensitive check on the planner.

Because it works by recording the wire, the client can be anything: `psql` running upstream's tests today, our own generated workloads and real drivers' test suites later. Still to add: a native client for binary-format results and the extended protocol at scale, and comparison of `pg_dump` output and catalog contents after each script.

Allowed differences live in one file, `compat/EXEMPTIONS.md`: the source file and line fields of error reports. Anything not listed there is a bug. Values that differ between two runs of the same server (timestamps, statistics counters) are found by running the oracle against itself and are listed in `compat/regress.volatile`.

### Where the test inputs come from

1. **Upstream regression SQL**, replayed through the runner. It checks far more than the `.out` files do.
2. **Catalog-driven generation.** Every one of the 3,415 functions and 805 operators against boundary values for its argument types (NULL, min, max, NaN, infinities, empty, very large, multibyte, invalid encoding). Every cast in `pg_cast`. Every type's text and binary I/O round trip. Every aggregate under every window frame mode.
3. **Documentation walk.** The SGML docs chapter by chapter: each documented statement form, option, setting, catalog column and error condition gets cases.
4. **Grammar coverage.** Each of the 743 grammar rules reached at least once, plus syntax errors, comparing the reported position.
5. **Error coverage.** Each of the 269 SQLSTATE codes raised at least once. Each `ereport` site in a file reached before that file is ported, where reachable.
6. **Random query generation**, SQLsmith-style, run differentially so any divergence counts, not just crashes.
7. **Concurrency.** New isolation specs, with injection points to force specific interleavings.

### Storage and WAL checks (the on-disk requirement)

- Oracle writes a data directory, subject opens it, and the reverse.
- WAL written by one is replayed by the other.
- Streaming physical replication oracle to subject and subject to oracle.
- Base backups and `pg_upgrade` across the two.
- For a serial, deterministic workload: page images and WAL records compared byte for byte, masking only timestamps and the like (Postgres already has per-resource-manager masking routines for this).
- Crash recovery: kill the subject at random points and at injection points mid-workload, recover, verify.

### Coverage gate

Before a C file is ported we look up its line and branch coverage under the upstream suites (`port/ledger.tsv`). Baseline: the suites execute 87.7% of lines and take 58.6% of branch outcomes in the server's C, and 200 of 1,026 files are below 80% line coverage. Filling the gaps with new tests written against the C is part of the stronger testing that is deferred; for now a low-coverage file gets a more careful review and a note in the ledger.

## 6. Phases

Order is by risk and by how strong the oracle is for that area: start where a wrong answer is easy to detect and cheap, finish with durability and concurrency once the rules and tests are mature.

| Phase | Scope | Done when |
|---|---|---|
| 0. Foundation | Fork, toolchain, oracle build, Cargo-in-Meson, `pg_sys`, differential runner, coverage baseline, ledger, first file ported end to end. | Section 7. |
| A. Leaves | `src/port`, `src/common`, `backend/lib`, encodings, `regex`, `tsearch`, then `utils/adt` (202K lines, mostly self-contained SQL-callable functions). Snowball is regenerated, not ported; its compiler emits Rust. | Those directories contain no hand-written C. |
| B. Query front half | `nodes` (teach the generator to emit Rust), `parser` analysis, `rewrite`, `catalog`, `utils/cache`, memory contexts, GUCs, error reporting internals. | Same. |
| C. Planning and execution | `optimizer`, `executor`, `statistics`, `partitioning`, PL/pgSQL. | Same, with the performance gate holding on the expression interpreter. |
| D. Commands and process layer | `commands`, `tcop`, backend `libpq`, `postmaster`, `bootstrap`. | Same. |
| E. Storage and durability | `storage`, `access` (heap, btree, GIN, GiST, SP-GiST, BRIN, hash), `access/transam` (WAL, recovery), `replication`, `backup`. | Same, with the full cross-binary matrix green. |
| F. Zero C, then cleanup | Grammar and scanner to a Rust parser generator; remaining code generators emit Rust; `main` in Rust; bindgen removed. Then one switch from `longjmp` to Rust unwinding, after which `Drop` types are allowed and the code can be made safe and idiomatic. Unsafe count per crate is tracked and must trend down. | No C in the backend; compatibility suite unchanged and green. |
| G. Everything else | `libpq` (must keep its public C ABI for drivers), `psql`, `pg_dump`, `initdb` and other tools, contrib, other PLs, JIT. Can overlap with C through F. | Per component. |

Improvements beyond Postgres come after F. Before then, every behavioural difference is a bug by definition, which is what keeps the port verifiable.

## 7. Milestone 0: status

| Step | Status |
|---|---|
| 1. Fork of `postgres/postgres` at `REL_19_0`, with upstream history | Done |
| 2. Toolchain: `meson`, `ninja`, `bindgen`, Perl `IPC::Run`; Linux image in `port/docker` | Done |
| 3. Oracle built; upstream suites run and recorded in `port/BASELINE.md` | Done on macOS (376 pass, 20 skip). Done on Linux with six failures that pristine Postgres has too in that container. |
| 4. Cargo workspace; Rust static library linked into `postgres` by Meson | Done, macOS and Linux |
| 5. `pg_sys`: bindings with layout checks, header twins, compile-time format and signature checks | Done for the headers the first ports need; grows with each port |
| 6. First ports and `port/RULES.md` v1 | Done: `lib/ilist`, `lib/pairingheap`, `utils/adt/bool`, `utils/adt/quote`; independently reviewed, no behavioural differences found |
| 7. Differential runner; regression suite replayed | Done: identical across 309,177 protocol messages (`compat/run-regress.sh`) |
| 8. Coverage baseline and ledger | Done: `port/coverage.tsv`, `port/ledger.tsv` |
| 9. Bug-injection round | Deferred (section 5). Seven injected bugs were tried before stopping: six caught, one not. |

Left over from milestone 0:

- The Linux container cannot run the io_uring tests, a shared-memory test and two ecpg tests (`port/BASELINE.md`).

## 8. The work queue

`port/queue.tsv` puts every C file of the server in porting order, in 454 segments of at most five files or about 2,500 lines: 898 files and 1.14 million lines, of which 122 files are large enough to be a segment of their own and get split into groups of functions. Phases A to G are the phases of section 6. `port/PROCESS.md` describes how one segment is worked: parallel porter sub-agents, an independent reviewer per port, then one integration step that runs every test before anything is committed.

Standing instruction (2026-11-30): work down the queue one segment at a time, testing in between, and keep going until it is empty.

Not in the queue yet: the Windows-only and otherwise unbuilt files (73), the generated Snowball stemmers (55, to be regenerated as Rust), the grammar and scanner, and everything outside the server (client programs, libpq, contrib, other procedural languages).

## 9. The loop for each file

1. Claim the file (or a group of functions from a large file) in the ledger.
2. Check coverage; write missing tests against the C first.
3. Port: same names, same order, comments kept, rules followed.
4. Delete the C from the build. Build. Run the fast tier.
5. Fuzz the Rust against the oracle's C version of the same functions.
6. Independent review by a second agent that sees only the C and the Rust, not the porter's reasoning.
7. Run the full tier and, for hot paths, the performance gate.
8. One commit per segment (a few files, or one function group of a large file), which is the unit the gate tests, so `git bisect` stays useful. Update the ledger.

Sessions work in parallel in separate worktrees, one directory per session so they never touch the same files, and merge through a queue that requires the full tier.

## 10. Tracking upstream

Each 19.x minor release is merged. For a C file that is already ported, the merge conflict is the signal: that upstream patch becomes a porting task against the Rust file. The oracle is bumped to the same release in the same change. Whether to follow Postgres 20 is a decision for later.

## 11. Risks

| Risk | Mitigation |
|---|---|
| `longjmp` across Rust frames | The no-`Drop` rule and lint; single planned switch to unwinding in phase F. |
| 2,600 header macros and inlines without bindings | Twins in `pg_sys`, each tested against the C through generated wrappers. Largest single cost in phase 0 and A. |
| Silent bit-level divergence (sort order, hashes, float text, padding) | Section 4 rules; byte-level page and WAL comparison. |
| Performance of the expression interpreter (C uses computed goto), tuple deforming, buffer manager, lock fast paths | Per-file performance gate; design the interpreter port separately before starting phase C. |
| Grammar port changing error positions or conflict resolution | Left to phase F; the grammar-coverage corpus is built long before. Candidate: a yacc-compatible Rust generator, to be evaluated then. |
| Scale: about 900 backend files | Mechanical gates rather than trust; independent review; ledger. |
| Tests that pass because they do not look closely, not because a port is right (58.6% branch coverage) | Independent review of every port now; bug injection and gap-filling tests when stronger testing is taken up. |
| Build time and disk (154 GB free here; each worktree has a C build and a Rust target directory) | Per-subsystem crates, shared compile cache, cap on concurrent worktrees. |
| Testing only on macOS and missing Linux-only code paths | Linux runs are part of the full tier from milestone 0. |

## 12. Open questions

- CI: where the Linux full and nightly tiers run once a laptop is not enough.
- `src/pg_sys/libc.rs` declares `struct timespec`, `clockid_t` and `CLOCK_REALTIME` by hand (for `uuid.c`). They are correct on the supported 64-bit platforms, but the rule is to take platform-specific system types from bindgen through `system_headers.h`; move them.
- x86-64. Everything so far has been built and tested on arm64 (macOS and the Linux container). Most Postgres installations run on x86-64, where the C compiler takes different `#if` branches and undefined conversions behave differently. It needs its own baseline and test runs.
- Whether the repository will be public, and under what name the binaries ship. The PostgreSQL License and copyright notice stay either way.
- Tolerance for the performance gate (my starting proposal: within 5% of C on pgbench and on each hot-path micro-benchmark).
