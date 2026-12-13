# How the queue is worked

The integrator's steps as they are run today are in `port/INSTRUCTIONS.md`,
section 5; where the "Integrator" section below differs, that file wins.
The "Porter" and "Reviewer" sections are current.

`port/queue.tsv` lists every C file of the server in the order it is ported,
in segments of a few files. `port/tools/queue.py --next` prints the next one.
One segment is finished, tested and committed before the next starts.

Three roles. The integrator is the main session; porters and reviewers are
sub-agents it starts.

Models (owner's instruction, 2026-11-30): the integrator runs on Fable and
only orchestrates. Porters and reviewers, which do the bulk of the work, are
started on Opus 5.5 at high effort.

## Integrator: one segment

1. `port/tools/queue.py --next`. Read the C files' entries in
   `port/ledger.tsv`; note low coverage.
2. If the directory is not a crate yet, create `Cargo.toml` and `crate.rs`
   there and register it in the root `Cargo.toml` and in `src/backend`
   (`Cargo.toml` and `crate.rs`). Commit that on its own.
3. Start porters in parallel, each in its own worktree: one per file of
   roughly 1,000 lines or more, one for a whole segment of small files. A
   file over about 2,500 lines is split into groups of functions with one
   porter each. A new worktree starts from the pushed `main`, which is
   behind, so give each porter the tree to start from: stage everything here
   (`git add -A`), take `git write-tree`, and have the porter run
   `git read-tree -u --reset <tree>` as its first step.
   **A file in parts.** The parts are ported one after the other, not in
   parallel: the first porter takes the top of the file through a named
   function, creates the `.rs` with every file-level definition, and ends it
   with a `PORT IN PROGRESS` comment; the next porter starts from the tree
   the previous one handed back and continues; the last removes every
   `PORT IN PROGRESS` marker and writes the ledger note. A part calls an
   exported function of a later part through `pg_sys`, as if it were in
   another file. For a `static` function of a later part it leaves a stub
   (`pg_unreachable()` under a `PORT IN PROGRESS` comment) that the later
   porter replaces. A partial file cannot stand in for the C, so its porter
   tests it the other way round: the server keeps the C file, and the part
   is loaded as a module with its exported functions renamed `r_`. The last
   porter also runs the usual whole-file test and reruns the earlier parts'
   comparisons. Each part gets its own reviewer, from that part's tree.
   Nothing of the file is brought into the main checkout until the last
   part is back: then `take.py <the first part's base tree> <the last
   part's tree>`.
4. For each finished port, start a reviewer. Send its findings back to the
   porter, or fix them directly when they are small.
5. Bring each port into the main checkout:
   `git diff <base-tree> <porter's tree> | git apply --3way --index`. The
   shared files conflict because every port appends to them:
   `port/tools/fix-wrapper.py` resolves `wrapper.h`, `port/tools/resolve.py`
   and `port/tools/union-merge.py` the others. Compile afterwards; where two
   porters added the same twin, keep one and check it against the C header.
   Then `port/tools/land.py <file.c>...`.
6. `port/tools/gate.sh`, once per BATCH of landed files, never per porter.
   The porting itself is a rolling pipeline (owner, 2026-12-01; before that
   the work went in closed sets, which left the slots idle about 45% of the
   time while the slowest job of a set finished):
   - Keep every sub-agent slot busy. When a porter returns, its slot goes to
     the reviewer of that port (reviewers read, they do not build); when the
     review is back, the slot goes to a new porter at once: the next part of
     a chain whose previous part is reviewed, or a new file. A new porter
     starts from the tree of the last commit that passed the gate.
   - A reviewed whole file is taken into the main checkout's index
     (`take.py`) and waits there, unbuilt.
   - When five to eight reviewed files are waiting (or a chain's last part,
     or nothing has been tested for about two hours), land them together and
     do the CPU-heavy work once: one build and one gate run for the batch.
     Porters keep running meanwhile; take nothing into the checkout while
     the gate runs. When it passes: commit, push. If it fails, find the port
     responsible (land them one at a time with `gate.sh --quick`), fix or
     drop it, and repeat.
   The whole-server testing happens here and only here: a porter does not
   link a scratch `postgres`, run `initdb` or run the regression schedule
   for its own file. A porter compares its Rust side by side with the
   original C in one test module only where the brief says
   `TEST: side by side` (section "Porter: one file" says for which kind of
   code); that comparison finds what the regression suite cannot see, and
   costs about half the porter's time, so the default is `TEST: none`.
   Since the same day: a job is 3,000 to 4,000 lines of C (several small
   files, or one large one), not 1,500 to 2,000; a brief is short (the
   files, the start tree, the scratch directory and ports, the test kind,
   and what is truly particular to the files), since the C is the
   specification and long hint lists were often wrong; and a file too
   large for one job is split into pieces that run in parallel from one
   start tree, each inside its own range of functions, merged three-way
   and finished by one short job. A part of a file ported in parts does not
   land; its chain's next part starts as soon as the part is reviewed.
7. Commit the segment: the ports, their `pg_sys` additions, and the
   regenerated ledger and queue, in one commit. Changes to the tooling or the
   rules go in a commit of their own. Every fifth segment, also run
   `port/docker/test.sh`.

A file that cannot be ported cleanly yet (it needs something that does not
exist and is more than a twin a porter can add, such as a Rust form of a C
construct the rules do not cover) is skipped: say why in the ledger's notes
column and move on. The queue will keep offering it.

## Porter: one file

You are given one C file. Produce its Rust port, in your own worktree.

- Read `CLAUDE.md`, then `port/RULES.md` in full. It is binding.
- Read two finished ports as models: `src/backend/lib/pairingheap.rs` and
  `src/backend/utils/adt/bool.rs`.
- Write `<name>.rs` next to `<name>.c`. Add `pub mod <name>;` to the
  directory's `crate.rs` so that it compiles.
- Declarations come from `pg_sys`. If a header is missing from
  `src/pg_sys/wrapper.h`, add it. If a macro or `static inline` function is
  missing, add its twin under `src/pg_sys/include/` at the path mirroring the
  header, export it from `src/pg_sys/lib.rs`, and port the C body faithfully.
  Add only what your file needs. Check the C type of every constant you use
  (RULES.md section 4).
- Check your work with, from the top of your worktree:
  `PG_BUILD_DIR=/Users/bddicken/dev/rostgres/build cargo clippy --offline --workspace -- -D warnings`
  and `cargo fmt --all`. Both must be clean.
- Do not delete the C file, do not edit any `meson.build`, do not run ninja,
  meson or the test scripts. The integrator does that with all the segment's
  ports together.
- How much you test depends on the file, and your brief says which of two
  kinds it is (owner, 2026-12-01: the side-by-side test took about half of
  every porter's time, and the port was moving at about 1% of the code an
  hour).
  **`TEST: none`**, the default, for code in which a slip shows as a wrong
  result or an error that the reviewer's reading and the integrator's
  whole-server tests can see: catalog lookups, option handling, sequences
  of calls, SQL-callable wrappers, set-up and tear-down. Build no harness,
  run no server, plant no mistakes. Instead, when the port is written,
  read it once more against the C from the first function to the last,
  as a reviewer would (section "Reviewer: one port"), with these checks by
  script where they apply: the list of functions of the C against the
  Rust's; the multiset of string literals; for each `switch`, the case
  labels; the exported names (`nm` of the C object against the
  `#[unsafe(no_mangle)]` items). Give hand-declared structs compile-time
  size and offset assertions with the numbers taken from the C (a
  ten-line C program with `sizeof`/`offsetof`, compiled against the
  oracle's headers, is allowed).
  **`TEST: side by side`** for code in which a slip corrupts memory or
  data silently, or whose exact bytes matter and no test of the
  integrator's covers them: allocators, shared-memory structures and
  lock-free protocols, on-disk and wire formats and what is serialised
  for other processes, sorting and hashing internals, numeric and
  floating-point algorithms, tokenizers and parsers, long formatting code
  whose output clients see. For those, the rest of this item applies.
  Run the pristine 19.0 server from `.oracle/install`
  on a data directory of your own, and load into it ONE module that holds
  the original C file compiled with its exported names prefixed `c_` (its
  statics made visible where you want to call them) and a throwaway copy
  of your Rust with its exported names prefixed `r_` (renamed in a
  generated copy of the source or with `llvm-objcopy --redefine-sym`).
  Both then call the server's own callees. A driver in the module calls
  both with the same inputs and compares everything they return and
  everything they change: results, out-parameters, the fields of the
  structures they build, and for errors the message, SQLSTATE, detail,
  hint and function name. Where the file allocates, log `palloc`,
  `repalloc` and `pfree` on both sides and compare the sequences and
  sizes: memory use is visible, and at least one place upstream depends
  on which chunk the allocator reuses (HANDOFF.md, open items).
  Time-box it: about twenty minutes of test running in total. A few
  hundred thousand to a few million cases is plenty; do not rerun passing
  tests with new seeds.
- Do NOT link a scratch `postgres` from your port, do not run `initdb` or
  a server with it, and do not run the regression schedule or a workload
  of your own against it. The integrator builds and tests the whole server
  once for all the ports of a set. (Briefs and reports from before
  2026-12-01 call that the "whole file" test; it is gone.)
- Only with `TEST: side by side`: plant five deliberate mistakes, and
  never more than ten, one at a time
  in the Rust, each in a different kind of code (a branch, a boundary, an
  error path, a conversion, a call's arguments), and check that the test
  fails for each. If one is not caught, say whether it is unobservable or
  the test has a gap; close a gap if it is cheap. That is enough to show
  the test can see a mistake; more only costs time (owner, 2026-12-01).
- The machine has 8 cores shared with the other porters: builds with 2
  jobs (`cargo -j2`, `make -j2`), never more than 2 CPU-bound test
  processes at once, one test server at a time. Do not end your turn while
  a build or test of yours is still running: wait for it in the
  foreground. Stop a process by its process id, never by matching names:
  other porters run scripts with the same names. Connect to your test
  server over TCP on 127.0.0.1: a Unix-socket path under the scratch
  directory is too long for macOS. Nothing goes in `/tmp`. The shell is
  zsh, where `git show $T:path` misreads `:p` and `:s` after a variable:
  write `git show "${T}:path"`. Read `.oracle` with absolute paths; do
  not `cd` into it.
- Put a note in the notes column (the ninth tab-separated field) of your
  file's line in `port/ledger.tsv`, in the style of the notes there: what
  was compared, how much, the result, what was not run. Nothing else in
  the ledger. (For a part of a file ported in parts: give the sentence in
  your report instead; the last porter writes the note.)
- Do not commit. Commits in this repository are signed by the owner's key and
  a sub-agent cannot sign. When you are finished, stage everything
  (`git add -A`) and run `git write-tree`; the tree id it prints is what you
  hand back. Never commit with signing turned off.
- Scratch files (test harnesses, notes) go in a directory of your own, named
  after your segment or file, under the scratch directory you were given.
  Other agents share that directory; never write into a path you did not
  create.
- If your test starts a Postgres server, stop it with `pg_ctl stop` or by
  ending the single-user session, never with `kill -9`: a killed server
  leaves its shared memory segment behind, macOS allows only 32 of them, and
  the gate's servers then fail to start.
- A test server listens on the TCP port your brief gives you, and on no
  other: several porters run servers on one machine, and a porter that
  picked a port already in use ran its setup script in another porter's
  database. Check the server you are connected to is yours
  (`SHOW data_directory`) before running any SQL. (For the integrator: give
  every porter a different port.)
- In `src/pg_sys` files, import with `use core::ffi::*;` and `use crate::*;`
  rather than itemized lists, so that two ports adding to the same file do
  not conflict on the import lines.
- Report, in your LAST message (it is all the integrator receives): the
  tree id; every twin, header, BLOCKLIST or allowlist entry and cfg you
  added to `pg_sys`; the exported functions of the C object (`nm`) and of
  the Rust, which must be the same; the private structs you defined and
  how you checked their layouts; where the C differs from what your brief
  said (the C is right); what the side-by-side test ran (rough counts)
  and which functions or branches it did NOT run, and which deliberate
  mistakes were caught and by what (or, with `TEST: none`, the results of
  the script checks and of your second reading); each place where you are unsure the
  Rust matches the C; anything in the C you could not express under the
  rules.

## Reviewer: one port

You are given a C file and its Rust port. Find behavioural differences. Do
not edit anything.

- Read `port/RULES.md` first.
- Compare function by function. Check every implicit C conversion against
  the explicit casts in the Rust, signedness of `char`, arithmetic that could
  wrap in C and trap in Rust, loop bounds, order of side effects, error
  message text, SQLSTATE and reported function name, NULL handling, and
  layouts of structs declared by hand.
- In each `PG_TRY` block (RULES.md, section 7): for every local the body
  writes, no `&mut` to it or to part of it reaches a Rust function or method
  inside the body, written out or implied by a `&mut self` method call; the
  closure is not `move`. The gate's `try-audit.py` checks the rest of the
  block's shape, not this.
- Review the `pg_sys` twins the port's commit added against the C headers.
- Report only differences in behaviour where the C's behaviour is defined,
  most serious first, each with file and line, a concrete input that shows
  it, and how sure you are. Do not report style. If you find nothing, say so.
