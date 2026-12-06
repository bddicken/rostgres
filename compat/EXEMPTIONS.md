# Allowed differences

The complete list of ways this tree may differ, as seen by a client, from
PostgreSQL 19.0. Anything not listed here is a bug.

Each entry says what differs, why, and where the comparison tooling accounts
for it. Adding an entry is a decision, not a convenience: it needs the same
review as a code change.

## Differences in what the server sends

| What | Why | Where handled |
|---|---|---|
| Source file name in error and notice reports (field `F`; shown as `LOCATION:` by psql in verbose mode, and in the server log with `log_error_verbosity = verbose`) | A ported function lives in `name.rs`, not `name.c`. | `compat/src/trace.rs`, `render_fields` |
| Source line number in error and notice reports (field `L`) | Line numbers of the Rust file. | same |
| The file name and line number inside the text of the PANIC `stuck spinlock detected at %s, %s:%d` (the function name in it is the C's) | The same difference as fields `F` and `L`, in the one message that carries them in its text: `init_local_spin_delay` records where the spin delay was set up, and that is a place in a `.rs` file. No test can reach it (a spinlock stuck for minutes). Decided 2026-12-06 (`port/DECISIONS.md`, 8). | not masked: nothing compares it |
| The recursion depth at which a stack-depth check fires: how many levels of a recursive statement, expression or data value are accepted before `stack depth limit exceeded` (or a message a caller makes of it, such as `regular expression is too complex`), and so how many context lines such an error carries | A ported function's stack frame is not the size of the C's, and a `PG_TRY` in Rust costs two more frames. PostgreSQL builds already differ from one another here (compiler, optimisation level, `max_stack_depth`), and nothing may depend on the depth. That the check fires, and the error it raises, are not exempt. Decided 2026-12-06 (`port/DECISIONS.md`, 8). | not masked: the regression replay still compares the context of `select infinite_recurse()`, which is equal today; if a port moves it, mask that message's context lines in `compat/regress.volatile` instead of tuning frames |

## Differences only in the server log

| What | Why |
|---|---|
| The condition text in the `TRAP: failed Assert("...")` line of an assert-enabled build | It is the Rust expression, not the C one. A failed assertion is a crash in either case. |
| After an error in the WAL summarizer's main loop, on a timeline that has become historic: one `DEBUG1` message that the macOS oracle logs a second time and this tree does not (the oracle also leaks a small array there) | `WalSummarizerMain` reads three locals after its `sigsetjmp` that are not `volatile`, so what they hold after an error is the C compiler's choice: the clang build starts again from their initial values, a GCC build keeps the last values stored. Both are 19.0. The port keeps the last values (`port/RULES.md` section 7). No test reaches it. Decided 2026-12-06 (`port/DECISIONS.md`, 8). |

The routine name (field `R`) is **not** exempt. Ported functions report the
name of the C function (`pg_func!`).

## Masked because they differ between any two servers

These are not differences between Postgres and this tree. They differ between
two runs of the same binary, so comparing them would only produce noise.

| What | Where handled |
|---|---|
| BackendKeyData: process ID and cancel key | `render_backend` |
| NotificationResponse: process ID of the notifying backend | `render_backend` |
| Process IDs in the text of a deadlock report (`Process N waits for ...; blocked by process N.`) | `Runner::render` in `compat/src/behavior/mod.rs` |
| SASL exchange payloads (nonces, proofs) and password messages | `render_backend`, `render_frontend` |
| The salt in a request for an MD5 password | `compat/src/behavior/mod.rs` |
| The per-run work directory, wherever it appears in a message | `apply_masks`, `--mask` |
| Message positions listed in `compat/regress.volatile` (timestamps and statistics counters the regression tests read back) | `compat compare --volatile` |
| Attribute versions: the number after `pg_attver=` in `pg_attribute.attoptions`. It is the WAL position at which the column was created, and the amount of WAL written before a statement depends on timing: a transaction that writes only its commit record (`NOTIFY`, `pg_current_xact_id()`) commits asynchronously, hint bits for nearby transactions wait until the WAL writer has flushed it, and with data checksums a hint bit set later costs a full-page record that one set earlier did not. Found by the behavior suite comparing the oracle with itself. | `Runner::mask` in `compat/src/behavior/mod.rs`; `compat/behavior/probe.sql` |

| The size of a GiST index and the `relpages`, `reltuples`, `relallvisible` that `pg_class` records for it. Where several pages suit a new entry equally well, `gistchoose` picks one with a random number, so the same statements build a different index each time. Found by the behavior suite comparing the oracle with itself. What the index answers is compared as usual. | `compat/behavior/probe.sql` |

## Differences in values PostgreSQL does not define

| What | Why |
|---|---|
| The magnitude, not the sign, of the integer returned by comparison support functions that return `memcmp()` or `strcmp()` directly, such as `uuid_cmp(a, b)` | C defines only the sign. A C compiler that inlines the comparison returns -1, 0 or 1 (clang on arm64 does, for a 16-byte `memcmp`); the C library's function returns a byte difference. PostgreSQL builds already differ from one another here, and nothing may depend on the magnitude. The port calls the C library's function. |
| The sign bit and payload of a NaN that results from a floating-point operation on two NaN operands. Found in `line_in` for a line given by two points with NaN coordinates, such as `'((-nan,-3),(2,nan))'`: the `C` coefficient is NaN in both, with a different sign bit. Visible only in binary output (`line_send`); the text form is `NaN` either way. | C and IEEE 754 do not say which operand's NaN an operation returns. The CPU returns one of them according to operand order (arm64 `fmul` the first), and a C compiler may order the operands of a commutative operation as it likes: in the oracle's binary clang inlined `line_construct` into `line_in` and swapped the operands of `m * pt->x`; the same source compiled out of line does not. PostgreSQL builds already differ from one another here. The port keeps the operand order of the C source. Decided by the integrator on 2026-12-01 while the owner was away; kept under the owner's hand-over of the open decisions on 2026-12-06 (`port/DECISIONS.md`, 8). |

## Differences from a stock build on arm64 only

| What | Why |
|---|---|
| The last bit of some floating-point results, for example `random_normal(mean, stddev)` with non-default arguments | Stock arm64 builds let the C compiler fuse a multiply and an add into one instruction; x86-64 builds do not, and Rust never does. This tree and its oracle are built with `-ffp-contract=off`, so results on arm64 equal what x86-64 Postgres computes. Postgres's own tests already tolerate this difference between platforms. |

## Not yet decided

- `version()` and `pg_config` output. Today they are identical because the
  build is still Postgres's. They will need an entry once the build
  identifies itself differently.
