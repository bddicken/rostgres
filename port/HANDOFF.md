# Handoff: where the port stands and how to continue

**To continue the port, read `port/INSTRUCTIONS.md`**: it has the current
state, the owner's standing instructions and the exact steps. This file
keeps the history, the machine set-up ("Setting up another machine"), the
list of things that go wrong and the open items. Its sections "How the work
is done (waves)" and "Next" describe earlier stages of the work and are
kept as history; where they differ from `INSTRUCTIONS.md`, that file wins.

Written 2026-11-30, when work paused on the first development machine. Read
this after `CLAUDE.md`; it replaces nothing in `PLAN.md`, `port/RULES.md` or
`port/PROCESS.md`, it only says where things are and what was learned that
those files do not record.

## What this project is

Rostgres is a rewrite of PostgreSQL in Rust that is meant to be
indistinguishable from the original: same SQL, same wire protocol, same
on-disk files, same write-ahead log. The starting point is PostgreSQL 19.0.

Until 2026-12-12 the project was called Oxigres; the GitHub repository and
the checkout directory were renamed with it. Things made before then and not
in git keep the old name: Docker volumes `oxigres-*` and the image
`oxigres-dev` (`port/docker/test.sh` now runs `rostgres-dev`: build it as
`port/docker/Dockerfile` says, or `docker tag oxigres-dev rostgres-dev`), sub-agent
worktrees under `~/.t3/worktrees/oxigres`, and the branch
`t3/oxigres-porter-job-x1`.

The goals, in order:

1. **Full compatibility with 19.0.** A client, a data directory or a replica
   must not be able to tell the two apart. The agreed scope is client-visible
   behaviour, the on-disk format and the WAL. The C extension ABI stays
   working throughout the port, because upstream's own test modules and
   contrib are C extensions, but it is the one thing that may be given up
   later. The only client-visible differences allowed are listed in
   `compat/EXEMPTIONS.md`.
2. **Proof, not confidence.** Postgres's own test suites are necessary and
   not sufficient. Every port is also compared directly against the C it
   replaces, and the whole server is compared against a pristine 19.0 build
   (the "oracle") at the level of protocol messages. The plan adds heavier
   differential tests as the port reaches the areas that need them: data
   directories opened by the other server, replication in both directions,
   crash recovery.
3. **Improvements only afterwards.** While the port is under way, a
   difference from 19.0 is a bug even when the new behaviour looks better.
   Making the code idiomatic Rust, safer, or faster comes once the C is gone.

How it is done: a port in place. This repository is a fork of Postgres in
which C files are replaced by Rust files one at a time. The Rust is compiled
into a static library that Meson links into the `postgres` binary, and a
ported function keeps its C name and signature, so the remaining C calls it
without knowing. Every commit is therefore a complete, working Postgres that
passes the same tests as the one before. The alternative, writing a new
server from scratch and growing it until it matches, was rejected because it
has no working, testable state until very late.

The order of work is in `port/queue.tsv`: 454 segments in seven phases, from
the leaves inward. Phase A is self-contained data types and helpers; then
catalog, parser and rewriter (B); executor and planner (C); commands,
connection handling and the postmaster (D); storage, access methods, WAL and
replication (E); then the last C in the server, such as the grammar, the
scanner and the code generators, followed by the cleanup that makes the Rust
idiomatic (F); and finally everything outside the server: `libpq`, which must
keep its C interface for drivers, `psql`, `pg_dump`, `initdb` and the other
tools (G). Durability and concurrency come late on purpose: they are where a
wrong answer is hardest to detect, so they wait until the test machinery is
strongest. `PLAN.md` section 6 has the phases, and the rest of it the
reasoning and the test layers.

This is a long project. At about 1.14 million lines of C and the pace so far
(roughly 9,000 lines per wave of five files), the port is hundreds of waves,
and the later phases will go slower than phase A because their files are
larger and more entangled.

## Where it stands

Updated 2026-12-01, during work on the second development machine.

- The working branch is `main`, the only branch since 2026-12-14. Until
  then it was `phase-a`: from 2026-12-01 every stage was pushed, once its
  commit had passed the gate, to `origin/phase-a` and, as a fast-forward,
  to `origin/main` (the owner asked for a push to main after each tested
  stage). On 2026-12-14 the owner had the performance work (branch
  `perf`) made `main` and every other branch deleted, here and on GitHub.
- `python3 port/tools/queue.py | tail -1` prints the totals and
  `python3 port/tools/queue.py --next` the next segment. At
  the commit that landed the last eleven files, the CPU- and
  platform-chosen ones of `src/port` (2026-12-06), THE QUEUE IS EMPTY:
  906 of
  906 C
  files (files landed since `fd279c0b3e` were ported without
  side-by-side tests unless their ledger note says otherwise), in phase A
  (`src/backend/lib`, all of `src/backend/utils/adt`, and the first files
  of `utils/mb`, `utils/hash`, `utils/sort`, `tsearch`, the first of
  `regex`) and the first of phase B (`nodes`, `utils/mmgr`, all of
  `utils/fmgr` and `utils/resowner`, the first of `utils/error`).
  Since that commit every `palloc` and `pfree` in the server runs through
  Rust (`mcxt.rs` and the five allocators).
- Since 2026-12-01 `main` also carries the behavior suite
  (`compat/behavior/`, `compat/run-behavior.sh`; it arrived by a pull
  request merged on GitHub while a set was running, and was merged into
  `phase-a`): 143 scenario tests, about 152,000 steps, each sent to the
  oracle and to this tree on a fresh cluster and compared statement by
  statement, then by on-disk state, `pg_dump` and reload. The gate runs it
  (two minutes). First run against this tree, with 163 files ported: 143
  identical, 0 different. Before pushing, always `git fetch` and merge
  `origin/main` if it has moved: the owner merges pull requests there.
- Every commit on the branch passed `port/tools/gate.sh`. On the second
  machine that is 378 upstream tests OK, 0 failed, 18 skipped, and the
  wire-level replay of the regression suite identical to pristine 19.0 over
  309,177 protocol messages. The Linux check (`port/docker/test.sh`) was run
  after the commits that touched platform code and every fifth segment,
  last, before they were committed, on the trees of the commits that
  landed the first shared files (830 files, expected result: the
  first ELF build of the rule for files whose C stays for the frontend
  programs, with its check), the Linux-only files and four modules
  (`d5feedc2ce`, 805 files, expected
  result: the first run of the Rust POSIX semaphores under every Linux
  server; `test_aio` 7 of 7 with io_uring allowed), the Linux bindings
  fix (`6c444fc7c4`), the first two files of `plpgsql` (`9aa6cd50a5`,
  797 files, expected result:
  the first Linux link of a module with `_PG_init`, C and Rust
  together), the node-support files (`9e93bfba94`, 795 files, expected
  result: the first
  Linux run of the generated node functions and of all 21 conversion
  modules), `elog.c` (`aaf63e440a`, 780 files, expected result; and the
  error path run
  for real there: `write_stderr`, syslog, the collector, the same output
  as pristine 19.0), the first modules built from Rust (`127bef4636`,
  779 files, expected
  result: the first ELF link of a Rust-built module, with
  `--require-defined` for each export, and the first Linux build of
  generated Rust), the six small files (`08a7a20f1a`, 766 files,
  expected result: the first run with
  `char` unsigned of the two `wstr` files, and the first ELF link of
  the global variables defined in Rust), `worker.c` (`9918efe41c`, 760
  files, expected result), `xlog.c`
  (`a8d964eb32`, 759 files, expected result: the first Linux build
  of its `fdatasync`, `O_DSYNC` and `posix_fadvise` arms; the test
  clusters have `fsync` off, so those arms were then run on purpose
  with `port/tests/wal-sync-methods.sh`: every `wal_sync_method` with
  `fsync = on`, commits, a segment switch, a change to every other
  method and back, an immediate stop and crash recovery, on macOS (five
  methods) and in the Linux container (four), the output identical to
  pristine 19.0's on both),
  `reorderbuffer.c` (`19c2f07e1e`, 758 files, expected result), `jit.c`,
  `pgtz.c` and `strftime.c` (`453edc7987`, 757 files, expected
  result: the first Linux build of the time zone headers' own bindgen
  run), `walsender.c` (`88ce61e7e1`, 754 files, expected result),
  `xlogrecovery.c` (`b99f13e63b`, 753 files, expected result),
  `applyparallelworker.c` and `tablesync.c` (`4290726346`, 752 files,
  expected result), `slotsync.c` and `sequencesync.c` (`d18aac3188`,
  750 files, expected result), `snapbuild.c` and `logical.c` (`51a4b3aec7`, 748 files,
  expected result),
  `walreceiver.c` and `launcher.c` (`80b4967ce8`, 746 files, expected
  result), `heapam.c` (`07c915c3b4`, 744 files, expected result), `xact.c`
  (`bf5cc93608`, 743 files, expected result), `slot.c` (`d78c04f2b5`,
  742 files, expected result), seven more replication
  files (`478d8764f9`, 741 files, expected result), the
  rest of `backup` with five replication files (`f0dcf2f040`, 734 files,
  expected result; and the manifest error messages compared with the
  pristine Linux build's), ten files of `backup` (`ab1033a795`, 725
  files, expected result; and the WAL-summary error messages compared
  with the pristine Linux build's),
  `vacuumlazy.c` and `parallel.c` (`43c6134dae`, 715 files, expected
  result),
  `twophase.c` (`f0668ac3fa`, 713 files, expected result), `xloginsert.c` and
  `xlogprefetcher.c` (`307e5c5cf2`, 711 files, expected result; the
  commit after it, 712 files, was not run), `slru.c` and `clog.c` (`8bb02c99bb`, 709 files, expected
  result),
  `pruneheap.c` with three nbtree files (`fa256eb36e`, 704 files,
  expected result; the commit after it, 707 files, was not run), `nbtinsert.c` with five heap files (`bfa5966711`, 698 files,
  expected result; the commit after it, 700 files, was not run), the rest of gin with twelve transam files (`4f73076ed9`, 692
  files, expected result), four index access methods (`ff6630f7a3`, 668 files, expected
  result), the row
  format (`6eaac7f5d2`, 624 files, expected result) and `access/common`
  (`8c42537608`, 602 files, expected result); before those on the commit
  that landed `execExprInterp.c` and 33 files of
  `commands` (`aff6c7b954`, 464 files, expected result); before it
  `b4ce949755`, 428 files, expected result; before it `8ea99621d9`, 421
  files: the six known failures and one more,
  `test_misc/010_index_concurrently_upsert`, which passed 6 times in 6
  when run alone and passed in the next full run; before it `1695997a38`, 398 files, expected result;
  before it `9ea18cf697`, 388 files, `ae9ccfb23e`, 356 files, and
  `b984102eaa`, 339
  files, and `72ab71b1b4`, 309
  files, the first with the `build.rs` generator for
  `catalog/schemapg.h`, and `27588783a4`, 306 files;
  earlier milestones: `dd916c1ebf`, 296 files,
  was the first with bison 3 and the second bindgen run for `gram.h`; the `dynahash.c` commit was the first
  with the spinlock and CRC twins built by GCC; the `wparser_def.c` one
  the first with the glibc `isascii` twin; the first set the first with
  the `int128` alignment rule and the memory-debugging cfgs; one pushed
  commit, `4cd1d56a78`, did not build on Linux because of a format-macro
  check in `dsa.rs`, fixed in `b7210eae5f`): 372 OK and the six failures pristine 19.0 has in that container
  (`port/BASELINE.md`).
- Every port was compared side by side against the original C by its porter
  and then read against the C by a separate reviewer. No reviewer has found a
  behavioural difference so far; reviewers have found two build or soundness
  problems (a function the headers declare only in assert-enabled builds; an
  extern static that should be `static mut`) and a few rule violations and
  wrong comments, all fixed. What each test covered and did not cover is in
  the notes column of `port/ledger.tsv`.
- Work in flight is listed under "In flight" below; that section is only
  right as of the commit that last touched it.

## Setting up another machine

Three things are not in git and must be made again: the toolchain, the
oracle (a pristine 19.0 build that everything is compared against), and this
tree's own build directory.

1. Tools, as on the first machine (macOS arm64, Homebrew): Rust 1.100 with
   `rustfmt` and `clippy`, the `bindgen` command 0.73.2, Meson 1.12, Ninja,
   `icu4c`, `openssl@3`, `lz4`, `zstd`, and Homebrew's `perl` with the
   `IPC::Run` module (the TAP tests need it; `pg-configure.sh` points Meson
   at Homebrew's perl). Docker (OrbStack here) for the Linux check. The
   workspace has no crates.io dependencies, so `cargo --offline` works from
   a fresh clone. Meson must be 1.4 or newer: the shared-C rule
   (`port/RULES.md` section 13) uses `file.full_path()` in
   `src/backend/meson.build` and `fs.name()` on a `custom_target` in
   `src/common/meson.build`, which older Meson rejects at configure time
   (Homebrew has 1.12; the Docker image, Debian trixie, has 1.7).
2. Clone; the working branch is `main`:
   ```sh
   git clone https://github.com/bddicken/rostgres.git && cd rostgres
   ```
3. The oracle: a worktree of the `REL_19_0` tag under `.oracle/`, configured
   by the same script as this tree, then built, installed and tested. It must
   never be edited.
   ```sh
   git worktree add .oracle/src REL_19_0
   port/tools/pg-configure.sh .oracle/src .oracle/build "$PWD/.oracle/install"
   port/tools/pg-test.sh .oracle/build
   ```
   The last command should end with the numbers in `port/BASELINE.md` (376
   OK, 0 failed, 20 skipped on macOS arm64). On a different platform, record
   what pristine 19.0 does there in `BASELINE.md` first: that, not "all
   green", is the bar.
4. This tree:
   ```sh
   port/tools/pg-configure.sh . build "$PWD/build/install"
   ninja -C build
   port/tools/gate.sh
   ```
   The `ninja` step is needed once on a new build directory: the gate lints
   before it builds, and the bindings are generated from headers the first
   build produces.
   `gate.sh` must end with `gate passed` before any new work starts. If the
   replay step reports differences on a tree that has not changed, they are
   run-to-run noise at positions not yet listed in `compat/regress.volatile`
   for that machine: confirm with `compat/run-regress.sh --calibrate N`,
   which runs the oracle against itself, and only then add them.
5. Commits are signed (`commit.gpgsign`, SSH signing through 1Password on
   the first machine). Set signing up before committing; the owner's rule is
   that nothing is committed unsigned and that sub-agents never commit.

Not yet tried anywhere: an x86-64 build. The SSE2 paths of the `port/simd.h`
twins and the x86-64 side of `double_to_int_as_c` have only been type-checked
or read. Run the oracle baseline and the gate there before trusting it.

## How the work is done (waves)

`port/PROCESS.md` describes one segment. In practice the work runs in waves,
which the owner asked for:

1. Take the next segments from the queue, up to the owner's limit on
   sub-agents running at a time, porters and reviewers together: eight since
   2026-12-01 ("8x agent runs in parallel each round", with the build and
   tests between rounds; it was four on 2026-11-30). Leave a slot or two for
   reviewers, or reviews pile up behind the porters. Skip, for the wave, a
   file that needs something missing (see "Next" below) and a file over about
   2,500 lines unless it is split into function groups.
2. `git add -A && git write-tree` gives the base tree. Start one porter
   sub-agent per segment, each in its own worktree, each told to run
   `git read-tree -u --reset <base tree>` first and to hand back a tree id
   from `git write-tree` without committing. The prompt names the file, points
   at the "Porter: one file" section of `PROCESS.md` and at two or three
   finished ports that resemble it, and lists the parts of that file where a
   mistake is most likely.
3. As each porter returns: `python3 port/tools/take.py <base tree> <its tree>`
   in the main checkout, resolve what conflicts (below), add a note for the
   file to `port/ledger.tsv`, compile with clippy, snapshot with
   `git add -A && git write-tree`, and start a reviewer sub-agent that reads
   the Rust from that snapshot (`git show "<tree>:path"`) against the C in
   `.oracle/src`. The reviewer prompt lists what the porter's test did not
   run, because that is what depends on the review.
4. When the wave is merged: `port/tools/land.py <file.c>...`, then
   `port/tools/gate.sh`, then `port/docker/test.sh --num-processes 8` if the
   wave touched `src/pg_sys/build.rs`, system bindings or platform-specific
   code (otherwise every few waves). Read the log for `gate exit 0` before
   committing.
5. One signed commit per wave, saying what was ported, what `pg_sys` gained,
   and the test results. Start the next wave's porters while the gate runs.

**On the second machine** the sub-agents are started through the T3
`delegate_task` tool (model `claude-opus-5-5`, effort `high`, porters with
`isolation: "worktree"`); a finished agent wakes the main session. At most
eight run at a time, porters and reviewers together; with eight on eight
cores each brief tells its agent to build with 2 jobs. Each porter is given its
own TCP port for test servers. Docker there is colima
(`colima start --cpu 4 --memory 6`), and the Linux check runs from a separate
checkout (`git worktree add --detach .claude/worktrees/linux-check`, moved to
the commit under test) so that the main checkout can change while it runs.

**Models.** The owner asked for this split, to keep usage of the top model
down: the main session (Claude Fable) only orchestrates: it picks segments,
writes the briefs, merges, runs the gate and commits. Every porter, reviewer
and merge sub-agent runs as **Claude Opus 5.5 at high effort**. In Claude
Code that means starting each one with the Agent tool's `model: "opus"` and
`effort: "high"`, and porters also with `isolation: "worktree"`. The
orchestrator should not read or write ports itself, and should not read a
sub-agent's transcript; it works from the reports they hand back.

## What goes wrong, and what to do

- **Never change the working tree while a gate or Docker run is reading it.**
  Merge returned ports after it finishes. Reviews can start earlier, from the
  porter's own tree id.
- **Parallel porters add the same helper.** Each adds what it needs to
  `src/pg_sys`, so two will write the same twin (the Rust version of a C
  macro or inline function). `take.py` reports conflicts; `resolve.py FILE
  ours|theirs|both` settles simple ones; where three-way merging interleaves
  two functions, rebuild the file from one side and paste in the other's
  additions. Keep one copy of each twin and make sure a reviewer has read it.
  `take.py` can say "no conflicts left" while `crate.rs` still has markers:
  grep for `^<<<<<<<` before `git add`.
- **Shared memory on macOS.** The limit is 32 segments. A test server killed
  with `kill -9` leaks one, and enough leaks make the upstream suites fail
  with "could not create shared memory segment". `gate.sh` now runs
  `port/tools/shm-clean.sh` first, and porters are told to stop servers
  cleanly. If tests fail to start a server, look at `ipcs -m` before
  suspecting a port.
- **The Linux container has no `rustfmt`**, so bindgen's output there is one
  line. Anything in `build.rs` that reads the generated bindings must not
  depend on formatting.
- **A cfg from `pg_config.h` (such as `USE_ICU`) reaches a backend crate only
  through `src/pg_sys/config_cfgs.rs`**, named as that crate's build script.
  A new subsystem crate that uses such a cfg needs the same line in its
  `Cargo.toml`. `unexpected_cfgs` is deny, so forgetting fails the build.
- **`const-audit.py` reads the bindings of the last build.** After merging a
  port that adds a `BLOCKLIST` entry it reports that constant as mistyped
  until the tree is rebuilt; the gate rebuilds first.
- **The behavior test `soak/seed_2` is unstable** (first seen 2026-12-02):
  about one run in three or four, one server uses one more transaction id
  than the other and the state probe's row hashes (which include `xmin`)
  differ. The oracle against itself differs the same way. What to do when
  the gate stops there is in `port/INSTRUCTIONS.md`, section 6. The test
  generator (`compat/behavior/gen/soak.py`) or the probe should be made
  stable; not done.
- **The stale agent worktrees** under `.claude/worktrees` on the first
  machine (23 GB) are disposable: every tree that mattered is merged.

## Next

**As of 2026-12-06 the queue is empty (906 of 906 files): the owner handed the open
decisions to the integrator** (`port/DECISIONS.md`), and the work goes
on: `port/INSTRUCTIONS.md` section 3 says what is in flight and what is
not started. The rest of this section is the history of how the queue was
entered, phase A first.

The queue continues in `src/backend/utils/adt`, where every remaining file is
large and is ported in parts (`port/PROCESS.md`, "A file in parts"):

| Segment | File | Lines | Note |
|---|---|---|---|
| A062 | `jsonfuncs.c` | 6,096 | Landed. |
| A066 | `selfuncs.c` | 9,251 | Landed. |
| A067 | `numeric.c` | 12,201 | Landed. |
| A068 | `ruleutils.c` | 13,899 | Landed (six parts); `utils/adt` is complete. |

Then `utils/mb`, `utils/sort`, `utils/hash`, `regex` and `tsearch` finish
phase A; their crates exist (empty until the first file lands in each).
The crates for phase B exist too, empty, since 2026-12-01: `nodes`,
`parser`, `rewrite`, `catalog`, `utils/activity`, `utils/cache`,
`utils/error`, `utils/fmgr`, `utils/init`, `utils/misc`, `utils/mmgr`,
`utils/resowner`, `utils/time` (77 segments, about 189,000 lines). Phase B
starts while the last chains of phase A finish, so that no sub-agent slot
stays idle; `nodes/list.c` and `nodes/makefuncs.c` with `bitmapset.c` are
first. `copyfuncs.c`, `equalfuncs.c`, `outfuncs.c`, `readfuncs.c` and
`queryjumblefuncs.c` include code generated by `gen_node_support.pl`:
they wait until that script has a mode that emits Rust (PLAN.md, phase B),
which is a job of its own.
Segments A069 to A073 are skipped for now: the encoding conversion
procedures under `utils/mb/conversion_procs` are loadable modules, not part
of the `postgres` binary, and the build cannot produce a Rust loadable
module yet. That needs a decision and a build rule before they can be
ported; until then they stay C and call the ported `conv.c` by name.
In `regex`, seven files are `#include`d by `regcomp.c` or `regexec.c`
rather than compiled on their own (`regc_lex.c`, `regc_color.c`,
`regc_nfa.c`, `regc_cvec.c`, `regc_pg_locale.c`, `regc_locale.c`,
`rege_dfa.c`): their ports stay unexported ("staged" in the ledger) until
the including file is ported, as `levenshtein.c` did for `varlena.c`. The
order chosen on 2026-12-01: first the four files that are compiled on their
own (`regfree.c`, `regerror.c`, `regprefix.c`, `regexport.c`) together with
a complete twin file for the internal header `regex/regguts.h`
(`src/pg_sys/include/regex/regguts.rs`), which every later regex port
needs; then, from that tree and in parallel, `regexec.c` with `rege_dfa.c`
as one job, and `regcomp.c` with its six included files as one file in
parts (`regcomp.c` first, with stubs for the statics of the included files;
then `regc_nfa.c` in two parts, `regc_lex.c` with `regc_cvec.c`,
`regc_color.c`, `regc_locale.c` with `regc_pg_locale.c`), each included
file in a module of its own name. The queue's segments A081 to A086 group
the files differently; the ledger follows the files. `PG_ENSURE_ERROR_CLEANUP` still needs a twin, built the way
`port/RULES.md` section 7 describes, when the first port needs it.

## In flight

The list of jobs in flight, with their tree ids and where their reports
are, is in `port/INSTRUCTIONS.md`, section 3, and is updated at every
commit.

## Open items

- Tooling left undone when the queue emptied. `port/docker/test.sh`
  does not run `port/tools/libc-symbols.py` or
  `port/tools/module-symbols.sh`: the integrator ran the first by hand
  in the container after each Linux check (the command is in
  `port/INSTRUCTIONS.md`), and the second needs a writable install
  there. The Linux image lacks a Kerberos KDC (the `kerberos` suite was
  never run on a merged tree), `clippy` and `rustfmt`, and `qemu-user`
  (the SVE test of `pg_popcount_aarch64.rs` was run in an image of the
  porter's own, `agents/pt2/` in the session's scratch, now gone with
  its volume). Left on the machine: seven Docker volumes of old jobs
  (`oxigres-e4-target`, `-e8-`, `-e9-`, `-e10-`, `-xml1-`, `-xml2-`,
  `-xml3-`), about thirty sub-agent worktrees under
  `~/.t3/worktrees/oxigres`, and one System V shared memory segment
  whose creator is gone (seen by four porters; none could say whose).
- The queue is empty, and these are what "done" (`port/DECISIONS.md`,
  2) does NOT cover. x86-64: never built; the binding headers were
  guarded for it by reading only (`<asm/hwcap.h>`), and
  `pg_cpu_x86.c`, `pg_popcount_x86.c`, `pg_crc32c_sse42*.c` and the
  other x86-only files are still C (decision 13). SVE: the popcount
  functions are inline assembly that has run under `qemu-aarch64` only,
  never on a CPU that has SVE. NLS, `EXEC_BACKEND`, Windows, libnuma, a
  build without OpenSSL: never compiled or never linked
  (`port/INSTRUCTIONS.md`, section 7). The Linux check keeps six
  failures that pristine 19.0 has in the container. The frontend
  programs, libpq, ecpg, the grammars and scanners, and every generated
  file are C, as before.
- The Linux image has Meson 1.7 and this Mac 1.12, and they differ:
  1.12 normalizes `files('../timezone/localtime.c')` to the path
  `src/timezone/meson.build` gives the same file, 1.7 does not. The
  first Linux build of `localtime.rs` therefore still compiled the C
  (duplicate symbols at the link, so it could not pass unseen). A build
  rule that compares paths must not rely on normalization
  (`src/backend/meson.build`, the timezone filter). A porter's own
  Linux run in a standalone program does not show this kind of fault:
  only the Linux check of the merged tree does.
- Faults of 19.0 itself that the ports keep, found by side-by-side
  tests and reviews of the shared files (commits of 2026-12-06). None is
  reported upstream yet. `xlogreader.c`: when a record starts at page
  offset 8189, 8190 or 8191, `XLogDecodeNextRecord` reads `xl_tot_len`
  (four bytes) up to three bytes past the end of `readBuf`; the value is
  then discarded, and the port reads the same bytes
  (`.git/rostgres-reports/xr.md`, `xr-review.md`). `controldata_utils.c`:
  the two ERRORs after `OpenTransientFile` in the server's arm of
  `get_controlfile_by_exact_path` leave the descriptor open until the
  end of the (sub)transaction (not a leak in real use, where the
  transaction aborts; a harness that catches the error in one
  transaction runs out of descriptors). `blkreftable.c`: a caller that goes
  on calling `BlockRefTableReaderGetBlocks` after its error callback
  returned reads and writes past `chunk_data`, and
  `BlockRefTableEntryGetBlocks` with `stop_blkno` beyond the last chunk
  reads past the bitmap in a build without assertions (no caller in the
  server does either with the default segment size). `binaryheap.c`:
  `binaryheap_allocate` with a capacity of 536870908 or more, or a
  negative one, computes a small size in `int` and writes its header
  past the chunk (no caller can pass one). `scram-common.c`: a key longer than the digest makes
  `scram_SaltedPassword` read bytes it never wrote, and one over 32
  bytes overflows its arrays (the server always passes SHA-256 with a
  32-byte key).
- A test server did not stop after one of its children crashed, three
  times, each in a porter's own harness (macOS, pristine 19.0; Linux,
  this tree; Linux, pristine 19.0 with a test module). Not looked into
  yet: is it 19.0's behaviour with a crashed child under those
  harnesses, or something of this tree's.
- `PG_TRY` in Rust works through one C function, `src/pg_sys/pg_rust_try.c`,
  which holds the `sigsetjmp()`. It is not part of the port and goes away in
  phase F. Its behaviour was tested on macOS (arm64); on Linux it is built
  and the upstream suites pass with the ports that use it.
- x86-64: never built or tested. Code that exists only for it and has
  therefore never run: the SSE2 paths of the `simd.h` twins, the x86-64 side
  of `double_to_int_as_c`, and the x86-64 branch of `pg_ticks_to_ns`
  (`portability/instr_time.h`).
- The `isinf` twin in `libc.rs` returns -1 for negative infinity on glibc, as
  glibc's macro does under gcc. Postgres built with clang redefines `isinf`
  as `__builtin_isinf` (`port.h`), which returns 1. No ported code uses the
  sign so far; a port that does must settle which compiler's behaviour is
  "19.0" on Linux.
- `pow(10.0, x)` with an exponent that is not a whole number may differ in
  the last bit between platforms' own 19.0 builds: clang on macOS rewrites it
  to `__exp10`, gcc on Linux calls `pow`. Rust calls `pow`. A reviewer of
  `datetime.c` noted it; no ported code has such a call with a fractional
  exponent so far. A port that does must be compared on both platforms.
- A porter's first clippy run in a fresh worktree once failed with a
  constant (`DTK_DATE_M`) missing from the generated bindings; a rerun was
  clean. Seen once, cause not investigated (bindgen falls back to clang to
  evaluate macros it cannot parse itself).
- The wire replay (`compat/run-regress.sh`) used to depend on timing when
  the machine was heavily loaded: if a server's run took longer than
  `autovacuum_naptime` (one minute), autovacuum analyzed tables, each analyze
  can take OIDs (TOAST values of `pg_statistic`), and the two servers then
  handed out different table OIDs, which showed as differing
  `RowDescription` messages in a dozen recordings. Seen once, with eight
  agents running (load average above 13). Both replay servers now run with
  `autovacuum_naptime = 1d`. (`autovacuum = off` is not an option: ten tests
  of the suite then fail on both servers.) The upstream suites under
  `meson test` are unchanged and can still be slow or flaky under load.
- In zsh, `git show $T:path` misreads `:p`, `:s` and the like after a
  variable as history modifiers (this is the "misbehaving git show" that
  earlier briefs warned reviewers about). Write `git show "${T}:path"`.
- A porter that ends its turn while a background test is still running can
  be lost: its session then depends on being woken for every notification,
  and one failed wake-up ended the first `arrayfuncs.c` porter after its work
  was done and before its report. Briefs now say to wait in the foreground.
  If it happens again: the work is in the agent's worktree (the thread's
  `worktreePath`); `git add -A && git write-tree` there gives the tree.
- Order of evaluation, `geo_ops.c`: where two calls that can raise different
  errors (overflow against underflow or division by zero) are arguments of
  one call, C leaves their order open. The places: `line_interpt_line`,
  `box_lt`/`gt`/`eq`/`le`/`ge`, `line_contain_point`, `point_mul_point`,
  `point_div_point`, `circle_eq`/`ne`/`lt`/`gt`/`le`/`ge`. clang (macOS) and
  gcc 14 on arm64 evaluate left to right, as Rust does, and the port matches
  both. gcc 14 on x86-64 evaluates right to left (a reviewer's model of the
  19.0 code, not a full build): a 19.0 built that way raises the other
  message on such inputs, for example `point(1e200,1e-200) *
  point(1e200,1e-200)`. When x86-64 becomes a target, decide which is
  "19.0" there; it may need an exemption.
- `src/pg_sys/include/common/int128.rs` has both forms of `common/int128.h`:
  the native one (`i128`, compiled here) and the two-word emulation, which no
  supported build compiles. The emulation was tested standalone against
  `i128` (70 million cases by the porter and a reviewer); its big-endian
  field order has never been compiled.
- Kept from 19.0 in `geo_ops.rs`: `poly_contain` (the recursion in
  `lseg_inside_poly`) takes exponential time on long self-overlapping
  polygons; a 215-point polygon against its rotation runs for hours in the C
  too. And a GiST index build over points with infinite or huge coordinates
  raises overflow or underflow depending on a random tie-break in
  `gistchoose`, in 19.0 itself: such a build is not comparable run to run.
- **Zero divisors from a corrupted BRIN index.** A metapage whose
  `pagesPerRange` is 0, or a stored bloom filter whose `nbits` is 0,
  reaches a division or a modulo: `brin_revmap.rs` (`HEAPBLK_TO_REVMAP_BLK`,
  `HEAPBLK_TO_REVMAP_INDEX`, `brinGetTupleForHeapBlock`), `brin_bloom.rs`
  (`% nbits` in `bloom_add_value` and `bloom_contains_value`), `brin.rs`
  (`brininsert`, `brinbuildCallbackParallel`, `initialize_brin_buildstate`,
  `brinsummarize`, and the Asserts of `summarize_range` and
  `_brin_parallel_merge`). The reloption's minimum is 1 and
  `bloom_init` gives at least 8 bits, so only corruption produces it. In C
  it is undefined: x86-64 traps (ERROR "floating-point exception", or
  PANIC in a critical section), arm64 gives 0 and goes on. The Rust
  panics and the postmaster restarts the cluster. Found by the reviewers
  of batch 36; left as it is, like the `arrayfuncs.rs` item below. If the
  owner wants the x86-64 outcome everywhere, the form is a test for zero
  that raises that error.
- **A NotificationResponse from a parallel worker crashes the leader, in
  19.0 and here.** `ProcessParallelMessage()` (`parallel.c`, case
  `PqMsg_NotificationResponse`) calls `pq_endmessage(msg)` on the message
  it has just read: that sends the leader's client a malformed message
  and frees the buffer; `NotifyMyFrontEnd()` then reads the freed
  strings, and `ProcessParallelMessages()` calls `pfree()` on the now
  NULL pointer. No core code makes a worker send that message (LISTEN is
  refused in a background process, NOTIFY raises an error in a worker,
  and nothing else calls `NotifyMyFrontEnd()` there); an extension's C
  code in a worker could. Found by the porter of `parallel.c`, confirmed
  in the C by its reviewer (`e49-review.md`, section 3). The port does
  the same. A phase F item, and worth reporting upstream.
- **19.0 hands a partition's map entry to the wrong remote relation.**
  `logicalrep_partition_open()` (`relation.c`) keeps its entries in a
  hash keyed by the partition's OID alone, and returns a valid entry
  without comparing its `remoterel.remoteid` with the root's. An entry
  built for one remote relation (its attribute map, remote column names
  and types, replica identity, usable index) is then used for another.
  It is reachable with a real publisher when two published relations
  route changes into one leaf partition of the subscriber within one
  worker's lifetime (a partitioned table and its sub-partitioned child
  both published; or a published partitioned table dropped and created
  again under its name): values go to the wrong columns, or "logical
  replication column %d not found in tuple" is raised for no reason.
  With tuples wider than their RELATION message, which pgoutput never
  sends, `apply_error_callback()` also reads
  `remoterel.attnames[remote_attnum]` past the end of the array: the
  porter's generator sent such tuples and the pristine C crashed
  (`.git/rostgres-reports/e73.md`; the mechanism confirmed and corrected
  by its reviewer, `e73-review.md`, section 3.3). The port does the
  same. Worth reporting upstream.
- **The SQLSTATE of a short read of a spooled streamed transaction is
  whatever `errno` was left over, in 19.0.** `BufFileReadCommon()`
  reports "read only %zu of %zu bytes" through
  `errcode_for_file_access()` after a `pread` that succeeded with fewer
  bytes, so no call has set `errno`: the code is 58P01, 53100 or XX000
  by what an unrelated earlier call left (`e73-review.md`, section
  3.2). A comparison with 19.0 must not count that code.
- **An assert-enabled 19.0 aborts in the reorder buffer's spill
  clean-up, and so will this tree.** `ReorderBufferSerializeTXN()`
  recurses into every subtransaction, the empty ones too, and marks each
  `RBTXN_IS_SERIALIZED`; but `final_lsn` is raised only per change
  written, at `ReorderBufferCommitChild()`, at commit, prepare, abort or
  forget, and in `ReorderBufferAbortOld()`. An assigned subtransaction
  with no queued change, serialized with its top and then truncated or
  cleaned up before its commit record, reaches
  `Assert(XLogRecPtrIsValid(txn->final_lsn))` in
  `ReorderBufferRestoreCleanup()`. Pristine 19.0 does it with
  `pg_logical_slot_peek_changes(..., 'stream-changes', '1')` at
  `logical_decoding_work_mem = 64kB`, or with
  `debug_logical_replication_streaming = immediate`, on the WAL of the
  porter's eight-session workload (`.git/rostgres-reports/e69.md`,
  "Generator restrictions"; the path confirmed in the C by its reviewer,
  `e69-review.md`, section 4; reproduced on the pristine server and at
  the same Assert in the port by the porter of part 2, `e74.md`, "The
  19.0 assertion": there with `debug_logical_replication_streaming =
  immediate`). Without assertions nothing happens:
  `XLByteToSeg(0)` makes the loop empty. Not a port difference; worth
  reporting upstream.
- **A damaged subxacts spool file makes 19.0's apply worker write past
  an allocation, and this tree's too.** `subxact_info_read()`
  (`worker.c`) sizes its array as `1 << pg_ceil_log2_32(nsubxacts)`
  with the count read from the file. For a count above 2^31 the shift
  is by 32, undefined in C; arm64 and x86-64 code from clang and GCC
  gives 1, and the read of `nsubxacts` entries then runs over a
  one-entry allocation. The port computes the same value
  (`wrapping_shl`) and does the same read (`e76-review.md`, section
  3.4). Only a corrupt or foreign file in the worker's own temporary
  file set reaches it. Worth reporting upstream.
- **Index pages after a parallel index scan are not deterministic in
  19.0.** Which index entries a scan marks `LP_DEAD` (`_bt_killitems`)
  depends on whether the heap tuple's hint bit could be set, and 19.0
  skips that hint while another process holds the heap page
  share-exclusive, so two participants of a parallel index-only scan
  race. After a mass delete and such a scan, two runs of pristine C
  from byte-identical pages differed in 28 of 300 runs, each time in one
  `LP_DEAD` bit of one line pointer (`.git/rostgres-reports/t40.md` on
  the machine that ran it; the harness is the nbtree porter's). A
  comparison of index pages between this tree and 19.0 must mask
  `LP_DEAD` after parallel scans or expect that. The nbtree port's own
  test met it once, before this was known, and the bytes of that one
  page were not kept.
- **Structs zeroed where the C leaves them uninitialized, on hot
  paths.** `port/RULES.md` section 2 has a local struct whose fields the
  function itself reads and writes start zeroed. Two ports do that with
  large structs on paths that run very often: `PruneState` in
  `heap_page_prune_and_freeze()` (`pruneheap.rs`, 7,720 bytes, once per
  pruned page, fast path included) and the insertion scan key in
  `_bt_first()` (`nbtsearch.rs`, about 2.4 kB, once per index scan). The
  reviewers checked that no read can observe the zeroes (every element
  read was written earlier in the same call) and ruled both allowed. It
  is work the C does not do; nobody has measured it. A phase F item: the
  arrays could be `MaybeUninit` fields.
- **Code under `cfg(USE_ASSERT_CHECKING)` that the build without
  assertions has never compiled.** `pruneheap.rs` has one such block
  (the C declares `heap_page_is_all_visible()` only in assert builds);
  `slru.rs` has the `SlruPagePrecedes` unit tests under the same cfg, and
  neither it nor `clog.rs` has been compiled without assertions.
  Every configuration built here and in the Linux check has assertions
  on. `port/RULES.md` section 4 asks for one compile against a
  `pg_config.h` without the symbol; it has not been done for this file.
- **WAL padding the C leaves uninitialized.** Where a record struct on
  the C's stack has padding bytes inside its logged length, 19.0 logs
  whatever the stack held and the port logs zero (`port/RULES.md`, section
  9): the brin update record (2 bytes), the spgist MoveLeafs, AddNode,
  PickSplit, VacuumLeaf, VacuumRoot and VacuumRedirect records, the gist
  split (8 bytes) and delete (1 byte) records, the gin split and
  metapage-update records, the multixact create record (4 bytes), the
  logical message record (3 bytes), the replication origin advance
  record (5 bytes), the
  two-phase prepare record and state file (1 byte in the header and 1 in
  each resource-manager record header).
  `xl_hash_vacuum_one_page` (1 byte) is a
  `MaybeUninit` and logs stack contents, as the C does. No redo or
  description code reads any of these bytes; a byte-for-byte comparison
  of WAL against 19.0 must mask them.
- **Found in 19.0's own C while porting the index access methods; the
  port behaves the same; reported to the owner, not to upstream:**
  `gistInitBuffering()` loops forever, uninterruptibly, when a page
  holds one index tuple on average and at most (fillfactor 10 with
  488-byte tuples and `buffering = on`): neither exit test of its loop
  can become true (the Rust advances `levelStep` with wrapping
  arithmetic so that it loops as the C does instead of aborting after
  2^31 rounds); a parallel BRIN build does not give the same minmax-multi
  summary as a serial one when workers split a page range (two runs of
  19.0 differ); SP-GiST `inet_ops` index scans return fewer rows than a
  sequential scan for some IPv6 quals (reproducer:
  `.git/rostgres-reports/session-tools/spgist-inet-bug.py`);
  `toast_datum_size()` has an Assert that fires for any indirect input;
  `dataBeginPlaceToPageLeaf()` (`gindatapage.c`) calls
  `ginPostingListDecode(NULL)` in a build when the segment left of the
  split point is one that `leafRepackItems` merged away (found by the
  porter, confirmed in the C by the reviewer, who also argues that no
  page a build writes can produce that state: `e28-review.md`, section
  2; the Rust crashes at the same place, as a panic in the cassert
  build). Not a bug but worth knowing when comparing: 19.0's parallel
  GIN build does not give the same page layout twice (C against C
  matched on 6 of 24 builds), only the same contents.
- `arrayfuncs.rs` stops with a Rust panic, where the C does something else,
  on three inputs that are undefined behaviour in the C and that valid data
  and in-tree callers cannot produce: `array_fill` of a varlena whose header
  says length 0 (division by zero; arm64 C gives an error, x86-64 C traps);
  a negative bit offset passed to `array_bitmap_copy` and the other bitmap
  helpers (a shift by a negative amount; traps only in builds with overflow
  checks); a negative item count on `array_seek`'s fast path (a pointer
  check in assert-enabled builds). Found by a reviewer; left as they are.
- Not carried over because the platform is not a target and would not
  compile anyway: the `#if defined(_AIX)` block of `dlgamma` (`float.rs`),
  and `HAVE_BUGGY_STRTOF` (`pg_strtof` on Cygwin and MinGW) in float input.
- `lib/simplehash.rs` covers only what `pg_locale.c` needs; its limits are
  listed at the top of the file and must be lifted before a file that
  defines its own allocator or uses a `uint32` status member is ported.
- The `ConstNames` wrapper for exported arrays of string pointers exists
  twice (`lockfuncs.rs`, and `datetime.rs` once that lands); it belongs in
  `pg_sys`.
- Windows and FreeBSD branches are ported as text where the C has them
  (`misc.rs`, `pg_locale_libc.rs`) but call names `pg_sys` does not declare;
  those builds would fail to compile there. Neither platform is a target yet.
- `src/pg_sys/libc.rs` still hand-declares `timespec`, `clockid_t`,
  `CLOCK_REALTIME`, `ERANGE` and a few other system items that the rules say
  should come from bindgen through `system_headers.h`.
- Mutation testing (`port/tools/mutate.py`) is deferred at the owner's
  request; it was too slow. Do not bring back slow test tooling unasked.
- CI does not exist; the gate runs by hand.
- Upstream oddities found while testing, reproduced on purpose and noted in
  the ledger: `calc_distr` reads uninitialised memory; `get_len_position`'s
  third branch tests the wrong infinity; GiST `multirange_ops` gives false
  negatives for `multirange <@ multirange` with gaps; the multibyte
  case-mapping functions copy `SIZE_MAX` bytes when `wcstombs` fails (EUC
  locales on macOS). These are candidates for upstream reports and for phase
  F, not for fixing during the port.

- The spinlock twins (`src/pg_sys/include/storage/s_lock.rs`, `spin.rs`)
  came with `dynahash.c`. On ARM the twin's `tas` is a sequentially
  consistent swap, which is what clang emits for
  `__sync_lock_test_and_set` (`swpal`); GCC emits the weaker acquire-only
  form, so on Linux/GCC the Rust is stronger than the C, never weaker. The
  x86-64 twin was reviewed by reading only: no x86-64 machine has compiled
  or run it. `SpinLockAcquire` passes `../src/include/storage/spin.h` and
  line 58 to `s_lock()`, the C's own values for a build directory directly
  under the source root, because they appear in the text of the stuck-lock
  PANIC; another build layout prints another path in the C and not in the
  Rust. The CRC-32C twin always calls through `pg_comp_crc32c` where the C
  inlines for constant lengths: same value, and only this machine's branch
  (`USE_ARMV8_CRC32C`) has been compiled.

- **A padding byte in the hardcoded catalog descriptors.**
  `FormData_pg_attribute` has one padding byte (offset 93). `relcache.rs`
  builds its `Desc_pg_*` arrays from constants generated by `build.rs`;
  `formrdesc` copies the byte into the relation descriptor and
  `write_relcache_init_file` writes it to `pg_internal.init`. In C a
  static initialiser's padding is zero; Rust does not promise that, though
  the compiler emits zeros today (the reviewer checked how). The byte
  cannot reach a client or a data page: nothing compares or stores these
  structs whole. Not fixed.
- **`%llu` and translated messages.** RULES.md section 7 writes the C's
  `PRIu64`/`PRId64` in message formats as `%llu`/`%lld`. gettext looks a
  message up by its format text, and on Linux the C's text has `%lu`, so in
  a build with NLS (translations) the ported messages that contain a 64-bit
  format would come out untranslated there. No test build here has NLS on.
  Found in review (2026-12-02), not fixed: it needs the format text to follow
  the platform, a change to the `printf.rs` macros.
- **`wipe_mem` and the optimizer.** rustc's LLVM deleted the `memset` of
  the `wipe_mem` twin wherever a `free()` followed it (dead store before
  free), so freed blocks of `bump.rs` and `slab.rs` were not clobbered with
  0x7F as `CLOBBER_FREED_MEMORY` promises; the C compiler keeps the store.
  No test saw it (only a read of freed memory would). Since the set-2 commit
  the twin ends with `core::hint::black_box(ptr)`, and the disassembly of
  `BumpReset`, `AllocSetReset`, `GenerationReset` and `SlabReset` shows the
  `memset` before each `free` again. The same could happen to any other
  store the C makes just before `free()`; none is known.
- Compile-time checks against format macros built on `PRId64`/`PRIx64`
  (`INT64_FORMAT`, `DSA_POINTER_FORMAT`...) must accept both spellings:
  `ll` on macOS, `l` in glibc. Two ports asserted the macOS spelling only
  (`dsa.rs`, which broke the Linux build of one pushed commit, and
  `miscinit.rs`, caught in review). New briefs say so.
- `regc_locale.c` (19.0, upstream): a failed allocation inside
  `cclasscvec` under `REG_ICASE` with a `[:class:]` crashes the regex
  compile (found by the `regc_color.c` porter's allocation-failure
  injection; pristine C and Rust crash at the same allocation).
- `freepage.c` (19.0, upstream) fails its own check under the developer
  symbol `FPM_EXTRA_ASSERTS` (`fpm->free_pages == sum_free_pages(fpm)`, in
  4 of the porter's 16 random runs of the pristine C); the Rust fails the
  same assertion at the same operation. No build defines the symbol.
- `bump.c` (19.0, upstream) does not compile with
  `RANDOMIZE_ALLOCATED_MEMORY` and without assertions (`BumpAllocLarge` names
  `chunk`, declared only under `MEMORY_CONTEXT_CHECKING`); `bump.rs` fails
  the same way, on purpose.
- `MemoryContextSizeFailure` and other `pg_noreturn` functions defined in
  Rust have the return type `()` because the bindings declare them so; the
  bodies never return.
- `ts_parse.c` (19.0, upstream) compares against a freed pointer: after a
  multi-word dictionary such as a thesaurus gives up because the next token
  has no mapping for it (`LexizeExec`, the `!dictExists` fallback),
  `ld->lastRes` keeps pointing at a `ParsedLex` that is freed soon after,
  and a later failed multi-word attempt calls `moveToWaste(ld, lastRes)`,
  which compares queue entries with that address. Whether a later word is
  kept or dropped then depends on whether `palloc` handed the same chunk
  out again: with a thesaurus `one : 1`, `one two : 12`, `three four : 34`
  over `simple`, `to_tsvector('one 2 three foo')` loses `foo` and
  `'one 2 x y three foo'` keeps it. The port reproduces this only because
  it and every port around it (the parser, the dictionaries, `str_tolower`)
  make the same `palloc`/`pfree` calls with the same sizes in the same
  order as the C; the reviewer listed them, and 392 lines of such queries
  were identical between the oracle and the tree with all of `tsearch`
  in Rust except `spell.c`. A port that adds or drops an allocation on
  that path would change these results. A candidate for an upstream report.
- The `st_sort!` twin of `lib/sort_template.h`: inside an `ST_COMPARE`
  expression the names `do_compare`, `med3`, `swap`, `swapn`, `do_swap` and
  `do_check_for_interrupts` are the macro's own helper functions, so a
  caller's expression must not call functions of its own with those names.

- Bindgen does not see the C compiler flags of the build: `build.rs` passes
  it the include paths and the dependency flags, not Meson's `c_args` or
  `CPPFLAGS`. A symbol that someone defines on the command line
  (`-Dc_args=-DUSE_VALGRIND`, `-DMEMORY_CONTEXT_CHECKING`...) therefore
  reaches the C and not the Rust, silently: with `MEMORY_CONTEXT_CHECKING`
  the two would disagree about the size of `MemoryChunk`. Symbols defined
  in `pg_config.h` or by editing `pg_config_manual.h` are seen
  (`CONFIG_CFGS`, `MANUAL_CFGS`). To do: pass the `c_args` from
  `meson-info/intro-buildoptions.json` to bindgen, or add a C-side size
  check of `MemoryChunk` against the Rust value (found by the reviewer of
  the first `utils/mmgr` files).
- Pristine 19.0 `slab.c` fails `Assert(dlist_is_empty(blocklist))` in
  `SlabAllocFromNewBlock` when a block holds exactly one chunk and a
  second block is needed; the port asserts in the same place. A candidate
  for an upstream report.

- A candidate for an upstream report, found by the side-by-side test of
  `copyto.c` (2026-12-02) and confirmed by its reviewer: COPY TO in text
  or CSV format with `ENCODING 'GBK'` or `'JOHAB'` reads past the end of a
  value (or header column name) whose converted form ends in a lead byte
  with no trail byte: 0x80 in GBK, which is how the conversion writes
  U+20AC, and 0x8F in JOHAB, the lead byte of 112 Hangul syllables such as
  U+B028. `pg_encoding_mblen` says two or three bytes, the
  `encoding_embeds_ascii` loops of `CopyAttributeOutText` and
  `CopyAttributeOutCSV` step over the terminating NUL, and whatever
  follows in memory is escaped and sent until a NUL is met. In the middle
  of a string the same mis-step swallows the next byte, so a backslash or
  delimiter after such a character is not escaped. `copyto.rs` does the
  same reads and writes, as 19.0 does; a comment there says so.

- DECIDED 2026-12-06, exemption granted (`port/DECISIONS.md`, 8;
  `compat/EXEMPTIONS.md`); the question as it stood: the file name and line in the text of the
  PANIC "stuck spinlock detected at %s, %s:%d". `LockBufHdr()` and
  `WaitBufHdrUnlocked()` (bufmgr.c) set up their spin delay with
  `init_local_spin_delay()`, which records `__FILE__`, `__LINE__` and
  `__func__` of the C; if the buffer header spinlock stays stuck (about a
  thousand delays, minutes), `s_lock_stuck()` puts them in the message
  text, which the client sees. The Rust twin `init_local_spin_delay!`
  records the Rust file and line, as `ereport!` does for the error
  fields F and L, which compat/EXEMPTIONS.md already exempts; the
  function name is the C's. No test can reach it. `lwlock.c` and
  `s_lock.c`, being ported, will add more such sites. Asked for: one row
  in compat/EXEMPTIONS.md (`b3-review.md` section 1 has a wording), or
  the instruction to hard-code the C's file names and line numbers.

- DECIDED 2026-12-06, exemption granted (`port/DECISIONS.md`, 8;
  `compat/EXEMPTIONS.md`); the question as it stood: what the WAL summarizer carries over an
  error. `WalSummarizerMain` (walsummarizer.c) writes `switch_lsn`,
  `num_descendant_tlis` and `descendant_tlis` in its loop and reads them
  again after an error has longjmp'ed back to its `sigsetjmp()`; they are
  not `volatile`, so C does not define their value there. The oracle
  (19.0 built by Apple clang at -O2, arm64) stores their initial values
  again on every path out of `sigsetjmp()` (0x1002c2d48 to 0x1002c2d90 in
  its `WalSummarizerMain`), so after an error it has no switch point: on
  a timeline that has become historic it reads the timeline history
  again, logs the DEBUG1 message "switch point from TLI %u to TLI %u is
  at %X/%08X" again and leaks the old array (a few bytes per error). A
  compiler that keeps such locals in memory, as GCC does for anything
  live across a `setjmp`, carries the last values stored (this was not
  checked on a GCC binary). `walsummarizer.rs` keeps the last values
  stored, as port/RULES.md section 7 ("Locals", rule 6) rules, and so
  differs from the oracle in exactly that message and that leak. No test
  reaches it. The porter had first written the oracle's behaviour (three
  assignments at the top of the code after the block); the integrator
  removed them at the merge, following RULES. Asked for: an entry in
  compat/EXEMPTIONS.md, or the instruction to follow the macOS binary
  instead (`pm4-review.md` section 3 has the disassembly).

- An observation outside the port, from the test of `md.c` (`e6c.md`):
  on macOS, file I/O with `F_NOCACHE` (what `debug_io_direct` turns on
  there) while the process's 4 kB-aligned I/O buffers lie inside ordinary
  malloc'd memory, sharing 16 kB pages with other data, ended several
  times with bytes zeroed outside any buffer, from the start of the
  buffer's memory page up to the buffer. The pristine 19.0 `md.c` alone
  showed it; no store by user code was caught by guard pages; a
  standalone program did not reproduce it; the kernel mechanism is not
  identified. Whether a real server run with `debug_io_direct` on macOS
  is exposed was not checked.

- OpenSSL: `be-secure-openssl.rs` and the twins in
  `src/pg_sys/include/openssl/` are written for the OpenSSL 3 headers
  (3.5.9 on both build platforms) and refuse to compile against 1.1.1,
  LibreSSL or 4.x (`opensslv.rs`). The OpenSSL constants whose C type
  bindgen loses (`SSL_OP_*`, the `ERR_SYSTEM_*` masks) are converted where
  they are used, not through typed twins, and `const-audit.py` does not
  read the OpenSSL headers: the next file that uses them must convert
  them too or add the twins (`ssl1-review.md` sections 3 and 4).

- DECIDED 2026-12-06, exemption granted (`port/DECISIONS.md`, 8;
  `compat/EXEMPTIONS.md`); the question as it stood: the depth at which a stack-depth check fires.
  A ported recursive function has frames of a different size from the C's,
  so `check_stack_depth()`/`stack_is_too_deep()` trips at a different
  nesting depth: `pg_regcomp` on N nested groups gives "regular expression
  is too complex" from 19.0 for N above about 26,000 and from the Rust
  `regcomp.rs` above about 30,000 (both at -O2; measured by the porter).
  The limit already differs between C builds (optimisation level, compiler,
  `max_stack_depth`), no regression test depends on it, and it cannot be
  made equal in a port; but `compat/EXEMPTIONS.md` does not list it, so as
  the rules stand it is a difference. Every recursive port has it
  (`ruleutils.c`, `jsonfuncs.c`, the parser of `tsquery`...). Proposed: an
  exemption for "the recursion depth at which stack-depth checks fire".
  Nobody has measured the debug/cassert profile, where Rust frames may be
  LARGER than the C's and something 19.0 accepts could fail here.
  2026-12-02: it stopped the gate for the first time. `select
  infinite_recurse()` gave a shorter error context than the oracle after
  `execMain.c` was ported, because rustc kept `ExecutePlan` out of line
  (64 more bytes per level, the limit reached 6% sooner). Inlining it
  restored equality. The replay compares that context in full, so the
  next port on that cycle (`execExprInterp.c`, `execTuples.c`, the
  portal code in phase D) can do it again; the exemption would end that.
  It did, the same day: `execExprInterp.rs` (reviewed, and passing all
  243 regression tests) had a 192-byte frame in `ExecInterpExpr` against
  the C's 176, and was kept out of one commit for that alone. Its porter
  then made the frame equal with `#[inline(never)]` on two step functions
  (one of them against what clang does, to give back the 8 bytes the
  `match` dispatch's jump-table register costs), and it landed. The
  release profile (no assertions) still has the larger frame; there is no
  oracle without assertions to compare it with.
  A third time, also 2026-12-02, with the first `tcop` files: this time
  the frames were under the recursion, not in it. rustc inlined
  `BackendInitialize` (a 1 kB host-name buffer) into `BackendMain`, 1.5 kB
  more stack under every statement, three recursion levels fewer;
  `#[inline(never)]` cured that. What cannot be cured by tuning: a
  `PG_TRY` in Rust costs two extra frames (`pg_rust_try()` and the body
  closure), so `PortalRun` now uses 208 bytes more than in C. The test
  passes because the last recursion level happens to leave that much
  free. `PostgresMain` will get the same extra frames for its `sigsetjmp`
  block. So equality of this depth now rests on a margin of less than one
  level (about 513 bytes), and the decision on the exemption is close to
  forced: without it, the next such port may need bytes taken back from
  other frames by hand, with no end in sight.

## Working agreements with the owner

- Work down the queue without asking for a go-ahead per segment; small
  chunks, tested in between; commit after every wave.
- Sub-agents on Claude Opus 5.5 at high effort; the main session
  orchestrates only (see "Models" above). At most eight sub-agents at a time (owner, 2026-12-01).
- Commits are signed where the owner's key is set up. On the second machine
  (no signing key) the owner allowed unsigned commits on 2026-11-30.
  Sub-agents never commit either way.
- Push after every stage, once the gate has passed on the commit:
  `git push origin main` (owner, 2026-12-01; before that, only when
  asked; until 2026-12-14 also to `phase-a`). Never force.
- A porter plants five to ten deliberate mistakes in its port to show that
  its test can see one, never more (owner, 2026-12-01: the 20 to 50 that
  briefs asked for until then cost too much time). Every brief says so.
- Port in a rolling pipeline, and build and test once per batch (owner,
  2026-12-01; `port/PROCESS.md`, integrator step 6). A slot that frees is
  refilled at once: porter, then that port's reviewer, then the next
  porter. Reviewed files wait in the index; when five to eight are waiting
  the integrator lands them together and does the one build and gate run,
  then commits and pushes. Before this the work went in closed sets (two
  of them: the slots were idle about 45% of the time in the second).
- Eight slots, not more: the machine has eight cores (owner, 2026-12-01,
  when asked about sixteen).
- The side-by-side comparison with the C is only for code where a slip is
  silent (`TEST: side by side` in the brief; the list is in
  `port/PROCESS.md`, "Porter: one file"); every other job is `TEST: none`:
  the porter writes, rereads with script checks, the reviewer reads, the
  gate tests (owner, 2026-12-01, to raise the pace: until then every
  porter built a side-by-side harness, about half its time). Jobs are
  3,000 to 4,000 lines, briefs are short, large files are split into
  parallel pieces. No porter builds a scratch server or runs the
  regression suite.
- Explain testing jargon the first time it is used.
- A difference from 19.0 is a bug even when the new behaviour looks better.
