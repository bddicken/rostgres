# Rostgres

A port of PostgreSQL 19.0 to Rust, done in place: this repository is a fork of
Postgres in which C files are replaced by Rust one at a time. Every commit must
be a working Postgres that behaves exactly like 19.0.

Read these before changing anything:

- `port/INSTRUCTIONS.md`: start here to continue the port. The current
  state, the owner's standing instructions, and the exact steps of the
  work loop.
- `PLAN.md`: strategy, phases, test layers.
- `port/RULES.md`: how a C file is translated. Binding for every port.
- `port/PROCESS.md`: how the work queue (`port/queue.tsv`) is worked, segment by
  segment, with porter and reviewer sub-agents.
- `compat/EXEMPTIONS.md`: the only allowed client-visible differences.
- `compat/behavior/README.md`: our own scenario tests, and how to write one.
- `port/BASELINE.md`: what pristine Postgres does here; the bar for "passes".
- `port/HANDOFF.md`: history, how to set up a new machine, what goes wrong,
  and the open items.

## Layout

- Rust sits next to the C it replaces (`foo.c` becomes `foo.rs`); one crate per
  backend subsystem directory; `src/backend/crate.rs` gathers them.
- `src/pg_sys/`: bindgen bindings of the C headers plus hand-written twins of
  macros and inline functions.
- `compat/`: wire-level differential testing against the oracle.
  `compat/behavior/` holds the scenario tests written for this project.
- `.oracle/`: pristine 19.0 worktree, build and install. Not in git. Never edit.
- `build/`: this tree's Meson build directory. Not in git.

## Commands

```sh
port/tools/pg-configure.sh . build "$PWD/build/install"   # once
port/tools/pg-test.sh build                # build, install, all upstream tests (~4 min)
compat/run-regress.sh                      # oracle vs this tree, wire level (~1 min)
compat/run-regress.sh boolean strings      # same, selected tests only
compat/run-behavior.sh                     # our scenario tests, oracle vs this tree (seconds)
compat/run-behavior.sh --self shop         # selected tests, oracle vs itself: is a new test stable?
port/tests/pg_sys-checks.sh                # compile-time check tests for pg_sys
port/tools/queue.py --next                 # the next segment to port
port/tools/land.py src/backend/lib/foo.c   # switch the build from foo.c to foo.rs
port/tools/gate.sh                         # every check a segment must pass (~6 min)
port/tools/ledger.py                       # regenerate port/ledger.tsv
port/docker/test.sh                        # build and test on Linux
cargo fmt --all --check && PG_BUILD_DIR=$PWD/build cargo clippy --workspace
```

## Things that are easy to get wrong

- Meson is the only supported build. The Makefiles are stale on purpose.
- On macOS, tests need the tree installed first; `pg-test.sh` does that.
- A behavioural difference from 19.0 is a bug even when the new behaviour seems
  better. Improvements come after the port (PLAN.md, phase F).
- Backend Rust is `no_std`, allocates with `palloc`, and must hold nothing with
  a destructor: errors leave by `longjmp`.
