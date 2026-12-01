# How the queue is worked

`port/queue.tsv` lists every C file of the server in the order it is ported,
in segments of a few files. `port/tools/queue.py --next` prints the next one.
One segment is finished, tested and committed before the next starts.

Three roles. The integrator is the main session; porters and reviewers are
sub-agents it starts.

## Integrator: one segment

1. `port/tools/queue.py --next`. Read the C files' entries in
   `port/ledger.tsv`; note low coverage.
2. If the directory is not a crate yet, create `Cargo.toml` and `crate.rs`
   there and register it in the root `Cargo.toml` and in `src/backend`
   (`Cargo.toml` and `crate.rs`). Commit that on its own.
3. Start one porter per file, in parallel, each in its own worktree. A file
   over about 2,500 lines is split into groups of functions with one porter
   each. A new worktree starts from the pushed `main`, which may be behind:
   give each porter the commit to fast-forward to
   (`git merge --ff-only <commit>`) as its first step.
4. For each finished port, start a reviewer. Send its findings back to the
   porter, or fix them directly when they are small.
5. Bring the ports into the main checkout: the `.rs` files and any additions
   to `src/pg_sys` (`git cherry-pick -n <commit>`, or apply the worktree's
   staged diff with `git apply --3way --index`). The shared files conflict
   because every port appends to them: `port/tools/fix-wrapper.py` resolves
   `wrapper.h`, `port/tools/union-merge.py` the others. Compile afterwards;
   where two porters added the same twin, keep one and check it against the C
   header. Then `port/tools/land.py <file.c>...`.
6. `port/tools/gate.sh`. If it fails, find the port responsible (land them one
   at a time with `gate.sh --quick`), fix or drop it, and repeat.
7. Commit the segment: the ports, their `pg_sys` additions, and the
   regenerated ledger and queue, in one commit. Changes to the tooling or the
   rules go in a commit of their own. Every fifth segment, also run
   `port/docker/test.sh`.

A file that cannot be ported cleanly yet (it needs something that does not
exist, such as PG_TRY support) is skipped: say why in the ledger's notes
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
  `PG_BUILD_DIR=/Users/bddicken/dev/oxigres/build cargo clippy --offline --workspace -- -D warnings`
  and `cargo fmt --all`. Both must be clean.
- Do not delete the C file, do not edit any `meson.build`, do not run ninja,
  meson or the test scripts. The integrator does that with all the segment's
  ports together.
- Commit everything on your worktree's branch (`git add -A && git commit`).
  Do not push. Commits in this repository are signed through 1Password. If
  the commit fails because the signer does not answer, leave everything
  staged and say so in your report; never commit with signing turned off.
- In `src/pg_sys` files, import with `use core::ffi::*;` and `use crate::*;`
  rather than itemized lists, so that two ports adding to the same file do
  not conflict on the import lines.
- Report: the commit, every twin and header you added to `pg_sys`, each place
  where you were unsure the Rust matches the C, and anything in the C you
  could not express under the rules.

## Reviewer: one port

You are given a C file and its Rust port. Find behavioural differences. Do
not edit anything.

- Read `port/RULES.md` first.
- Compare function by function. Check every implicit C conversion against
  the explicit casts in the Rust, signedness of `char`, arithmetic that could
  wrap in C and trap in Rust, loop bounds, order of side effects, error
  message text, SQLSTATE and reported function name, NULL handling, and
  layouts of structs declared by hand.
- Review the `pg_sys` twins the port's commit added against the C headers.
- Report only differences in behaviour where the C's behaviour is defined,
  most serious first, each with file and line, a concrete input that shows
  it, and how sure you are. Do not report style. If you find nothing, say so.
