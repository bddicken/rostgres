# Continuing the port: instructions for a new session

Written 2026-12-02 by the session that ran the port from 163 to 309 files,
for a fresh session that has none of its history. Read `CLAUDE.md` first,
then this file from top to bottom, then `port/RULES.md` (binding for every
port). `port/PROCESS.md` has the porter's and the reviewer's duties in full;
`port/HANDOFF.md` keeps the history, the machine set-up and the list of open
items. Where this file and those two disagree about how the work is run,
this file is the newer one and wins.

Section 3 is the state at the handoff and goes stale: update it at every
commit (step 9 of section 5), so that the next session can start from it too.

## 1. What this is

Oxigres is PostgreSQL 19.0 being ported to Rust in place. The repository is
a fork of Postgres in which one C file at a time is replaced by a Rust file
next to it (`foo.c` becomes `foo.rs`). The Rust is compiled into a static
library that Meson links into the `postgres` binary, and every ported
function keeps its C name and signature, so the C that is left calls it
without knowing. Every commit is a complete, working Postgres.

The bar: a client, a data directory or a replica must not be able to tell
this server from 19.0. A difference from 19.0 is a bug, even where the new
behaviour looks better; improvements come after the port. The only allowed
differences are listed in `compat/EXEMPTIONS.md`.

The order of work is `port/queue.tsv`: 454 segments (groups of a few files)
in seven phases, leaves first. `python3 port/tools/queue.py` prints the
totals, `python3 port/tools/queue.py --next` the next segment, and
`awk -F'\t' '$7=="todo"' port/queue.tsv` everything not started. What each
file's port was compared against, and what was never run, is in the notes
column of `port/ledger.tsv`.

Words used below:

- **Oracle**: a pristine 19.0 source tree, build and install under
  `.oracle/`, never edited. Every comparison is against it.
- **Twin**: the hand-written Rust version of a C macro or inline function,
  under `src/pg_sys/include/` in a file named after the header.
- **Tree id**: what `git add -A && git write-tree` prints. Sub-agents hand
  their work back as a tree id and never commit. The trees are unreferenced
  git objects in this repository, so do not run `git gc --prune=now`.
- **The gate**: `port/tools/gate.sh`, every check a commit must pass
  (section 5, step 7).
- **Side-by-side test**: a harness that calls the C function and its Rust
  port on the same inputs and compares the results. Only used for code
  where a slip is silent (section 4).

## 2. The owner's standing instructions

These were given in so many words and hold until the owner changes them.

1. Keep going down the queue until the job is finished, without asking for
   a go-ahead per file or per batch. **Since 2026-12-06 the integrator
   makes the decisions that were the owner's** (section 8), and logs each
   one in `port/DECISIONS.md` BEFORE acting on it, for a report to the
   owner when the job is done. The owner's words: "Go ahead and do it.
   The things pending on my decisions, you decide, but log the decision
   so you can report them to me when the rewrite is done". This does not
   lift a safety rule (no force-push, `.oracle/` is never edited, no
   `kill -9`: the one stuck server was killed on the owner's word, once).
2. The main session (Claude Fable) only orchestrates: it picks the files,
   writes the briefs, merges, runs the gate, commits and pushes. Every
   porter and every reviewer is a sub-agent on **Claude Opus 5.5 at high
   effort**. The main session does not port or review files itself, and
   does not switch a sub-agent to another model when Opus is unavailable.
   Small fixes that a reviewer spelled out are applied by the main session
   at the merge.
3. **At most eight sub-agents at a time**, porters and reviewers together
   (the machine has eight cores). Not more, even if it would be faster.
   The owner again on 2026-12-03, seeing eight porters beside a gate run
   and a Linux check (load average 13 to 19): "4 to 8 should be the
   maximum" on this Mac. So: never above eight; about six while a gate
   or the Linux check runs (do not refill a freed slot above that); four
   is fine when the machine is busy.
4. **Rolling pipeline.** A slot that frees is refilled at once: when a
   porter reports, start that port's reviewer; when a reviewer reports,
   start the next porter. Reviewed ports wait; they are merged, built and
   tested together, one gate run per batch of about four to eight jobs.
5. **Side-by-side tests only for risky code** (`TEST: side by side` in the
   brief; section 4 says what counts). Every other job is `TEST: none`: the
   porter writes, rereads and checks by script; a separate reviewer reads
   every function; the gate is the first time the code runs. Where a brief
   does ask for a side-by-side test, the porter plants five to ten
   deliberate mistakes to show the test can see one, never more.
6. Jobs of 3,000 to 4,000 lines of C or more per porter, short briefs, big
   files split into parts.
7. **Push after every gated commit** to `origin/phase-a` and, as a
   fast-forward, to `origin/main`: `git fetch origin`, then
   `git push origin phase-a phase-a:main`. Never force. The owner merges
   pull requests into `main` on GitHub: if `origin/main` has moved, merge
   it into `phase-a` first, run fmt, clippy and `compat/run-behavior.sh`
   again, then push.
8. Commits are unsigned on this machine (no signing key; the owner allowed
   it). Sub-agents never commit.
9. Be honest about what is tested. When the owner asks how well something
   is tested, say what was run and what rests on reading alone.
10. Explain testing and tooling jargon the first time it is used in a
    message to the owner. Report pace in files and lines, not adjectives.

## 3. State at the handoff

Update this section at every commit.

**Branch and commit.** Work is on `phase-a`; `main` is the same commit. The
last commit landed 5 shared files of `src/common` (`jsonapi.c`,
`parse_manifest.c`, `wchar.c`, `encnames.c`, `saslprep.c`). The one
before it landed 2 files, `pl_comp.c` and `pl_funcs.c` of `plpgsql`
(only `pl_exec.c` is still C there). The one before that landed 25
files, the first ones that frontend programs
compile too (the C file stays for them: `port/RULES.md` section 13,
`port/shared-c.tsv`, `port/tools/shared-c-check.py`, `land.py
--shared`): the 22 of `access/rmgrdesc`, `xlogstats.c`,
`common/percentrepl.c`, `port/quotes.c`. The one before it landed 8
files: the four backend files that only Linux
compiles (`posix_sema.c`, `method_io_uring.c`, the two GSSAPI files of
`libpq`), `pgoutput.c`, `libpqwalreceiver.c`, `pgrepack.c` and
`dict_snowball.c` (the last four as loadable modules). The one before
ported no file: it gave the Rust on Linux the C library the
C sees (`port/DECISIONS.md`, 10; `port/tools/libc-symbols.py`). The one
before that landed 2 files, `pl_handler.c` and `pl_scanner.c` of
`src/pl/plpgsql/src` (`plpgsql` is now a module that is part Rust, and
Rust's checks are on in every module: RULES section 12, "The Rust
runtime in a module"); the one before it 15: the five node-support
files of `nodes` (`gen_node_support.pl` writes Rust now) and the last
nine conversion modules; before that `utils/error/elog.c`; and before
that
twelve encoding-conversion modules (the
first LOADABLE MODULES built from Rust: `port/RULES.md` section 12) and
`utils/misc/guc_tables.c` (the first file that includes GENERATOR
output: RULES section 4):
**871 of 903 C files** are Rust, 98.4% of the lines (the total went
901, 902, 906, back to 901 and then to 903 when `keywords.c` and
`qsort_arg.c` began to count as files of their own: `guc_tables.c` and the four Linux-only
files were never counted, and five files that are not the server's,
`zic.c` and four frontend-only ones, have left the count; "What the
ledger calls not-built", below). Before those commits, **every file that
could be ported without a decision of the owner's is now ported**: read
the end of this paragraph before starting anything. **Phase D is done**: `commands`,
`tcop`, `libpq`, `postmaster`, `main` and `bootstrap` have no C left that
this build compiles: what remains there is the two GSSAPI files of
`libpq`, which are not built here, and the bootstrap grammar and scanner,
which stay generated C until phase F. Phase A is done except the
loadable encoding-conversion modules (A069 to A073); phase B is done except
`elog.c` and the node-support files (section 8); phase C (planner and
executor, 126 files, 213,595 lines) is done except the five files of
`pl/plpgsql` (C071 to C074), which are skipped: PL/pgSQL is a loadable
module, and the build cannot produce one from Rust yet (section 8, the
same open decision as A069 to A073). Phase D (commands, connections,
postmaster: 97 files, 165,725 lines) is done. Phase E (storage, access
methods, WAL, replication: 257 files, 289,662 lines) has its 28 crates in
the tree and 231 files landed (all of `storage` except
`aio/method_io_uring.c`, which only Linux builds and which stays C;
`access/common`, `index`, `table`, `tablesample`, `sequence`, `brin`,
`hash`, `gist`, `spgist`, `gin`, `nbtree`, `heap`; twenty-three files of
`access/transam`, all of `backup`, twenty-four of
`replication`); no file is with a porter. After E come F and G in the
queue, and there
the work that needs no decision of the owner's ends: `jit.c` (F001) and
`pgtz.c` with `strftime.c` (G001) are landed; what is left of F and G
is `dict_snowball.c` (a loadable module), `localtime.c` (also compiled
into `initdb`), `zic.c` (a program of its own) and all of `src/common`
and `src/port` (72 files: every one is also compiled for the frontend
programs). `logical/worker.c` landed on 2026-12-06 (760 files), and
EVERY remaining file of the queue (135 files, 70,973 lines) waits on
one of the decisions of section 8: 97 files that frontend programs also
compile, 31 that belong to loadable modules, `elog.c` and the five
node-support files, and `zic.c`. The owner was told so on 2026-12-06.
(The commit of `worker.c` said 138 files and 34 module files. That was
wrong by three: `wstrcmp.c`, `wstrncmp.c` and `stringinfo_mb.c` of
`utils/mb` are plain backend files that the queue had grouped with the
conversion modules in A069 and A071, and they were skipped with them.
A census of what the build still compiles found them: `ninja -C build
-t compdb` gives every C file with the target that takes it; compare it
with the ledger whenever a status report says "nothing is left".)
**That stop ended the same day:** the owner handed those decisions to
the integrator (section 2, item 1), and `port/DECISIONS.md` has them.
In short: the server gets Rust for the files that frontend programs
also compile, and the C file stays for those programs (93 files of the
queue and two outside it; `port/shared-c.tsv` once the first job has
landed); loadable modules are built from Rust, a crate per module (31
files); `elog.c` is ported; the generators of the node-support files
and of `guc_tables.c` emit Rust; seven files that only the Linux build
compiles into the server are ported in the container (decision 14: a
census of the LINUX build found them; make it whenever "nothing is
left" is about to be said); `zic.c` and four frontend-only files of
`src/common` stay C. The jobs are in `.git/oxigres-reports/threads.txt`.

Fully ported directories: `lib`, `utils/adt`, `utils/sort`, `utils/hash`,
`utils/mmgr`, `utils/fmgr`, `utils/resowner`, `utils/cache`, `utils/time`,
`utils/init`, `utils/activity`, `regex`, `tsearch`, `rewrite`, `parser`
(the scanner and grammar stay generated C until phase F), `catalog`,
`partitioning`, `statistics`, `tcop`, `postmaster`, `commands`, `main`,
`bootstrap`, `storage/page`, `storage/freespace`, `storage/sync`,
`storage/buffer`, `storage/file`, `storage/large_object`,
`storage/lmgr`, `storage/smgr`, `storage/ipc`, `access/index`,
`access/common`, `access/table`, `access/tablesample`, `access/sequence`,
`access/brin`, `access/hash`, `access/gist`, `access/spgist`,
`access/gin`, `access/nbtree`, `backup`,
`optimizer/prep`, `optimizer/util`,
`optimizer/path`, `optimizer/plan`, `executor`, `foreign`,
`optimizer/geqo` (its seven files whose whole content is
compiled out stay C and stay in `meson.build`: `geqo_cx.c`, `geqo_misc.c`,
`geqo_mutation.c`, `geqo_ox1.c`, `geqo_ox2.c`, `geqo_pmx.c`, `geqo_px.c`;
"not-built" in the ledger).

**What the ledger calls "not-built".** The status means "the
baseline coverage run has no line for this file". For most such files
that is because this configuration does not compile them (other
platforms, GSSAPI, LLVM). But 18 of them ARE compiled here and have no
executable line of their own, and the queue, made from the ledger,
never listed them. As of this commit:

- ported now: `utils/init/globals.c` (variables only),
  `access/transam/twophase_rmgr.c` (four callback tables) and
  `utils/sort/qsort_interruptible.c` (all its code comes from
  `lib/sort_template.h`);
- **`utils/misc/guc_tables.c`** (812 lines: the option tables of the
  enum settings, the variables behind many settings, and the table of
  all settings, which it includes from `guc_tables.inc.c`, generated
  from `guc_parameters.dat` by `gen_guc_tables.pl`): still C. Porting
  it means that script emitting Rust; that is a decision of the owner's
  (section 8);
- empty in this configuration, and so they stay C and stay in
  `meson.build`, like the seven of `optimizer/geqo`: `port/atomics.c`
  (only without native 64-bit atomics), `utils/mmgr/memdebug.c` (only
  with `RANDOMIZE_ALLOCATED_MEMORY`),
  `storage/aio/method_io_uring.c` (only with liburing);
- compiled for frontend programs too, so they wait with the other 97
  (section 8): `src/common/keywords.c`, `src/port/qsort_arg.c`,
  `src/port/pg_cpu_x86.c`, `src/port/pg_popcount_x86.c` (the last two
  empty on arm64).

**Test results on that commit.** The gate (run as `gate-loaded.sh`:
section 6, "Too much load") passed: 378 upstream test suites OK, 0
failed, 18 skipped; the wire-level replay of the regression suite
identical to the oracle over 586 recordings and 309,177 protocol
messages; the behavior suite 157 tests and 152,799 steps identical; in
one run of 12 minutes beside four porters; the Linux check then took
8 minutes. After it, in the container, on this tree and on pristine
19.0 (volume `oxigres-build-3862720101`): `postgres --describe-config`
is IDENTICAL (it differed in two lines before this commit); a server
with `io_max_combine_limit = 128` accepts `SET work_mem =
'0b10000000'` and `'0b101'::xid`, and the cube roots of 200,000 values
hash the same; `port/tools/libc-symbols.py` finds every difference in
imported C library symbols explained (`port/libc-symbols.tsv`). Run
that script after the Linux check of every commit that adds calls of C
library functions (`session-tools/gnu-linux.sh` has the other cases).
For the commit before, `port/tools/module-symbols.sh`, run in the
container on its build, passed for all 22 modules (there it compares each module
with its `exports.txt` and looks for Rust runtime symbols left
undefined; no 19.0 module is laid out there to compare with). The
commit before needed two tries on Linux: the first was killed while
compiling `pg_sys`, because the Docker virtual machine (5.8 GB) ran out
of memory while a porter's container was building in it (section 6,
"The Docker VM's memory"). For `elog.c` three things were also RUN in the container,
on this tree and on pristine 19.0, with the same output: `postgres -D
/nonexistent` and two more start-up failures (`write_stderr` with
arguments and `%m`), and a server with `log_destination =
'syslog,stderr'` and the logging collector through an ERROR, a long
WARNING, a FATAL and a stop (the script is in the commit message's
terms; `.git/oxigres-reports/session-tools/elog-linux.sh`). The gate has two new steps since this
commit: it makes ninja write the generated Rust before clippy runs, and
`port/tools/module-symbols.sh` compares each module built from Rust
with its `exports.txt` and with the 19.0 module.

**The model's rate limit.** On 2026-12-04, with five porters and
reviewers beside them, four porters failed at once with "429 ... All
credentials for model claude-opus-5-5 are cooling down". Nothing was
lost: a failed porter's thread keeps its context, and its worktree and
scratch directory stay; `t3_thread_send` on its thread id (mode `auto`)
with "continue where you left off; check the state of your files, logs
and servers first" resumes it. But nothing wakes the integrator when
the limit lifts: the porters stood idle for about two hours until the
session was next given a turn. Four porters plus reviewers has not hit
that limit.
There is a second, longer limit. On 2026-12-04 at about 17:30 all four
porters failed within half an hour with "429 ... This request would
exceed your account's rate limit ... (reset after 28h...)": the
account's allowance for the model was used up, and the reset was more
than a day away. Again nothing was lost and nothing woke the
integrator: the porters stood idle for thirty hours, until the owner
gave the session a turn on 2026-12-05 at 23:18, an hour after the
reset. They were resumed the same way. Their test servers had kept
running all that time; a resumed porter is told to look at its files,
logs and servers first and to rerun whatever was cut off. Running
fewer agents does not avoid this limit, it only spreads the same work
over more hours; when it is reached, say so to the owner, with the
time of the reset.
Hold the sub-agents that build and test at 4 or 5 while a gate runs
(reviewers only read and cost little), and do not run a gate and a
Linux check together beside more than three or four of them: the load
average reached 43 on 8 cores that way. `gate-then-linux.sh NN` in
`.git/oxigres-reports/session-tools/` runs the gate and then, if it
passed, the Linux check, one after the other.
**Binding self-checks.** All 38 checks of `port/tests/pg_sys-checks.sh`
(RULES section 11.2) have passed since `034ccddbae` added
`errdetail_log_plural!` to `elog.rs`: in three pieces on three trees,
because a whole run does not finish under load (the harness stops it).
The copy that keeps its build directory and takes a range is
`.git/oxigres-reports/session-tools/pgsys-chunk.sh`
(`FIRST=23 LAST=38 sh pgsys-chunk.sh`). **Never run it while merging**:
its check 23 failed once because the bindings were compiled from a
half-merged `src/pg_sys`, and a "reject" check passes for any compile
error, so a run across a merge proves nothing.

**Linux.** This commit's tree was run through the Linux check **before**
it was committed (the staged tree put into the Linux worktree with `git
read-tree -u --reset <tree>`), after its gate, not beside it; so were the
twenty-seven commits before it. Two ports of this stretch have a C-variadic
function that hands its `va_list` on (`port/RULES.md`, sections 3 and
4), and no suite reaches either, so each got a check of its own in the
Linux container, run on the pristine build's volume
(`oxigres-build-3862720101`) and on the tree's (`oxigres-build-2595755108`)
and compared: `session-tools/linux-walsummary.sh <volume>` (a damaged
WAL summary file; commit `ab1033a795`) and `session-tools/linux-manifest.sh
<volume>` (an incremental backup asked for with another cluster's
manifest; commit `f0dcf2f040`). Both gave the pristine build's messages. Of the
commits before it: `2b6f3f40f9` (`multixact.c`) was not run; `307e5c5cf2`
(the bindings read `<zstd.h>`; `xlogprefetcher.rs` has `USE_PREFETCH`
code), `8bb02c99bb` (`slru.c`, `clog.c`) and `fa256eb36e` were;
`ed2214ac6c` and `05ef16ed80` (nbtree files) were not; `bfa5966711` was,
because `rewriteheap.rs` works with files and the
`pg_popcount_masked` twin chooses its code by the
CPU: the expected result, 372
OK, 20 skipped, the six failures pristine 19.0 has in that container. Do
the same for every batch that adds Linux-only code or code that only
Linux runs. **Start it in a command of its own**: started in the same
shell command as a long build, it dies with that command when the
harness stops the command at its time limit (2026-12-03: found two hours
later, by the log's date). The check builds and tests; it does not run clippy, so
Linux-only code is never linted (`waiteventset.rs` has casts there that
clippy would call unnecessary), and it does not run the SSL suite.
`instr_time.rs` and `simd.rs` have x86-64-only code that has never been
compiled anywhere (the container is arm64); the AVX2 branch of
`checksum.rs` was type-checked for x86-64 once, by a cross `cargo check`.
**The Linux image has liburing**: `method_io_uring.c` is built there (the
ledger's "not-built" is the macOS view), and it stays C. Sub-agents use
the same image to compile Linux-only code of their ports, some of them
against the Linux check's own build volume, read-only.

**Pace.** With eight slots and `TEST: none`, the last full day landed about
140 files and 100,000 lines of C in eight batches. A gate run takes 20 to
40 minutes with eight sub-agents running beside it. A porter of 3,000 to
5,000 lines of planner C reports after one and a half to two and a half
hours, a reviewer after 20 to 40 minutes. The sub-agents' weekly usage
limit stopped all eight slots once (2026-12-02, 02:10 to 06:00).

**In flight when this was written** (2026-12-07, after the commit of
`xlogreader.c`, `snprintf.c` and 32 more shared files;
`.git/oxigres-reports/threads.txt` has every thread id, tree and
verdict, and a job that is not listed there as reported has to be
started again; a thread that the model's rate limit stopped is resumed
with `t3_thread_send`, mode `auto`: it happened to all eight on
2026-12-06).
EVERY remaining file (32, 17,705 lines) is with a porter or a reviewer;
nothing is left to start.
`plpgsql`: `pl_exec.c` (9,341 lines) was done in three parts on one
tree. All three are written (trees pinned `pe1`, `pe2`, `pe3`; `pe3` is
the whole file with the seam gone and the C removed); parts 1 and 2 are
reviewed "take" (`pe1-review.md`, `pe2-review.md`), part 3 is with a
reviewer (`pe3-review.md`, which is asked for the final merge notes).
The chain is taken with p1's tree
`7cd309340e2396eeb24720335d64ecf22ebef875` as the ancestor. At the
merge: `crate.rs` list, `elog.rs` twins (both blocks), the
`exports.txt` comment, the module's `meson.build` (no hand-written C is
left: an empty list); then the Linux check and the module's
side-by-side run (`agents/pe3/` in the session's scratch) on the merged
tree.
Shared files (30 left), each job on the tree
`76c7cb46bf33225b99485dcd14e440990dbd4bc8` (pinned `s1b-interim`),
taken with it as the ancestor (`take.py 76c7cb46... <tree>`, then
`postmerge.py`). With a reviewer: `c6` (ten files of `src/common`:
`exec.c`, `config_info.c`, `ip.c`, the SCRAM and OpenSSL hash files;
tree pinned `c6`; its `<sys/personality.h>` include is untested on
Linux until its batch's Linux check). With porters: `pt3` (twelve of
`src/port`), `pt2` (the CPU- and platform-chosen files of `src/port`
and the three only Linux compiles), `lt` (`localtime.c`).
What the merges of shared-file jobs need by hand, every time:
`manual_cfgs.h` loses one `#endif` in a union (it goes right after
x1's `IORING_SETUP_NO_MMAP` block, NOT at the end; count `#if` against
`#endif`); `libc.rs` blocks each need their own closing brace;
`src/common/crate.rs` keeps c4's two private `mod` lines after the
`pub mod` list (`postmerge.py` sorts them into it); `src/common/build.rs`
is one file that c2, c3 and c4 extended, each translator in a module of
its own. Review briefs follow `session-tools/shared-review-common.txt`
plus a short brief per job.
Trees pinned under `refs/oxigres/pending/`: `s1b-interim`, `pe1`,
`pe2`, `pe3`, `c6`.
What follows is how it is done when there is
work. A port tree that waits (reported, not merged) is pinned by a ref
under `refs/oxigres/pending/` (`git update-ref refs/oxigres/pending/<job>
<tree>`; delete the ref once the tree is merged and committed), so that
`git gc` cannot remove it. Every job below was told to write its
final report to a file in `/Users/bddicken/dev/oxigres/.git/oxigres-reports/`
(inside `.git`, so it is never committed), with `TREE:` and `BASE:` on the
first two lines. A new session collects from there (section 5, step 1).
The reports directory has the thread ids in `threads.txt`, with a running
log of what was started and what each review said. Base trees in use:
C = `1c8d9229a1d9d92560a8c85973889e6694a28c1d` (commit `4a4cb4283a`),
D = `1cb1c77fb2fd83a6fb9504a6aa049bdba13e215b` (commit `ae9ccfb23e`),
E = `fa8d2b66f96d9bab5a87e6de2dbbe141e9ae1641` (commit `d26366ca38`),
F = `d17363d85d337e526526756f4c4514da9d64d889` (commit `9ea18cf697`),
G = `8e1533f33df2b014916b345c42ba5fbe601c89b0` (commit `1695997a38`),
H = `599e6813855f62d504de2d416728e69d70055fb5` (commit `a13ab69f9c`),
I = `087945e32a917f6767a6e4950f649cc3d7fa3d9b` (commit `8ea99621d9`),
J = `59ddc4ce788f7a1760e151922097e91ed99570f6` (I plus the eight empty
phase D crates; never a commit of its own),
K = `96bd07a859ba2a0b292298494f5460b65f8bfc3b` (commit `d012c31375`),
L = `3a1ddc7a801338f5c94bb0dd42bfeb435ed9c341` (commit `b4ce949755`),
M = `36e8cb2084016c27ad422f7cb9782e7a7361a63a` (commit `c50329a67c`),
N = `e9bb12ae243ee495a0e0848bab74f9d4fe1eb246` (commit `aff6c7b954`),
O = `564b227dd9e2650d86372104862c111e33829486` (commit `3a9d7a460f`),
P = `4d643f4b559fe120a4f7d54a1eded5c592d56dca` (commit `1a3ed3fa8d`),
Q = `2ecc5c3e8caabf1582bee10efae404dcce2b935f` (commit `48e2ec9bb4`),
R = `64f745ba326b71c6e05a7d11cd113ef19af97a6e` (commit `d86a8c3af2`),
S = `7030587629c027f93f260c94f61f428e08e973bd` (commit `55722d611a`),
T = `cbbf5751bc620a333b3b67cad1e94511121c0642` (commit `c596ed1b20`),
U = `9c4e9e6fc69a71fbe28d7a9b09b9df96798685dc` (commit `30de606ee6`),
V = `9c02979ab671f3501160b161e4191f13d2516544` (U plus the 28 empty crates
of phase E; never a commit of its own: made by `mkcrates_e.py`, now in
`.git/oxigres-reports/session-tools/`, which can be run on any checkout),
W = `53ac6aa784322eac7897b0a906f14645a62ea5c7` (commit `ee3d482aaa`),
X = `7522e2cbf7c87fdb268936fd162de5745cc88a68` (commit `2fa75a5335`),
Y = `468bf3cf4aac0b350728d17bc7d8025038840912` (commit `41559fa477`),
Z = `00dc19cb34b3f744c79aa381e03ae8b3ae1d3858` (commit `b8eaf00ad3`),
AA = `2152884214f7e08581e63ff651a444296cd0fed6` (commit `fb06a2fcdf`),
AB = `ed4040633c9e9416538f8995ad6aa353010b8358` (AA plus the complete
twins of `access/nbtree.h` and `access/nbtxlog.h`, stage 1 of job e30;
never a commit of its own; pinned as `refs/oxigres/pending/AB`),
AC = `55b49d9532f072591a65de1542418362dbb96522` (commit `4f73076ed9`),
AD = `494d300bbf8dc10457c9e67335b9a045554e087c` (commit `bfa5966711`),
AE = `c14753a35ad4a7ddfc2bca146b7ed45525640dc0` (commit `05ef16ed80`),
AF = `7c0e1e0406cbcc6e229791d95866ee61cf7f56ef` (commit `fa256eb36e`),
AG = `f45279db4e9f7ddfb8c41bef1d40a06f9c45de7f` (commit `ed2214ac6c`),
AH = `3e632e2e3382506d557ba4458929fbb30b3d24f5` (commit `8bb02c99bb`),
AI = `b7d955d92298feb6462e85c402866ae64f087384` (commit `307e5c5cf2`),
AJ = `6226c35c06fac7514b14b9cf13dc444f8d569cb7` (commit `2b6f3f40f9`),
AK = `1f3070d97dbda312b2b45d0cb928c7899f4e4cb6` (commit `f0668ac3fa`),
AL = `42eeb36ea2e188b7ea4cdc9983b73268ad1688df` (commit `43c6134dae`),
AM = `f8b9ed32e9fdf11ba2da6a567a4722a7a60b9368` (commit `ab1033a795`),
AN = `870918149209474cc6af71a4c08203bf914005a9` (commit `f0dcf2f040`),
AO = `6fae3fab328060b79781e30817da54da2453a33c` (commit `478d8764f9`),
AP = `e537c6b833357361eaac50f6ea0dfbc8b761f8c2` (commit `d78c04f2b5`),
AQ = `715b0f50c9caa3392dfd1788d04f24986d9dd68a` (commit `bf5cc93608`),
AR = `0e9ea3632e87d2bf81e30f82685e57b84a5598d0` (commit `07c915c3b4`),
AS = `7068e5535f4205d7f4e9066faa453dd1fd745f3e` (commit `80b4967ce8`),
AT = `ef04688ab6143199a5fba154a73647a36040b607` (commit `51a4b3aec7`),
AU = `b68138fbdab5ecfecc9a387c6a843de503a8ad59` (commit `d18aac3188`),
AV = `f2e74c86f78aa42d11b4e8f7d809526c5c5741b5` (commit `4290726346`),
AW = `b6537acbbcda7f3c399a980f5a8c7993cefcc593` (commit `b99f13e63b`),
AX = `0ed483abf21e35a4e3eab93f8239a93f38a6feff` (commit `88ce61e7e1`),
AY = `c551b113f36f514e4cabdc2dbd725cc7073e1427` (commit `453edc7987`),
AZ = `1d4ceb65adb506c9ff3071f12d9d6c7dad5c7d96` (commit `19c2f07e1e`),
BA = `f26723a9e2d886fc300f12e2112b02ada31d9dc1` (commit `a8d964eb32`),
BB = `1e05868dd781caec5e6719fe7298d3d6a59ab493` (commit `9918efe41c`),
BC = `ee2908743bcc50c8b1744b256a1b90517324b6a0` (commit `08a7a20f1a`),
B3 = `7f124682bb6af007bcbc98710578e3712d847f93` (commit `10b7468546`, the
base of the jobs started after the owner's hand-over),
B64 = `cb19adb261bb8cba53cb35d6608d58eb9f86d279` (commit `127bef4636`),
B65 = `6985f479ab9388c792359bcef1179e5487ca083c` (commit `aaf63e440a`),
B66 = `e24af46f668b636c6106c0c2e5ff26745374d0f2` (commit `9e93bfba94`),
B67 = `3419dd8bbee8beec2322348466760586a1d44271` (commit `9aa6cd50a5`),
B68 = `cabc72c546d0945ede8e6e63bd70250d4a35c5a2` (commit `6c444fc7c4`),
B69 = `ae269bbf35e53c5307cd92cd6d73069062d306e5` (commit `d5feedc2ce`),
B70 = `e6999d7b461d7ddff68f85618f6a50f7728ed0f1` (commit `b357ad991e`),
B71 = `8687a4a6f1382fe005a4552167e0f2f7bdf5c00f` (commit `48b4f9fc5d`).
A porter started after this commit starts from this commit's tree
(`git rev-parse 'HEAD^{tree}'`).

| Job | Files | Base | State | Port tree | Report files |
|---|---|---|---|---|---|
| (none) | | | every file that needs no decision is landed | | |

Merge notes already known for these:

- Ports that append to the end of BLOCKLIST or of an allowlist in
  `src/pg_sys/build.rs`, or to the end of a twin file, conflict there
  with whatever landed since their base: keep both sides, the main
  line's first. **Then look at the braces**: two appended functions
  share their closing `}` line in the conflict, and a resolution that
  joins the two sides leaves the first function unclosed (batch 49:
  `xlog_internal.rs` did not parse; batch 48 had the same shape in
  `stringinfo.rs`).
- The lint before the gate: write cargo's output to a log file and test
  `$?` of cargo itself. A status printed after a pipe is the pipe's
  last command's, not cargo's (until batch 49 the "clippy exit" lines
  of this session were that; the empty output was what showed those
  batches clean).
- When a merge leaves a twin file in pieces (the `xlog.c` chain's
  `access/xlog_internal.rs`: three other ports had appended to it since
  the chain's base, and the three-way merge interleaved five conflict
  regions), do not resolve region by region: take the main line's file
  whole and append the chain's items the main line lacks, found by
  comparing the lists of defined names in the base, the main line and
  the chain's tree; then count every name once.
- An `errno` that differs after a call that SUCCEEDED on both sides is
  not a difference of the port until shown otherwise: with two copies
  run one after the other in one backend, the second runs on the heap
  the first freed into, and the macOS allocator can leave EINVAL behind
  in a `malloc` (`xlog.c`: five such in 1.49 million start-ups, each on
  the side that ran second, moving when the order was swapped;
  `e71.md`, section 11). The way to settle one: swap the side order,
  and record `errno` on entry to and return from every stand-in.
- A harness's stand-in can itself be wrong about 19.0, and then both
  sides agree on something the server never does: `worker.c` part 1's
  emulated transaction calls left the wrong memory context current
  after a commit; the reviewer found it by reading `xact.c`, not the
  harness. Ask reviewers to check what a test EMULATED against the real
  code, and prefer real callees wherever each side can have its own.
- A side-by-side harness shows only what its generator reaches. In
  `xlogrecovery.c` part 2 a planted `<` for `<=` at a timeline fork
  point was missed until inputs were put exactly on fork points, and
  part 1's harness never loaded or compared two of the file's statics.
  Ask each porter to put inputs ON every boundary and to list the
  statics its harness compares; ask each reviewer for a table of every
  boundary comparison beside the C's.
- When both sides of a merge added the SAME twin (byte for byte) at
  the end of a file, `take.py`'s three-way merge may already have
  joined the two copies into one and left only the lines around them
  in conflict (`heapam.c`'s merge, batch 52: four twins). After
  resolving, count the definitions of every name the reviewer listed
  as a duplicate (`grep -c "pub const NAME\b"` and the like, and its
  BLOCKLIST string): each must be there exactly once.
- A porter can be corrected in mid-work with `t3_thread_send` (mode
  `steer`): e52 was told that way to take shared `pg_sys` pieces from
  the port that landed before it, and its merge was clean.

- Every job adds `pub mod` lines to `src/backend/commands/crate.rs`: the
  conflict is resolved by taking the sorted union of both sides.
- Run `take.py` ONCE per port. It stages everything first, so a second
  run on a conflicted checkout stages the conflict markers and piles a
  second set on top (2026-12-02; the cure was `git reset --hard HEAD`,
  possible only because nothing else was in the checkout).
- Several jobs add the same twin to the same `pg_sys` file, each told to
  copy the others' where it could see them. Where a twin file conflicts,
  keep main's side whole and append only the items main lacks (take them
  from `git show "${T}:<file>"`); where git merges two copies of a twin
  without a conflict the build fails with "defined multiple times":
  `dedupfn.py` drops equal second copies and reports copies that differ
  (compare by hand, keep main's).
- **One directory, several porters, one header.** For `access/nbtree`
  the first porter (e30) wrote the complete twins of `nbtree.h` and
  `nbtxlog.h` first and handed that tree over (AB above); the other
  nbtree porters start from it, do not change those twins, and append
  what is missing at the end of the file under a comment `/* added by
  <job> */`. Merge e30 first; the others then merge as appends. The same
  form was used for the second half of `access/gin` on e27's twins (e28
  was told to apply the two twin changes e27's reviewer asked for, which
  the main line has too). The heap and transam porters each append to
  the shared twin files under their own `/* added by <job> */` line.
- The merge helpers of the session that wrote this are in
  `.git/oxigres-reports/session-tools/merge/` (not in git): `take1.sh
  <base> <tree>` (one `take.py`, then the standard resolutions; prints
  what is still conflicted), `shc.sh` (shows the conflict hunks),
  `fin.sh` (`postmerge.py`, `dedupfn.py`, the marker check, `git add
  -A`), `addfn.py F <tree>` (our side of a twin file plus the items only
  the port tree has). `addfn.py` loses the item after a `pub const`
  whose definition runs over two lines (it reads on to the next `}`):
  compare the names afterwards (`grep -c 'fn NAME'`), as was needed for
  `spgist_private.rs`. Next to them: `gate-loaded.sh` (the gate with 8
  test processes and a 600 s step timeout), `pgsys-chunk.sh`,
  `msg35.txt`/`upd35.py` and, in the scratchpad of this session until it
  is cleaned, `msg36.txt`/`upd36.py`: the last commit messages and the
  scripts that made these edits, as models.
- A porter's "clippy clean" can be stale (batch 37: `varsup.rs` had a
  `% 65536 == 0` that clippy's `manual_is_multiple_of` rejects, in the
  porter's own tree as well). The lint of the batch's crates before the
  gate catches it; the existing forms are `x.is_multiple_of(n)` under a
  comment quoting the C, or `#[allow(clippy::manual_is_multiple_of)]`.
- An unexplained difference in a porter's side-by-side run is not
  waved through on a reviewer's judgement alone. Batch 41: one index
  page differed once in e40's nbtree run and the bytes had not been
  kept. A tester (role `test`, the porter's harness copied, 45 minutes
  at most) ran the step 300 times per mode with page capture, C against
  Rust AND C against C; C against C showed the same difference at the
  same rate, which settled it. Tell porters to save both sides' bytes
  at every mismatch, and to run C against C whenever a difference does
  not repeat.
- A reviewer's replacement text is not compiled by the reviewer: lint
  the batch's crates (`cargo clippy -p pg_sys -p <crates>`) before the
  Linux check and the gate are started (batch 36: an initialiser the
  reviewer wrote was an unused assignment).

**Next in the queue**: what `python3 port/tools/queue.py --next` and
`port/DECISIONS.md` say; after the first five jobs, `src/common` and
`src/port` wait for job `s1`'s build rule, and `plpgsql`, `pgoutput`,
`libpqwalreceiver`, `pgrepack`, `dict_snowball` and the other ten
conversion procedures for job `m1`'s. The rest of this paragraph is the record
of how phase E's queue was worked: phase E (`python3 port/tools/queue.py`
lists its 126 segments): every file of `access/heap` is landed or
with a porter (`heapam.c` in three parts, one after the other), and so
`backup` is done; `replication` has twenty-four files landed and
nothing portable left
(next free test ports: 54970 and up). Not
started, in `access/transam`: nothing is left to start; what is still C
there is `xlogreader.c` and `xlogstats.c` (frontend programs compile
them: section 8) (how `xlog.c` was tested in parts, as two private WAL systems
in one module: its three reports),
then `backup`, `replication`. **Skip
E031 to E035** (`access/rmgrdesc`, 22 files) and, when they come up,
`access/transam/xlogreader.c` and `xlogstats.c`: frontend programs
compile those same C files (section 8).
Its 28 crates are in the tree from this commit on: a new phase E porter
starts from this commit's tree or a later one. Skip the
loadable modules of `replication` (`libpqwalreceiver/libpqwalreceiver.c`,
E112; `pgoutput/pgoutput.c`, E122; `pgrepack/pgrepack.c` in E108): the
build cannot make a loadable module from Rust yet (section 8).
`storage/aio/method_worker.c` and `replication/logical/slotsync.c` use the
`sigsetjmp()` twin. Several of the "model files" named in earlier briefs
for `access/common` do not exist yet: those files are phase E (E036 to
E040). The rule for tests in phase E is the current one (side by side for
on-disk and WAL formats, stored values and trap-prone arithmetic; `TEST:
none` otherwise) until the owner decides otherwise (section 8). Several
small files of one directory make one job of 3,000 to 4,500 lines.

## 4. Roles, briefs and tests

**Starting a sub-agent.** Use the T3 tool `delegate_task` (load it with
ToolSearch; call `orchestrator_capabilities` once before the first use):

- target `{"model": "claude-opus-5-5", "options": {"effort": "high"}}`,
  `mode: "async"`;
- a porter: `role: "implementation"`, `isolation: "worktree"`;
- a reviewer: `role: "review"`, `isolation: "shared"` (it only reads).

A finished sub-agent wakes the main session with its report; do not poll.
`task_status` reads a finished task's summary again, `t3_thread_read` reads
a thread, `t3_thread_send` (mode `auto`) continues one.

**Three real briefs are in `port/briefs/`**: `example-porter.md`,
`example-porter-side-by-side.md` and `example-reviewer.md`. Write new ones
in the same shape. They are deliberately short on procedure (the rules are
in the repository) and long on what is particular to the file.

A **porter brief** has these parts, in this order:

1. One paragraph: what Oxigres is and that a difference from the C is a bug.
2. **Your job**: the files with line counts and one line each on what they
   do; the crate (and, for a directory that has no crate yet, "create it
   exactly as `src/backend/rewrite/` is set up" for a one-level directory or
   "as `src/backend/utils/adt/`" for a two-level one, and whether other
   porters are creating the same crate at the same time); that the exported
   names must equal `nm -gU build/src/backend/postgres_lib.a.p/<dir>_<name>.c.o`
   (the object's name is the path under `src/backend` with `/` as `_`);
   "Do not touch the C files or the `meson.build` source list. Do not
   commit."
3. **Start**: `git read-tree -u --reset <tree id of the last gated commit>`
   (`git rev-parse 'HEAD^{tree}'` in the main checkout, when nothing is
   staged). A worktree starts from an older commit, so this line is needed.
4. **Rules**: `CLAUDE.md`, `port/RULES.md`, `port/PROCESS.md` section
   "Porter: one file".
5. **The test line**, copied from the examples: `TEST: none`, or which
   functions get a side-by-side harness.
6. **Conventions**: three to five finished ports that resemble the file
   ("model files"); grep before adding a twin; RULES section 7 on array
   indexing that can panic.
7. **Particular**: the functions of the file by name (get them with
   `grep -nE '^[a-zA-Z_][a-zA-Z0-9_]*\(' file.c`), grouped, with what must
   be exact in each group. Say that the brief may be wrong about names and
   the C is to be followed.
8. **Scratch**: a directory of its own under your scratchpad,
   `<scratchpad>/agents/<job name>/`, nothing in `/tmp`.
9. **Checks before reporting**: `cargo fmt --all --check`;
   `PG_BUILD_DIR=/Users/bddicken/dev/oxigres/build cargo clippy --quiet --offline --workspace -j2 -- -D warnings`;
   `python3 port/tools/const-audit.py`; the note that `PRId64` is `ll` on
   macOS and `l` on Linux.
10. "Do not end your turn while a build is running; your LAST message must
    be the full report", and that the same report goes to
    `/Users/bddicken/dev/oxigres/.git/oxigres-reports/<job>.md` with
    `TREE:` and `BASE:` on its first two lines.
11. **Report**: tree id; exported names against `nm`; every `pg_sys`
    addition; files touched to create a crate; private structs and statics;
    the script checks' results; where the C differed from the brief; where
    the porter is less than sure; that the ledger notes are written.

A **reviewer brief** has: the same opening; "READING review: change
nothing, commit nothing, build nothing heavy"; the files, base tree B and
port tree T, and how to read them (`git diff --stat B T`,
`git show "${T}:path"` with the braces, which zsh needs); "This port was NOT
tested side by side: read every function fully, do not sample, say which
functions you did not finish", with the file's branch coverage from
`port/ledger.tsv` (columns 5 and 6) so that the reviewer knows what no test
runs; the list of what to check with the most care (the porter's "less than
sure" items go in here, each with "say whether a rule needs another form
and give the text"); the new twins to read against their headers; and the
report format: differences, rule violations, merge notes against the main
checkout, functions read, a one-line verdict (take as is, take with listed
fixes and exact replacement text, or send back), also written to
`.git/oxigres-reports/<job>-review.md`.

**What gets `TEST: side by side`.** Code where a wrong result is stored or
sent and nothing fails: on-disk and wire formats (serialise and deserialise
functions, tuple and page layouts, WAL records), hash functions whose value
is stored, sort comparators of stored order, arithmetic on stored values
(numerics, timestamps), encoding conversion. Everything else is
`TEST: none`. Phase E (storage, access methods, WAL) is mostly the first
kind; whether its files all get side-by-side tests is an open question for
the owner (section 8).

**Sizing jobs.** One porter per 3,000 to 4,000 lines of C: several small
files of one directory together, or one large file. A file over about
5,000 lines is split in parts by function groups (`port/PROCESS.md`, "A
file in parts": the parts are done one after the other from one another's
trees, so prefer whole files while the queue has them). Files of one
directory may be ported in parallel by several porters from the same base
tree; they call each other through the C bindings.

## 5. The loop, step by step

**Step 1: at the start of a session.**

```sh
cd /Users/bddicken/dev/oxigres
git status --short | head            # expect clean
git fetch origin && git status -sb | head -1
git log --oneline -3
python3 port/tools/queue.py | tail -1
ls -la .git/oxigres-reports/
ls build/install/bin/postgres .oracle/install/bin/postgres
```

Then collect the work in flight (section 3): for each job, read its report
file. If the file is not there, read the thread (`t3_thread_read` with the
id from `threads.txt`): a job that is still running will write the file
later; a job that failed or stopped is continued with `t3_thread_send`
("continue from where you stopped; your worktree still holds your work;
your LAST message must be the full report") or, if that does not work,
started again with a new brief from the same base tree. Start a reviewer
for every port that has none. Fill the remaining slots, up to eight, with
porters for the next segments.

**Step 2: keep eight slots full.** Each time a sub-agent reports:

- a porter: note the tree id, then start its reviewer (base tree B, port
  tree T, the porter's "less than sure" items);
- a reviewer: note the verdict and the fixes to apply at the merge, then
  start the next porter from the queue.

Keep a list of what is in flight and what is reviewed and waiting, in
section 3 of this file at each commit and in your own notes between
commits.

**Step 3: when to merge.** When about four to eight jobs are reviewed and
waiting (or fewer, if nothing else will be ready for an hour), and no gate
is running. Never change the main checkout while a gate is reading it.

**Step 4: merge each reviewed port into the main checkout.**

```sh
python3 port/tools/take.py <base tree> <port tree>   # 3-way merge into the index, ledger notes
git diff --name-only --diff-filter=U                 # conflicted files
```

Conflicts are almost always two ports adding to the same shared file.
Resolve them in this order, and resolve all of them before going on:

- `src/pg_sys/include/catalog/objectaddress.rs` and any file a reviewer
  said to keep as main has it: `git checkout -q HEAD -- <file>`.
- A twin file where main already has everything the port adds (the
  reviewer's merge notes say so): `python3 port/tools/keepours.py <file>`.
- A twin file where both sides added different items at the same place:
  `python3 port/tools/umerge.py <file>` keeps both. If it leaves a mess
  (two functions interleaved), rebuild the file: take main's version
  (`git show :2:<file> > <file>`) and append the port's new items from
  `git show "${T}:<file>"`.
- Then `python3 port/tools/postmerge.py`: it unites what is left in the
  list-like files (`manual_cfgs.h`, the arrays in `build.rs`, `wrapper.h`,
  `lib.rs`, the `crate.rs` module lists), drops duplicate lines, and
  reports any conflict marker still present.
- Then `python3 port/tools/dedupfn.py`: it drops the second copy of a twin
  that two ports both added, when the copies are equal in code, and
  reports copies that differ (decide by hand; the line it always prints
  about `FIN_CRC32C` in `pg_crc32c.rs` is expected). Run it only after no
  file has conflict markers.
- `grep -rn '^<<<<<<<\|^>>>>>>>' src Cargo.toml` must print nothing. Then
  `git add -A`.

Apply the fixes the reviewer listed, with the reviewer's exact text. If a
fix is described as optional and you are not sure it compiles, leave it
out (one such "optional" initialiser failed clippy on 2026-12-02).

**Step 5: land.** `python3 port/tools/land.py <path/to/file.c>...` for
every merged file: it removes the C file from its `meson.build`, deletes
it, and updates the ledger and the queue. It cannot handle a file that is
not a plain entry in a source list (`parser.c` and `wait_event.c` were
landed by hand: edit the `meson.build`, `git rm` the file, run
`python3 port/tools/ledger.py`).

**Step 6: lint.**

```sh
cargo fmt --all            # then look at the diff: only formatting
PG_BUILD_DIR=$PWD/build cargo clippy --quiet --offline --workspace -- -D warnings
git add -A
```

Run `port/tests/pg_sys-checks.sh` as well when the batch changed a
checking macro (`printf.rs`, the `ereport!` family, `appendStringInfo!`,
`pg_check_decl!`, `pg_func!`). Build errors at this point are nearly
always merge leftovers: a twin defined twice, a missing `pub mod` or
`#include`, a `BLOCKLIST` name listed twice.

**Step 7: the gate**, in the background, with its output in a log:

```sh
(port/tools/gate.sh > "$S/gate-batchN.log" 2>&1; echo "gate exit $?" >> "$S/gate-batchN.log")
```

(`$S` is your scratchpad.) It runs fmt and clippy, the Meson build and
install, the constant audit and the `PG_TRY` audit, the wire replay against
the oracle, the behavior suite against the oracle, the upstream test
suites, and the ledger check. Wait for it with `t3_background_wait`; go on
starting sub-agents meanwhile, but take nothing into the checkout. Read the
log for `gate passed` and `gate exit 0`. Expected numbers: 378 upstream
suites OK, 0 failed, 18 skipped; replay "identical"; behavior "0
different".

**Step 8: if the gate fails.** Find the first failure in the log. A build
failure is fixed as in step 6. A test failure is a behavioural difference:
find the failing test and the diff (`build/testrun/...`, or the replay's
and the behavior suite's own reports), work out which of the batch's files
it is in (the test's subject, or land the batch's files one at a time),
and give that file back to a sub-agent with the evidence: what was run,
expected and actual output, the base and port trees. Do not debug a port in
the main session, and do not commit around a failure by leaving the file
out without recording why. `port/BASELINE.md` lists what pristine 19.0
itself fails here.

**Step 9: commit and push.**

- Update section 3 of this file (file count, in-flight table, what is
  next) and the status paragraph of `port/HANDOFF.md` ("Where it stands").
- `git add -A && git commit` with a message that names the files ported,
  what `pg_sys` or `port/RULES.md` gained, and the file count; it ends
  with the `Co-Authored-By` line the session's instructions give.
- `git fetch -q origin`; if `origin/main` moved, merge it first
  (instruction 7 of section 2); `git push origin phase-a phase-a:main`;
  `git fetch -q . phase-a:main` moves the local `main`.

**Step 10: the Linux check**, after a batch that touched
`src/pg_sys/build.rs`, system bindings (`libc.rs`, `SYSTEM_ALLOWLIST`) or
platform-specific code, and otherwise every second or third batch:

```sh
git -C .claude/worktrees/linux-check checkout -q --detach <commit>
port/docker/test.sh .claude/worktrees/linux-check --num-processes 3
```

in the background (about an hour). It builds and tests the commit in a
Linux container from a separate checkout, so the main checkout may change
meanwhile. The result to expect is 372 OK, 20 skipped and the six failures
pristine 19.0 has in that container (`recovery/017_shm`, `ecpg/001`,
`ecpg/002`, `test_aio/001`, `003`, `004`). Anything else is a bug in a
port of that batch. Record the commit and the result in
`port/HANDOFF.md`.

## 6. Things that go wrong

- **The sub-agents' usage limit.** A sub-agent ends with "Claude API rate
  limit reached... resets 6am (America/Phoenix)". Its worktree keeps the
  work. After the reset, continue each thread with `t3_thread_send`. Until
  then do the work that needs no sub-agent (merge, gate, commit, Linux
  check) and tell the owner; do not port in the main session.
- **A sub-agent ends its turn early**, with a build still running or
  without the report. Send "continue; your LAST message must be the full
  report" to its thread.
- **zsh and `git show`.** `git show $T:path` misreads `:p`; write
  `git show "${T}:path"`.
- **Resolving a conflict in a twin file by keeping both sides** breaks the
  file when the two sides are not whole items (2026-12-02,
  `storage/bufmgr.rs`: each side had appended a function at the end of the
  file and git cut the block inside one of them). For a twin file take one
  side whole and append the other side's missing items
  (`git show <tree>:<file>` shows them); `cargo fmt --all` fails at once on
  a file cut this way, which is how it was seen.
- **`take.py` says "no conflicts left" while a file still has markers.**
  Always run the grep of step 4.
- **Running `dedupfn.py` or `git add -A` on a file with conflict markers**
  makes the next take pile onto a broken file. If it happens:
  `git checkout -q HEAD -- <file>` and add the port's new items by hand.
- **`const-audit.py` reads the bindings of the last build**, so after a
  merge that adds a `BLOCKLIST` entry it complains until the tree is
  rebuilt; the gate rebuilds first.
- **A cfg from `pg_config.h`** (such as `USE_ICU`) reaches a backend crate
  only through `build = ".../pg_sys/config_cfgs.rs"` in its `Cargo.toml`;
  a new crate without that line fails with `unexpected_cfgs`.
- **Shared memory on macOS.** A test server killed with `kill -9` leaks a
  segment, and 32 leaks make every test fail to start a server.
  `port/tools/shm-clean.sh` (the gate runs it first); `ipcs -m` shows them.
- **The Linux container has no `rustfmt`**: generated bindings are one
  line there, so nothing in `build.rs` may depend on their formatting.
- **Upstream tests fail with "pg_ctl start failed" in a batch.** macOS
  allows 32 System V shared memory segments (`sysctl kern.sysv.shmmni`),
  one per running server, and the sub-agents' test servers come out of
  the same 32. On 2026-12-02 one sub-agent ran four test loops at once
  and held 16 to 18 segments; 16 subscription tests of the gate could
  not start a server. `ipcs -m -p` shows who holds what. Tell every
  sub-agent that runs servers how many it may run at once (six at most),
  and rerun the upstream suites when fewer than about eight segments are
  in use (`meson test -C build --print-errorlogs --num-processes 6`).
- **The replay differs in a counter or a time that is not on the list.**
  `compat/run-regress.sh` says what to do: such a position belongs in
  `compat/regress.volatile`. But first rerun the replay two or three
  times with the same builds: a position that differs again in the same
  direction is a port's difference, not variation. On 2026-12-02 two
  were seen once each and not again (a `sum(extends)` of the backend's
  I/O statistics in `stats`; the elapsed time in the detail of `REINDEX
  (VERBOSE)`), and were added to the list by hand, with a comment there,
  because calibration (the oracle against itself) cannot be made to hit
  a position that varies once in several runs.
- **Too much load.** With eight sub-agents building test harnesses the
  load average is 25 to 50 on eight cores; a gate then takes an hour and
  trips limits (the two entries around this one, and the next). The
  owner said on 2026-12-02 that the integrator may run fewer than eight
  and make such operating changes unasked when they help the pace: do
  not refill a porter's slot while a gate runs if the load is high;
  reviewers only read and cost little.
- **The behavior suite reports a test INVALID: "no answer within 120
  seconds".** With eight sub-agents building test harnesses the load
  average reaches 35 to 50, the suite takes three times as long, and a
  heavy step of `volume/large_data` can run past the runner's limit: in
  the oracle as easily as in this tree (2026-12-02: "server a stopped",
  and a is the oracle). It is not a difference. Rerun with
  `compat/run-behavior.sh --step-timeout 600`, then run the gate's
  remaining steps by hand (upstream suites, `ledger.py`).
- **`soak/seed_2` of the behavior suite was unstable** (about one run in
  30 under load) until the generator was fixed (2026-12-03). The cause,
  found by a sub-agent (`flake1.md` in the reports directory): where the
  rows of the system catalogs lie on disk is not the same in two runs (a
  catalog page is pruned by whichever backend reads it next, and after a
  parallel query the leader's cache, and so what it reads next, depends
  on how the work was shared). A `VACUUM` without a table name also
  vacuums the catalogs; when it can truncate one in one run and not in
  the other, the truncating run uses one more transaction id (the lock
  taken to truncate is WAL-logged for standbys, and that needs one), and
  every later `xmin` and `relfrozenxid` is shifted. The rule is in
  `compat/behavior/README.md`: name the tables you vacuum, analyze,
  reindex or cluster. Three tests still run a database-wide `ANALYZE`
  (`shop/reporting`, `stories/ledger`, `foreign/foreign_data`); none has
  failed; naming their tables is a small job that is still to do.
- **A recursion that reaches `max_stack_depth` at another depth than
  19.0.** The replay compares the whole error, context lines and all, of
  `select infinite_recurse()`, and the number of context lines is the
  depth reached. It depends on the stack frames of every function in the
  cycle (`fmgr_sql`, `ExecutorRun`, `standard_ExecutorRun`,
  `ExecInterpExpr`, ...). So far ported functions have had frames of the
  C's size, both compilers being LLVM; on 2026-12-02 `execMain.rs` did
  not, because rustc did not inline a function clang inlines. To find
  such a case: `xcrun llvm-objdump --disassemble-symbols=_<function>
  --no-show-raw-insn <binary> | head -12` on `.oracle/install/bin/postgres`
  and on `build/install/bin/postgres`, compare the `sub sp, sp, #N` or
  `stp ..., [sp, #-N]!` of each function in the cycle, and look for a
  private Rust function with a symbol of its own (`nm` shows it mangled)
  where the C has none. The cure was `#[inline(always)]` with a comment.
  This is tuning, not a guarantee: the exemption for "the depth at which
  the stack-depth check fires" is still the owner's to decide (section 8),
  and until then any port on a recursion path can stop the gate this way.
  It did again the same day: the Rust `ExecInterpExpr` (2,000 lines, 121
  cases) needs 16 bytes more stack than clang's, with no function kept out
  of line to blame. A frame can be measured without the server: build the
  crate as Meson does (`port/tools/cargo-build.sh` has the flags) and
  disassemble the function from `target/cassert/libbe_executor.rlib`.
  A third time (2026-12-02, the first `tcop` files) the frames at fault
  were not in the cycle but under it: everything a backend runs sits on
  `main`, `PostmasterMain`, `BackendMain`, `PostgresMain`,
  `exec_simple_query`, `PortalRun`, and their stack use moves the depth
  too. rustc had inlined `BackendInitialize`, with its 1 kB host-name
  buffer, into `BackendMain` (1,536 bytes of frame where the C has 16; the
  recursion stopped three levels early, a level being about 513 bytes);
  the cure was `#[inline(never)]`. What is left cannot be tuned away: a
  `PG_TRY` in Rust runs its body through `pg_rust_try()` and a closure, so
  `PortalRun` (224 bytes) plus `pg_rust_try` (304) plus the closure (48)
  stand where the C's `PortalRun` has 368, 208 bytes more. The test
  passes because 208 bytes fit in what the last level leaves free, by
  margin and not by construction. `postgres.c` part 2 was expected to tip
  it (`PostgresMain` gets the same shim for its `sigsetjmp` block) and
  did not: its porter measured every frame from `PostgresMain` to
  `exec_simple_query` and kept functions out of line where the C has
  them out of line (832 bytes on that path against the C's 960). If the
  test tips later, measure every frame from `PostmasterMain` down and
  take back bytes where the Rust has more than the C, or the owner
  decides the exemption.
  Found while porting that part: LLVM also inlines an exported function
  of another module of the same crate into its caller, through the
  `pg_sys` extern declaration (`EndCommand` and three others of `dest.rs`
  into `exec_simple_query`, 112 bytes of frame), where the C compiler,
  with one file per translation unit, cannot. `#[inline(never)]` on the
  callee restores the C's shape. So "which functions have a symbol and a
  call" has to be compared with the oracle for callees in sibling files
  too, not only for private functions.
- **Keeping both sides of a conflict in a C header loses a line.** Git
  leaves lines common to both sides (a trailing `#endif`, a blank line)
  outside the conflict markers, once; "ours then theirs" then has one
  `#endif` for two blocks (2026-12-02, `manual_cfgs.h`: bindgen stopped
  with "unterminated conditional directive", and clippy with it, before
  the gate). After resolving a header that way, count `#if` against
  `#endif`. The same resolution of the allowlists in `build.rs` leaves
  duplicate entries: harmless to bindgen, but keep one. In a Rust file
  the lost line is the closing `}` of the function before the conflict
  (2026-12-03, `atomics.rs`): `cargo fmt` stops with "unclosed
  delimiter", so run it before staging.
- **Linux fails to compile after a port that touches system headers.**
  It happened with the first socket code (2026-12-02): an allowlisted name
  that glibc declares both as an enumerator and as a macro of the same
  name (`IPPROTO_TCP`) comes out of bindgen twice, and a function that
  macOS lacks and `port.h` therefore declares (`explicit_bzero`) is missing
  on glibc until it is allowlisted. Fix in `src/pg_sys` (hand-written
  constant in `libc.rs`, allowlist entry), never in the ported file's
  logic. To try a fix without a commit: apply it in
  `.claude/worktrees/linux-check` and rerun `port/docker/test.sh` there
  (the container builds the worktree's files as they are); restore the
  worktree afterwards (`git -C .claude/worktrees/linux-check checkout -q
  -- .`). A commit that does not build on Linux has been pushed once
  (`30de606ee6`): the macOS gate cannot see this class of error, so run
  the Linux check on every batch that adds system names.
- **`land.py` wants a `meson.build` entry alone on its line.** `main.c`
  (`main_file = files('main.c')`) and `bootstrap.c` (`'bootstrap.c')`)
  were landed by hand: edit the `meson.build`, `git rm` the C file.
- **A fault that clippy and the porter's debug build cannot see.** The
  Meson build compiles Rust with the Cargo profile `cassert`, which is
  optimised and has overflow checks. Twice on 2026-12-02 the gate failed
  on something only that profile shows:
  - a plain `+=` on an unsigned field (`varnosyn` in `setrefs.rs`, which
    can hold a special varno converted to unsigned) trapped where the C's
    unsigned addition wraps, and the backend aborted with `TRAP: Rust
    panic: "attempt to add with overflow"` in the server log of the
    regression replay. The reviewer had called the additions "bounded by
    construction". Porter and reviewer briefs now say: a value is bounded
    only if every caller guarantees it; anything from data, and any field
    that can hold a converted special value, gets `wrapping_*`; reviewers
    list every plain operator on a non-counter and what bounds it;
  - a compile-time guard written as an inline `const { panic!() }` in a
    default trait body was evaluated when `pg_sys` itself was built
    optimised (`port/RULES.md`, section 4, simplehash). Porters who touch
    a template or instantiate one are told to run
    `cargo build --offline --profile cassert -p <crate> -j2`.
  When the replay reports many recordings differing by shifted OIDs and
  "the database system is not yet accepting connections", the server
  crashed: the work directory the replay keeps (its path is in the log)
  has `b/server.log` with the `TRAP:` line and the statement.
- **Old worktrees, and a full disk.** `~/.t3/worktrees/oxigres/` holds
  one checkout per past porter, each with its own cargo `target`
  directory (1 to 2 GB). They are disposable except those of jobs still
  in flight; `git worktree prune` after deleting directories. Nothing
  removes them by itself: on 2026-12-04 there were 312 of them (424 GB),
  the disk was 97% full, and a gate failed in the behavior suite with
  "No space left on device" from the tree's server (`volume/large_data`
  needs some tens of GB for a moment). That failure is the machine's:
  free space, rerun the gate on the same staged tree. The tool is
  `session-tools/wt-clean.sh LIST` (names of worktrees to delete, one
  per line); the list was made from the directories not changed for 24
  hours (the directory's and its `target`'s modification times) and not
  open in any process (`lsof +D`). Look at `df -h` before every gate,
  and clean when less than 100 GB is free. Porters' scratch directories
  under the session scratchpad grow too (data directories of test
  clusters, raw coverage profiles: up to 40 GB for one job): briefs now
  tell porters to delete finished runs' data.
- **The Docker VM's memory.** Docker Desktop's virtual machine has
  5.8 GB and 4 CPUs here. One `rustc` for `pg_sys` needs about 3 GB, so
  two cargo builds in containers at once end with `signal: 9, SIGKILL`
  in the build log. It happened to the Linux check on 2026-12-06 while a
  porter's container was building. Porters who build on Linux are told
  to use `-j2`; the Linux check alone can be rerun with
  `.git/oxigres-reports/session-tools/linux-only.sh NN`, which waits
  until the other containers use little memory. The owner was told that
  a larger VM would let them run side by side.
- A test postmaster that no allowed command stops. The porter of
  `worker.c` part 3 attached `lldb` to a backend of its test server (a
  19.0 server from `.oracle/install`); the backend died while traced,
  its zombie was re-parented to launchd, and the postmaster (PID 54509
  on 2026-12-06, port 54850, data directory
  `<scratchpad>/agents/e76/h/data`, shared memory segment id
  1078788099) waits for that child for ever: `pg_ctl stop -m fast` and
  `-m immediate` log "issuing SIGKILL to recalcitrant children" and
  change nothing. Only a SIGKILL of the postmaster ends it, and the
  rules forbid that to sub-agents and to the integrator; the owner was
  told, said "Go ahead and do it" on 2026-12-06, and the integrator ran
  `kill -9 54509`, `ipcrm -m 1078788099` and deleted the data
  directory: that one process, on the owner's word (`port/DECISIONS.md`,
  1). Until then it cost one of the machine's 32 shared memory segments
  and one port; a reboot would have cleared it too. Tell porters not to
  attach a debugger to a backend of a server they cannot afford to
  lose: start a second server for that.
- More, with the history behind each, in `port/HANDOFF.md`: "What goes
  wrong, and what to do" and "Open items".

## 7. What is and is not well tested

Say this plainly when asked.

- Every commit passed the gate, so the whole server agrees with 19.0 on
  everything the upstream suites, the wire replay and the behavior suite
  exercise.
- The first 163 files (most of phase A) were each compared side by side
  with their C by the porter, then read by a reviewer.
- Files landed since then (commit `fd279c0b3e` onward) were ported
  `TEST: none` unless their ledger note says otherwise: written, reread
  with script checks, read in full by a separate reviewer, and first run
  by the gate. Their error paths and the branches no upstream test reaches
  rest on reading alone. The ledger has each file's line and branch
  coverage; several catalog and planner files are under 70% of branches.
- No reviewer has found a behavioural difference so far; reviews have
  found rule violations, wrong comments and build problems, all fixed.
- Never compiled here: x86-64-only code, the `ENABLE_GSS` branches of
  `backend_status.rs`, the `EXEC_BACKEND` code of `guc.rs`, and the
  non-assert side of each assert-only cfg (the build here has assertions
  on, as the oracle's does).
- Linux is checked every few batches, not every commit.

## 8. Decisions that are the owner's

**Changed on 2026-12-06:** the owner handed these to the integrator
(section 2, item 1). What was decided is in `port/DECISIONS.md`; the
list below is kept as the statement of each question. A NEW question of
this kind is decided the same way: an entry in that file first.

- **`elog.c`** defines variadic C functions (`errmsg` and its siblings)
  that C code calls. When this item was written stable Rust could not
  define those, and the choice was a small C shim for the entry points or
  to leave the file C until its callers are Rust. **That reason is gone**
  (2026-12-03): rustc 1.100 accepts a C-variadic definition, and
  `amvalidate.rs` has one (`check_amproc_signature`; `port/RULES.md`
  section 3). Whether `elog.c` is now ported like any other file is still
  the owner's to say: it is the error path of everything, and its
  `va_list`-taking helpers and `sigsetjmp` interplay need a design.
- **The node-support files** (`copyfuncs.c`, `equalfuncs.c`, `outfuncs.c`,
  `readfuncs.c`, `queryjumblefuncs.c`) include code generated by
  `gen_node_support.pl`; they wait for that script to emit Rust, a job of
  its own that has not been started.
- **`utils/misc/guc_tables.c`** is the same question for another
  generator: it includes the table of all settings that
  `gen_guc_tables.pl` writes from `guc_parameters.dat`. It was never in
  the queue (section 3, "What the ledger calls not-built"). Not started.
- **A069 to A073**, the encoding-conversion procedures: loadable modules,
  which the build cannot yet produce from Rust. Needs a build rule.
  **C071 to C074** (`src/pl/plpgsql`, five files, 14,594 lines) wait for
  the same thing: `plpgsql` is a loadable module too.
- **Four exemptions asked for and not decided**: the depth at which the
  stack-depth check fires, the sign of a NaN result, what the WAL
  summarizer carries over an error (`port/HANDOFF.md`, "Open items"), and
  (from `bufmgr.c`) the file name and line in the text of
  the PANIC "stuck spinlock detected at %s, %s:%d": the Rust twin
  `init_local_spin_delay!` records the Rust file and line where the C
  records `bufmgr.c`'s; the function name is the C's. No test can reach
  it (a header spinlock stuck for minutes).
  The third is a choice between two builds of 19.0: after an error in
  its main loop the C's `WalSummarizerMain` reads three locals that are
  not `volatile`, so their value is the compiler's choice. Built by
  clang (the macOS oracle) it starts again from their initial values;
  built by GCC it keeps the last values stored. The Rust keeps the last
  values, as RULES.md section 7 rules. A user can see the difference
  only on a timeline that has become historic: the clang build logs one
  DEBUG1 message again and leaks a small array. Reversing the choice is
  three assignments (`pm4-review.md` section 3).
- **OpenSSL 3.x only.** `be-secure-openssl.rs` and its bindings refuse to
  compile against OpenSSL 1.1.1, LibreSSL or OpenSSL 4, which 19.0's C
  supports; both our builds have 3.5. Supporting another version means
  checking the twins in `src/pg_sys/include/openssl/` against its
  headers.
- **The bindings and `_GNU_SOURCE`**: done (`port/DECISIONS.md`, 10).
  The bindings see the C's feature-test macros; on Linux, run
  `port/tools/libc-symbols.py` after a build of each tree to compare the
  C library symbols of `postgres` with 19.0's (RULES section 4).
- **`%llu` in translated messages**: RULES section 7 writes the C's
  `PRIu64` as `%llu`; on Linux with translations enabled the message id
  would not match the catalog and the message would stay in English. Not
  fixed.
- **Whether storage, access-method and WAL files (phase E) all get
  side-by-side tests.** The current rule tests on-disk formats that way
  and nothing else.
- **Backend files that frontend programs also compile** (now the
  largest open item: 97 files, and the one that decides whether the
  queue can go on after phase E). Besides the files named below it
  covers `src/timezone/localtime.c` (compiled into `initdb`) and all of
  `src/common` and `src/port` (72 files, 29,328 lines: phase G in the
  queue), each of which Meson builds for the server and again for the
  frontend programs. The 22 files of
  `src/backend/access/rmgrdesc` (E031 to E035, 3,272 lines) are compiled
  into `pg_waldump` as well (`rmgr_desc_sources` in their `meson.build`);
  `access/transam/xlogreader.c` is compiled into `pg_waldump` and
  `pg_rewind`, `xlogstats.c` into `pg_waldump`. Landing a port deletes
  the C file, which those programs need. The choices: keep the C file
  for the frontend and build the Rust for the backend (two versions of
  one file to keep equal), build the Rust for the frontend programs too
  (they have their own `palloc` and no `ereport`), or leave these files
  C until the frontend programs are dealt with (phase G). Skipped until
  decided.
- x86-64 has never been built; there is no CI; mutation testing
  (`port/tools/mutate.py`) is deferred.

## 9. Status reports to the owner

Short and concrete: files landed and the count out of 898; what the last
gate and the last Linux check showed; what is in flight; anything that
failed, with the evidence; the open decisions of section 8 when they block
something. At the end of the whole job also say: commits on this machine
are unsigned; which exemptions are pending; which rules changed in
`port/RULES.md`; that x86-64 was never compiled; and what was skipped.
