# Decisions made for the owner

On 2026-12-06, with 766 of 901 files ported and every remaining file
waiting on a decision of the owner's, the owner wrote:

> Go ahead and do it. The things pending on my decisions, you decide, but
> log the decision so you can report them to me when the rewrite is done

This file is that log. Each entry says what was open, what was chosen,
why, and how to reverse it. The integrator adds an entry BEFORE acting on
a decision of this kind, and reports the whole list to the owner at the
end of the job. `port/INSTRUCTIONS.md` section 8 lists what was open.

Status words: **decided** (acted on or being acted on), **done** (landed;
the commit is named), **left** (decided not to do within this job).

| # | Date | Subject | Choice | Status |
|---|---|---|---|---|
| 1 | 2026-12-06 | The stuck test server | Killed with `kill -9`, once, on the owner's word | done |
| 2 | 2026-12-06 | What "the rewrite is done" means | Every hand-written C file that this build compiles into `postgres` or into a module the server loads is Rust. Reached on 2026-12-06 on arm64 macOS and arm64 Linux: 906 of 906 | done |
| 3 | 2026-12-06 | Backend files that frontend programs also compile | Rust for the server; the C file stays for the frontend programs. All 98 are landed (2026-12-06) | done |
| 4 | 2026-12-06 | Files in the queue that are not part of the server | Stay C: `zic.c`, `fe_memutils.c`, `logging.c`, `restricted_token.c`, `sprompt.c`; the ledger calls them `frontend` and no longer counts them | done |
| 5 | 2026-12-06 | Loadable modules | Built from Rust, one crate per module: 26 modules, each loads into a pristine 19.0 server | done |
| 6 | 2026-12-06 | `elog.c` | Ported like any other file | done |
| 7 | 2026-12-06 | Node-support files and `guc_tables.c` | The generator scripts emit Rust | done |
| 8 | 2026-12-06 | The four pending exemptions | Granted, all four | done |
| 9 | 2026-12-06 | OpenSSL 3.x only | Stays so | left |
| 10 | 2026-12-06 | Bindings without `_GNU_SOURCE` on Linux | Generated with the C's feature-test macros; it closed four Linux-only differences from 19.0 | done |
| 11 | 2026-12-06 | `%llu` in translated messages | Not fixed in this job | left |
| 12 | 2026-12-06 | Side-by-side tests for all of phase E | No pass over the files already landed | left |
| 13 | 2026-12-06 | Files this configuration compiles to nothing; x86-only files | Stay C | left |
| 14 | 2026-12-06 | Seven files that only the Linux build compiles into the server | Ported, built and tested in the Linux container: all seven are landed | done |
| 15 | 2026-12-06 | Running the Linux check with Docker's security profile lifted | Not by default; the `test_aio` suite alone is run that way when a commit touches the I/O code | decided |

## 1. The stuck test server

A 19.0 test server of a porter (PID 54509, port 54850) ignored
`pg_ctl stop` in every mode. The rules forbid `kill -9`. The owner was
asked and said "Go ahead and do it"; it was killed, its shared memory
segment removed with `ipcrm`, its data directory deleted. The rule
stands: this was one process, by name, on the owner's word.

## 2. What "done" means

**Chosen:** the job is finished when every hand-written C file that this
build compiles into the `postgres` binary, or into a loadable module that
the server itself loads (the conversion procedures, `plpgsql`,
`libpqwalreceiver`, `pgoutput`, `pgrepack`, `dict_snowball`), is Rust.

**Not part of it** (and said so in the final report): the client programs
and libraries (`psql`, `libpq`, `pg_dump`, `initdb`, `zic` and the rest),
`contrib`, the other procedural languages; generated C (the grammar and
scanners, the Snowball stemmers, and the rest of the 67 generated files);
JIT. `PLAN.md` puts these in phases F and G.

**Why:** it is what the work queue was drawn up to cover, and what
`PLAN.md` section 1 chose ("Backend and PL/pgSQL first; `psql`, `libpq`,
`pg_dump` and friends stay C until the backend is done").

## 3. Backend files that frontend programs also compile

93 files of the queue: the 22 of `access/rmgrdesc`, `xlogreader.c`,
`xlogstats.c`, `src/timezone/localtime.c`, 42 of `src/common`, 26 of
`src/port`; and two that were never in the queue, `src/common/keywords.c`
and `src/port/qsort_arg.c`.

**Chosen:** the server links the Rust port; the C file stays in the tree,
unchanged, and is compiled only for the frontend programs (which are C).
The Rust ports what the server compiles: the side of each `#ifdef
FRONTEND` that the server takes. `port/shared-c.tsv` lists every such C
file with the checksum it had when it was ported, and the ledger check
fails if a listed file changes: a change to the C (an upstream minor
release) must be made to the Rust too.

**Why not the Rust for the frontend programs too:** it would put Rust
into every client program and into `libpq`, with a second `palloc`, no
`ereport`, and a third variant for the shared library. That is the port
of the client side (phase G), a job of its own with its own tests. **Why
not leave them C:** the server would keep 93 C files for no reason of its
own.

**Cost:** two versions of 95 files until the client programs are ported.
The checksum list is the guard.

**How it was done** (s1; `port/RULES.md` section 13). Meson keeps three
lists of the files the server takes from Rust: `backend_sources_rust` in
`src/backend/meson.build` (files of `src/backend` and `src/timezone`,
whichever list added them), `common_sources_rust` and
`pgport_sources_rust` (each covering the directory's sub-libraries with
flags of their own). The server's build leaves those files out; the
frontend programs' lists are untouched. The same files are compiled once
more as the server would, into libraries nothing links (`postgres_rust_c`,
and the `_srv_c` variants of `libpgcommon` and `libpgport`), and
`port/tools/shared-c-check.py` holds the Rust library against them before
`postgres` is linked, with four checks: every object left out is listed in
`port/shared-c.tsv`; the Rust defines every global symbol the server's C
of a listed file defines; no on-demand C library of the server still
defines a symbol the Rust defines; and the crates that hold only such
ports (`be_common`, `be_pgport`, `be_access_rmgrdesc`) define nothing the
listed files' C does not define on that platform. `port/shared-c.tsv`
holds each listed file with the SHA-256 the C file had when it was
ported, and `ledger.py` fails when they differ. `port/tools/land.py
--shared` does a landing (the Meson list, the `pub mod`, the tsv line). The
ledger counts such a file as `ported`; the five files of decision 4 have
the status `frontend` and are not queued.

**To reverse:** per file, put its name back into the Meson source list
for the server and remove the `pub mod` line; the C file is still there.

## 4. Queue files that are not part of the server

`src/timezone/zic.c` is a program (the time zone compiler).
`src/common/fe_memutils.c`, `logging.c`, `restricted_token.c` and
`sprompt.c` are compiled only into the frontend libraries; the queue
listed them by mistake, and the count "97 files that frontend programs
also compile" in earlier commits included them. **Chosen:** they stay C,
with the client programs they belong to (decision 2). The queue marks
them so.

## 5. Loadable modules

31 files: 22 conversion procedures, the five of `plpgsql`,
`libpqwalreceiver.c`, `pgoutput.c`, `pgrepack.c`, `dict_snowball.c`.

**Chosen:** each module is a Rust static-library crate of its own that
Meson links into the same loadable module, under the same name, with the
same exported symbols (`Pg_magic_func`, the `pg_finfo_` records, the
functions). Generated C that belongs to a module (`pl_gram.c`, the
Snowball stemmers) is still compiled as C into it.

**Why:** the extension ABI stays alive through the port (`PLAN.md`
section 1), so a module made from Rust must look to the server exactly
like one made from C; a crate per module is the smallest thing that does
that.

**To reverse:** per module, restore the C file and its `meson.build`.

**How it was done** (job m1, reviewed; `port/RULES.md` section 12), and
four smaller choices made on the way:

- A module's static library also holds all of `pg_sys` and Rust's
  `core`. It is linked as an ordinary archive with an export list, one
  "this symbol must be defined" argument per export, and dead-stripping,
  so that only what the module's exports reach stays, and only the 19.0
  module's symbols are exported. C modules are not dead-stripped; no
  difference can be seen from outside.
- **On Linux a module built from Rust lists the C library as a
  dependency (`NEEDED libc.so.6`, and a versioned `__cxa_finalize`)
  where the same module built from C lists none.** Accepted: the server
  has loaded the C library already, nothing resolves differently, and
  one C module of 19.0 (`utf8_and_win`) has the same entry. `ldd` and a
  packaging tool can see it; no client can. The alternative (leave the
  Rust runtime pieces undefined and take them from the server) would
  make the modules unloadable by a 19.0 server.
- The panic handler's body moved from the backend library into `pg_sys`
  so that modules and the server share one text.
- `plpgsql` gets a cargo target of its own in its own `meson.build`,
  because its Rust needs `pl_gram.h`, which bison writes after the
  target for the other modules is defined. Upstream's build layout is
  not rearranged for it.
- The gate checks every module built from Rust against its export list
  and against the 19.0 module (`port/tools/module-symbols.sh`).
- **Overflow checks in module crates: off for one commit, then back
  on.** In the assert-enabled build Rust traps arithmetic overflow, and
  the trap calls a function of Rust's runtime. In a module, the macOS
  linker took that function from this tree's `postgres` rather than from
  the module's own copy, and then the module could not be loaded by a
  19.0 server (which the tests rely on, to try each module in both
  servers). Job m2 turned the checks off for its nine conversion crates
  (commit `9e93bfba94`); its reviewer advised doing that everywhere. Not
  adopted: job p1 found that passing the module's library to the macOS
  linker with `-force_load` makes every such reference resolve inside
  the module, and its reviewer confirmed it from the linker's documented
  behaviour. So the checks are on again in every module crate, each
  module carries its own small copy of the runtime pieces it reaches,
  and a module's undefined symbols may exceed the C module's only by
  `write_stderr`, `getpid`, `abort` and `bzero`/`memset`, which a 19.0
  server or the C library provides (RULES section 12, "The Rust runtime
  in a module"). Checked at the merge: all 22 modules built that way
  pass the symbol check, and a pristine 19.0 server loads and runs all
  22.
- `plpgsql`'s header is bound by the module's own build script, and the
  module has its own copies of the error-reporting macros, because in C
  every message of the module carries the module's translation domain.
- Rust's `PG_TRY` shim (`pg_rust_try.c`) is compiled into a module that
  needs it; a 19.0 server has no such function to lend.

## 6. `elog.c`

**Chosen:** ported like any other file. The variadic entry points
(`errmsg` and its siblings) are C-variadic Rust definitions, which the
compiler in use accepts (`port/RULES.md` section 3). Done by one porter
(4,295 lines; the file's functions share one error stack, and a split
would need scaffolding that is thrown away), read by two reviewers, each
taking half; a side-by-side test of the message formatting and of the
log line; the gate is the test of the rest (every error of every test
goes through it).

**Why:** it was held back for a reason that no longer exists, and a
server is not "Rust" with its error path in C.

**To reverse:** revert the commit; nothing else changes shape for it.

## 7. Node-support files and `guc_tables.c`

`copyfuncs.c`, `equalfuncs.c`, `outfuncs.c`, `readfuncs.c`,
`queryjumblefuncs.c` include code that `gen_node_support.pl` writes;
`guc_tables.c` includes the table that `gen_guc_tables.pl` writes.

**Chosen:** each script gains a Rust output beside its C output, written
into the build directory and included by the hand-ported file. The C
output for these files is no longer compiled into the server. What the
scripts write for C headers (`nodetags.h`) is unchanged.

**Why:** it is what `PLAN.md` phase B says ("teach the generator to emit
Rust"); porting the generated C by hand would be 30,000 lines that the
next change to a node struct makes wrong.

**To reverse:** revert the commits; the scripts' C output is untouched.

**How it was done** for `guc_tables.c` (job g1, reviewed; RULES section
4): `gen_guc_tables.pl` takes a third argument, the Rust output; the
values in `guc_parameters.dat` are C expressions, which the script
parses and writes as Rust; the ported file includes the output from the
build directory with `pg_sys::include_from_build_dir!`.

## 8. The four pending exemptions

1. **The recursion depth at which a stack-depth check fires.** Granted.
   Rust stack frames are not the size of the C's; it cannot be made
   equal. Entered in `compat/EXEMPTIONS.md`.
2. **The sign of a NaN from an operation on two NaNs.** Granted (it was
   entered on 2026-12-01 "to be confirmed"): PostgreSQL builds already
   differ from one another here.
3. **What the WAL summarizer carries over an error.** Granted as the
   port has it: it behaves as a GCC build of 19.0 does, where the macOS
   oracle is a clang build. Both are 19.0.
4. **File name and line in the PANIC "stuck spinlock detected at %s,
   %s:%d".** Granted: it is the same kind of difference as the file and
   line fields that are exempt already, in a message no test can reach.

All four are in `compat/EXEMPTIONS.md` as of 2026-12-06. None is masked
by the comparison tools, because no test shows any of them today.

## 9. OpenSSL 3.x only

Left as it is: the Rust refuses to compile against another version
rather than misbehave. Both builds have 3.5. Supporting another version
is work for when one is needed.

## 10. `_GNU_SOURCE`

**Chosen:** generate the bindings on Linux with `_GNU_SOURCE`, as the C
is compiled, so that the Rust calls the same libc symbols as the C.
It was to wait until after the queue. **Moved up on 2026-12-06:** the
review of `guc_tables.c` found a real case. Without `_GNU_SOURCE`
glibc does not define `IOV_MAX`, PostgreSQL's header falls back to 16,
and the bindings have `MAX_IO_COMBINE_LIMIT` = 16 where the C on Linux
has 128. Rust arrays in `bufmgr.rs`, `md.rs` and `aio_funcs.rs` are
sized by it while the (then still C) table of settings let
`io_max_combine_limit` go to 128: on Linux, a build without assertions
could write past those arrays with that setting above 16. Job `gnu1`
measures every such difference and closes the gap, with a check that
keeps it closed.

Brought forward on 2026-12-06 (job gnu1), when a reviewer found a real
case: without `_GNU_SOURCE` glibc's `<limits.h>` has no `IOV_MAX`, so
`PG_IOV_MAX` and `MAX_IO_COMBINE_LIMIT` were 16 in the bindings and 128
in the C, and `io_combine_limit = 128` tripped an Assert in
`StartReadBuffers` (an array overrun in a build without assertions).
What was done: build.rs gives every bindgen run the feature-test macros
Meson gives the C of the server, read from `compile_commands.json`
(`-D_GNU_SOURCE` and `-D_FILE_OFFSET_BITS=64` on Linux, none on macOS,
whose bindings are byte-identical); it binds a function that glibc
redeclares with an asm label to the label, as the C compiler does
(`sscanf` to `__isoc23_sscanf`, `strtol` to `__isoc23_strtol`); and
`port/tools/cargo-build.sh` stops Rust's compiler_builtins from taking
`cbrt`, `sqrt`, `fmod` and their kin away from glibc. Two ports changed
(`ITIMER_* as _`). `port/tools/libc-symbols.py` compares the C library
symbols of the server with 19.0's, against the explained list
`port/libc-symbols.tsv`.

## 11. `%llu` in translated messages

Left. On Linux with translations enabled, a message with a 64-bit
number stays in English. Neither build here has translations enabled,
so a fix could not be tested. It is a defect to fix when a build with
translations joins the tests, not an exemption.

## 12. Side-by-side tests for phase E

Left. Nearly all of phase E landed with a side-by-side test anyway
(each commit message says what was run). No second pass over the
files that landed without one.

## 13. Files that compile to nothing here, and x86-only files

`port/atomics.c`, `utils/mmgr/memdebug.c` and seven files of
`optimizer/geqo` are compiled on both platforms and contain no code in
either configuration (`port/INSTRUCTIONS.md` section 3, "What the ledger
calls not-built"). `src/port/pg_cpu_x86.c` and `pg_popcount_x86.c` have
code only on x86-64, which has never been built here. All stay C until a
build exists that compiles their code.

## 14. Files that only the Linux build compiles into the server

Found on 2026-12-06 by listing what the Linux build compiles (`ninja -t
compdb` in the container) beside the macOS list. The ledger calls them
"not-built" because its coverage run was made on macOS, and the queue
never had them: `libpq/be-gssapi-common.c` and `be-secure-gssapi.c`
(GSSAPI is enabled in the container), `port/posix_sema.c` (Linux uses
POSIX semaphores), `storage/aio/method_io_uring.c` (834 lines of code
with liburing), and `src/port/getpeereid.c`, `pg_crc32c_sb8.c`,
`timingsafe_bcmp.c`.

**Chosen:** they are part of the server on Linux, so they are ported
(decision 2), each under the `cfg` that selects it, built and tested in
the Linux container only. The three of `src/port` follow decision 3.
What cannot be run there is said in the commit: the container's default
security profile forbids `io_uring`, so pristine 19.0 fails its three
`test_aio` tests there too; the job that ports `method_io_uring.c` first
tries to run the container with that profile lifted.

**To reverse:** per file, as for any port.

## 15. The Linux check and Docker's security profile

Found by the porter of the Linux-only files: three of the six tests that
"fail in the container for pristine 19.0 too" (`test_aio`) fail only
because Docker's default security profile (seccomp) forbids `io_uring`;
with `--security-opt seccomp=unconfined` they pass, on pristine 19.0 and
on this tree. A fourth (`recovery/017_shm`) fails because the test
runner is process 1 in the container and never reaps a killed
postmaster; `--init` cures that. `port/docker/test.sh` now takes extra
`docker run` arguments from `ROSTGRES_DOCKER_ARGS`.

**Chosen:** the Linux check keeps Docker's default profile, so its
expected result stays "the six failures pristine 19.0 has there". When a
commit changes the asynchronous I/O code or `method_io_uring.rs`, the
`test_aio` suite is also run once with the profile lifted
(`ROSTGRES_DOCKER_ARGS="--init --security-opt seccomp=unconfined"
port/docker/test.sh <tree> --suite setup --suite test_aio`), and the
commit message says so. It was run so for the commit that landed
`method_io_uring.c`: 7 of 7.

**Why not lift it for every run:** the profile is a protection of the
owner's machine against what runs in the container; lifting it for the
whole check, every time, is the owner's call, and was put to the owner.
**To change:** export the variable in
`.git/rostgres-reports/session-tools/linux-only.sh`, and correct
`port/BASELINE.md`'s list of expected Linux failures to the two `ecpg`
tests.

Not rerun on the merged tree: the Kerberos suite, which needs a KDC that
the image does not have. The porter ran it (142 subtests) in an image of
its own, on its tree, before the bindings change of decision 10 was
merged; the merged tree's GSSAPI files were compiled and linked by the
Linux check, not run.

## 16. Performance work: where it lives, and what it may change

On 2026-12-13 the owner asked for a session of performance work: sub-agents
on Claude Opus 5.5 at high effort, the main session orchestrating, the
benchmarks rerun between batches (`port/perf/README.md`, `RESULTS.md`).
Decided along the way:

**A branch of its own.** The work is on `perf`, cut from `phase-a` at
`7130ff8494`; `phase-a` and `main` were not moved. The optimised code is
no longer the C statement for statement, which is the property every
earlier commit has, so the owner should look before it becomes `main`.
**Changed by the owner, 2026-12-14:** asked whether `perf` should become
`main`, the owner said to merge and push. `main` was fast-forwarded to
`perf` and pushed; `perf`, `phase-a` and the pull-request branch
`claude/postgres-behavior-tests-acfb12` (both already contained in
`main`) were deleted, here and on GitHub, and so were the sub-agents'
worktrees and their `t3/...` branches. `main` is the only branch. The
checkpoints of the performance work keep their tags (`perf-cp0` to
`perf-cp9`, on this machine).

**What an optimisation may change.** Nothing a client, a data directory
or a replica can see (`port/perf/AGENT-BRIEF.md`, "Hard rules"). It may
change how much memory a statement allocates on the way (several
changes allocate less), and how much stack a level of recursion costs.

**The context of `select infinite_recurse()` is no longer compared.** The
threaded expression interpreter uses less stack per level than 19.0, the
recursion gets deeper before `stack depth limit exceeded`, and the error
carries more context lines. `compat/EXEMPTIONS.md` already exempts that
depth and says to mask the message rather than tune frames;
`pg_regress_infinite_recurse.1.be:26` is now in `compat/regress.volatile`.
The file can only name a whole message, so the replay no longer compares
that error at all; the upstream regression test still checks that it is
raised. **To change:** remove the line, and pad the frames of the step
functions until the depth is 19.0's again.

**Thin LTO was measured and not merged.** The sub-agent's tree is the
branch `perf-lto-candidate` (on `a76e1baf8c`; deleted on 2026-12-14,
entry 17 having replaced it): `lto = "thin"` for both
Cargo profiles, each function whose address is compared in a linker
section of its own, and a build-time check
(`port/tools/fn-address-check.py`). It measured 2% fewer instructions and
2 to 4% fewer cycles. Not merged, because it arrived after the sort
change, which adds function-address comparisons the new check would
reject until they carry the attribute, and after the interpreter change,
whose step functions must keep distinct addresses and tail calls under
LTO: both need a look and a gate run of their own, and the session's time
was up. `port/RULES.md` section 3 still says "no LTO", and still holds.

## 17. Thin LTO for builds without assertions (second performance session)

Decided by the main session on 2026-12-13; the owner had said "continue"
to a list that named this merge.

**Thin link-time optimisation is on by default where assertions are
off, and off where they are on.** This replaces the last paragraph of
entry 16 and the "no LTO in any profile" rule of `port/RULES.md`
section 3, which is rewritten in the same commit. The Meson option
`rostgres_lto` (`auto`, `enabled`, `disabled`) chooses; `auto` is thin
LTO without cassert and none with it.

Why it is safe now: the reason for the old rule was that LLVM merges
identical functions across crates and Postgres compares function
addresses. `port/tools/fn-address-check.py` runs after every link of
`postgres` and fails the build unless each compared Rust function sits
in a linker section of its own and shares its address with nothing; it
finds the comparisons both in the source and in the machine code. It
also checks that the expression interpreter's 197 step functions have
distinct addresses and leave by a jump.

Why not for cassert builds: an incremental build after touching one
file takes 51 to 58 s with LTO against 24 s without, and the cassert
build is the one porters and the gate rebuild all day.

What that costs: **the gate tests a build without LTO, and the build
people run has it.** Until the gate gets a second, LTO build, a
performance session runs the regression replay, the behavior suite and
the upstream tests against its non-cassert install before it reports.
The check adds about 15 s to every link, cassert included.

Measured: 1 to 2% fewer instructions and 2 to 4% fewer cycles on long
statements, 3% fewer instructions on the short-statement script.

**To change:** `-Drostgres_lto=disabled` per build directory, or set
the option's default in `meson_options.txt`.

## 18. A compiled regex keeps its DFAs (second performance session)

Decided by the main session on 2026-12-14, the owner away.

**A backend that has run regular expressions holds more memory than
19.0's does.** Commit `1e9975a8f5` keeps the two DFAs of a compiled
regex (search and main) between executions instead of building them in
every `pg_regexec` call: up to 64 kB each, in the regex's own memory
context, so up to about 4 MB with the 32-entry regex cache full. A
second commit keeps the sub-match, back-reference and lookaround DFAs
too, under one budget per regex of 128 kB for all kept DFAs together
(`KEPT_TOTAL_MAX`), so the bound per pattern is unchanged. The
contexts under `RegexpCacheMemoryContext` therefore show larger totals in
`pg_backend_memory_contexts` than on 19.0 once a pattern has run. No
test prints those totals; matches, sub-matches and errors are 19.0's.

Entry 16 allowed an optimisation to change what a statement allocates
on the way; this one changes what stays allocated afterwards, which is
why it is logged. Why accepted: the regex workloads take 0.2 to 0.8 of
C's instructions with it (text regex 0.37), where they were at 0.98,
and the memory is bounded by the cache that already bounds compiled
patterns.

**To change:** revert the two commits, or lower `KEPT_TOTAL_MAX` in
`src/backend/regex/rege_dfa.rs` (0 keeps nothing) or the 64 kB limit
per DFA in `keptdfa()` (`src/backend/regex/regexec.rs`).
