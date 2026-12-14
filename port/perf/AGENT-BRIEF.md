# Brief for a performance sub-agent

You are one of several sub-agents, each in its own git worktree, each with
one optimisation target. The orchestrator merges the results, runs the full
gate and reruns the benchmarks. Read `CLAUDE.md`, `port/perf/README.md` and,
before writing backend code, the parts of `port/RULES.md` on `no_std`,
`palloc`, destructors and `longjmp` (sections 1 to 3 and 7).

## The goal

Rostgres is PostgreSQL 19.0 translated to Rust function by function. It
runs at the speed of the C. Your job is to make your target **measurably
faster than pristine 19.0** (`$A` below), not merely equal to it.

## Hard rules

1. **No visible change.** Same rows, same row order wherever 19.0's order
   is deterministic (hash table iteration order, sort stability, tie
   breaks), same error messages and error positions, same `EXPLAIN` and
   `EXPLAIN ANALYZE` shape, same NOTICEs, same bytes on disk and in the
   WAL, same catalog contents, same statistics counters, same memory
   context names and (as far as tests show them) sizes. No new GUC, no
   changed default. If an idea needs a visible change, do not do it;
   report it.
2. Backend Rust is `no_std`, allocates with `palloc`, and holds nothing
   with a destructor across a call that can `ereport` (errors leave by
   `longjmp`). No new crates from outside the repository (builds are
   offline). No nightly features: the toolchain is stable rustc.
3. Exported functions keep their names and C signatures: C extensions call
   them. You may add new internal functions, and change bodies freely.
4. Keep both Linux and macOS, arm64 and x86-64 correct. CPU-specific code
   needs a portable fallback and the same results.
5. Mark each optimisation with a comment starting `PERF:` that says what
   19.0's code does there and why the new code gives the same result.
6. Do not edit `.oracle/`. Do not commit, do not push, do not touch other
   worktrees or the main checkout. Do not run `port/tools/gate.sh` or the
   whole `meson test`: the orchestrator does that after merging.
7. Do not add code that compares function addresses (`fn_addr == some_fn
   as ...`) without saying so in the report under RISKS: link-time
   optimisation may merge identical functions, and each compared function
   then needs a section of its own.
8. Stay on your target. If you find a promising optimisation elsewhere,
   report it instead of doing it: another agent may be in that file.
9. Be honest in the report. A change that does not measure faster is
   reverted and reported as "tried, no gain".

## Set-up (about 3 minutes)

```sh
W=$PWD            # your worktree
A=/private/tmp/claude-501/-Users-bddicken-dev-oxigres/ca496909-674b-4d24-865d-fb628b1aae53/scratchpad/perf/oracle-install     # pristine 19.0, no cassert: the reference
B0=/private/tmp/claude-501/-Users-bddicken-dev-oxigres/ca496909-674b-4d24-865d-fb628b1aae53/scratchpad/perf/b9-install        # Rostgres before your change (checkpoint 8, bb79f615c8), no cassert, thin LTO
T=/private/tmp/claude-501/-Users-bddicken-dev-oxigres/ca496909-674b-4d24-865d-fb628b1aae53/scratchpad/perf/tpch-template   # TPC-H scale factor 2, loaded
port/tools/pg-configure.sh . build-perf "$W/build-perf/install" -Dcassert=false -Dinjection_points=false
ninja -j 3 -C build-perf install   # rebuild with the same command after each change
```

The machine has 8 cores and is shared with three other agents and at times
a Linux container: keep to `-j 3`, and do not leave servers running.

`A`, `B0` and `T` are shared and read-only: never rebuild, reconfigure or
start a server in them (`tpch.py` works on its own copy of `T`).
`RESULTS.md` and `CHECKPOINTS.md` say what was already changed and
measured, and what earlier agents saw and left undone; read them, and
`git log --oneline perf-cp0..HEAD`, before choosing what to do.

Builds without assertions use thin LTO (`README.md`, "Link-time
optimisation"): a rebuild after one changed file takes about a minute, and
the link runs `port/tools/fn-address-check.py`, which fails the build if a
function whose address is compared lacks a section of its own (`port/RULES.md`
section 3 says what to do then).
`build-perf/` is in `.gitignore`; still check that nothing of it is
in the tree you hand back (`git status` before `git write-tree`).

## Measuring

Three other agents are compiling on the same 8 cores, so a wall-clock
difference of a few percent means nothing on its own.

- `port/perf/single.sh <install> <datadir> "SQL" [runs]` runs SQL in a
  single-user backend and prints **instructions retired**, which barely
  move with machine load. Compare `$A`, `$B0` and your build on the same
  SQL (one data directory per install, e.g. `/tmp/<you>-a`, `/tmp/<you>-b0`,
  `/tmp/<you>-b`). This is the primary measure. Fewer instructions is not
  always faster (cache misses, branches), so also report cycles and time.
- `port/perf/sqlbench.py --a $A --b $W/build-perf/install --only REGEX`
  gives wall-clock medians, both servers in turn; raise `--rounds` to 9 or
  more when the machine is busy. Also run it once with `--a $B0` to see the
  change itself.
- `port/perf/profile.py --install DIR --only REGEX --out-dir /tmp/<you>-prof`
  shows where the time goes. `sample <pid>` by hand works for anything else.
- `port/perf/isweep.py a=$A b0=$B0 b=$W/build-perf/install` gives
  instructions for every workload on several installs in one table (6
  minutes for three): run it once before handing back, to show nothing
  else got slower.
- `port/perf/oltp.sh` counts the instructions of a backend serving short
  statements (pgbench's scripts and sqlbench's two); use it for anything
  on the per-statement path. pgbench's tps is noise on a shared machine.
- **TPC-C** (`README.md`, "TPC-C"): `port/perf/tpcc.py run --a $A --b
  $W/build-perf/install --template ${T%/tpch-template}/tpch/tpcc30/template` is wall-clock,
  10 minutes, and only means something on an idle machine: ask the
  orchestrator to run it rather than running it beside other agents.
- **TPC-H** (`README.md`, "TPC-H"; this batch's targets come from it):
  `port/perf/tpch.py icount --template $T --only 1,18 a=$A b0=$B0 b=$W/build-perf/install`
  gives instructions per query in a single-user backend, no parallel
  workers, about 1.5 s per query and install; this is the measure to
  iterate on. `port/perf/tpch.py run --a $A --b $W/build-perf/install
  --template $T --only 1,18 [--workers 0]` gives wall-clock medians and
  checks that both servers return the same rows; each server takes 1 GB of
  shared memory while it runs, so run it sparingly and never two at once.
  Before handing back run `icount` over all 22 queries (`a=$A b0=$B0 b=...`)
  and `run` over all 22 once (4 minutes), and put both tables in the report.
  To see where a query's time goes, start a server on a copy of `T`
  (`cp -c -R $T /tmp/<you>-tpch`; settings as in `tpch.py`'s `SETTINGS`,
  `max_parallel_workers_per_gather = 0`), run the query in a loop from
  `psql`, and `sample <backend pid> 5`. Do the same with `$A`: where C
  spends less in the same function is where to look first.
- Add a workload to `sqlbench.py` if your target is not covered, and say so.

## Checking that nothing changed

All of these on your `build-perf` build, all must pass:

```sh
cargo fmt --all --check
PG_BUILD_DIR=$W/build-perf cargo clippy --quiet --offline --workspace -- -D warnings
meson test -C build-perf --suite setup --suite regress --print-errorlogs      # core regression suite, ~1 min
compat/run-behavior.sh --a "$A" --b "$W/build-perf/install"                   # 159 scenario tests: every one "identical"
```

plus any upstream suite that covers your target (`meson test -C build-perf
--list` shows them; run the ones that apply, e.g. `--suite isolation`,
`--suite plpgsql`, `--suite recovery`). Where the code path has thin test
coverage, write a query set that exercises your change and diff its output
between `$A` and your build.

## Running long commands

Run test suites and benchmarks in the foreground, or wait for them inside
the same turn. Never end a turn with "waiting for X to finish": nothing
wakes you, and the orchestrator receives that sentence as your result. End
your turn only with the report below. Do not stop or restart Docker
(colima); other jobs use it.

## Handing back

When done, run `git add -A && git write-tree` in your worktree (do not
commit) and end with a report in this form:

```
TREE: <tree id>
BASE: <commit your worktree started from>
FILES: <files changed>
WHAT: <each optimisation, one or two lines>
NUMBERS: <per workload: instructions and time for A, B0 and yours>
CHECKS: <which commands above passed; anything not run>
TRIED, NO GAIN: <what you measured and dropped>
RISKS: <where behaviour could differ, and how you ruled it out>
IDEAS: <further optimisations seen but not done, with expected gain>
```
