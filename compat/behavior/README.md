# The behavior suite

Scenario tests of our own, run against two servers and compared statement by
statement. A test loads data and then does what an application would: reads,
writes, schema changes, transactions, several sessions, a restart. The oracle
(pristine PostgreSQL 19.0) says what the right answer is at every step; this
tree must give the same one.

It complements the two things that already exist. Upstream's regression suite
checks each feature on its own with small inputs. `compat/run-regress.sh`
replays that same suite through a recording proxy. This suite is the place for
long sequences of mixed operations on realistic data, where what is compared
is also the state those operations leave behind.

```sh
compat/run-behavior.sh                     # every test: oracle against this tree
compat/run-behavior.sh shop                # the tests in tests/shop
compat/run-behavior.sh shop/order_lifecycle
compat/run-behavior.sh --self shop         # oracle against itself (see "A new test")
compat/run-behavior.sh --protocol binary   # same tests, extended protocol, binary both ways
compat/run-behavior.sh --variant spill     # same tests, both servers with almost no work_mem
compat/run-behavior.sh --all-variants      # the default run, then every variant
```

## How it works

For each test and each server the runner (`compat/src/behavior/`) copies a
template cluster that `initdb` made at the start of the run, starts a server
on it, and sends the test's statements one at a time with a wire-protocol
client of its own. Every message the server sends back is kept, one line per
message. Tests run in parallel; the two servers of one test run side by side.

A cluster per test is what makes exact comparison possible. Object IDs,
transaction IDs and the place of every row on disk depend only on that test's
statements, so they are the same on both servers or something is wrong. It
also lets a test restart or crash its server.

Three things are compared, in this order:

1. **The answer to every statement**: column descriptions with type and table
   OIDs, rows in the order sent, command tags, every field of errors and
   notices, the transaction state after the statement, parameter changes,
   notifications, COPY data.
2. **The state probe** (`probe.sql`), run in a fresh connection when the test
   is over and all its sessions are gone: for every table the test made, its
   size on disk and a hash over each row's position, inserting transaction
   and contents; the size of every index; a hash of every system catalog; the
   `pg_class` rows of the test's relations; sequence values; and the next
   transaction ID. The probe changes nothing.
3. **`pg_dump`** of the database, by the oracle's `pg_dump` against both.
4. **The dump, loaded again.** Each server's dump goes into a new database
   on that server with `psql`; what `psql` says, the state probe in the new
   database, and `pg_dump` of it are compared. This is the path every
   upgrade and migration takes, and it rebuilds every table and index from
   scratch.

### The same tests, other ways

Three switches rerun every test without a line of it changing:

- `--protocol extended` sends each statement as Parse/Bind/Execute, which is
  how drivers talk; `--protocol binary` also asks for results in binary
  format and sends `--@ bind` parameters in binary, so that every type's
  send and receive functions run. (The runner gets a parameter's binary form
  from the server itself, on a connection of its own: text in, binary out.)
- `--variant NAME` gives both servers the settings of a section of the
  `variants` file: forced parallel workers, almost no `work_mem`, tiny
  `shared_buffers`, generic plans, planner methods switched off,
  `wal_level = minimal`, an ICU default collation, no checksums. The plans
  change, sometimes the answers' order or an error; both servers must change
  alike.
- `--@ restart ... swap` inside a test hands the data directory to the other
  server.

In these runs the two servers are compared as always, but the tests'
`--@ error` marks are not checked: they describe the default run.

The only things masked are the ones `compat/EXEMPTIONS.md` lists (source file
and line of error reports, backend process IDs, attribute versions) and the
cluster's own directory, which reads `@RUN@` on both sides.

There are no expected-output files. That keeps tests cheap to write in bulk,
but it means a test that fails in the same unintended way on both servers
would pass. So a test must say which statements it means to fail
(`--@ error`), and a statement that raises an error on the oracle without
that mark makes the test INVALID.

## Results

| | |
|---|---|
| `ok` | Both servers gave identical answers at every step. |
| `DIFFERENT` | They did not, or server b crashed, hung, or logged a failed assertion. The report shows the first differing steps as a diff (`-` is a, `+` is b). |
| `INVALID` | The test is at fault: it does not parse, an unmarked statement failed on the oracle, a marked one did not, or the oracle itself stopped. Nothing was learned about server b. |

For tests that did not pass, `target/behavior/<test>/` holds `a.out` and
`b.out`, the complete transcripts, and both server logs. Exit status is 0
only if every test is `ok`.

## Writing a test

A test is a `.sql` file under `tests/`, in a directory named for its area.
Statements end with a semicolon and are split the way psql splits them
(quotes, dollar quotes, comments, parentheses and `BEGIN ATOMIC` bodies are
understood). Each statement is one step. psql's backslash commands are not
available; the one exception is that the data of `COPY ... FROM STDIN`
follows the statement and ends with `\.`.

A test starts in an empty database `postgres` as superuser `postgres`. Lines
starting with `--@` are directives:

| Directive | Meaning |
|---|---|
| `--@ include PATH` | Run another file here. The path is relative to this directory, e.g. `fixtures/shop.sql`. |
| `--@ error [SQLSTATE]` | The next statement is meant to fail, with this SQLSTATE if given. Prefer giving it. |
| `--@ unordered` | The next statement's rows come in no defined order; compare them as a set. |
| `--@ bind V1 V2 ...` | Send the next statement through the extended protocol with these values for `$1`, `$2`, ... Values are text; `NULL` is a null; quote with `'...'` to include blanks. |
| `--@ extended` | Send the next statement through the extended protocol, without parameters. |
| `--@ binary` | Ask for the next statement's results in binary format (implies extended). Can be combined with `bind`. |
| `--@ session NAME [user=U] [dbname=D]` | Statements from here on go to the session NAME, which is connected when first used. The default session is `main`. The session's `application_name` is its name. |
| `--@ disconnect [NAME]` | Close a session and wait until its backend has exited. |
| `--@ restart [fast\|immediate\|smart] [swap]` | Stop the server in that mode and start it again; every session is gone afterwards and reconnects when next used. `fast` and `smart` close the sessions first, so open transactions are rolled back in the ordinary way. `immediate` is a crash: the sessions are still connected and their transactions still open when the server is killed, and it recovers from its WAL. With `swap`, the cluster is started on the *other* server's binaries from then on (until the next `swap`): what one server wrote, the other must open, and after `immediate swap` replay. |
| `--@ async` | Send the next statement and go on as soon as it has either finished or is waiting for a lock. If it waits, its answer is collected by `--@ await`. |
| `--@ await [NAME]` | Collect the answer to the session's `--@ async` statement, waiting for it if need be. Required before the session is used again. |
| `--@ cancel [NAME]` | Send a cancel request, as a client does over a second connection, for the session's `--@ async` statement. |
| `--@ snapshot` | Run the state probe here as well as at the end. |
| `--@ config NAME = VALUE` | A `postgresql.conf` line for this test's cluster, e.g. `max_prepared_transactions = 5`. |
| `--@ errors unchecked` | For generated tests only: this file does not mark its failing statements, and `--@ error` marks in it are ignored. What each statement does is still compared; what is lost is the check that a statement does what its author meant. |

The directives for one statement (`error`, `unordered`, `bind`, `extended`,
`binary`, `async`) can be combined, each on its own line before the statement.

### Statements that wait

A statement that needs a lock another session holds does not answer until
that session lets go. Mark it `--@ async`; the runner sends it and waits
until the server reports its backend as waiting for a lock, so that the next
step cannot overtake it. Then make another session release the lock, and
collect the answer with `--@ await`:

```sql
--@ session a
BEGIN;
UPDATE acct SET balance = balance - 10 WHERE id = 1;
--@ session b
--@ async
UPDATE acct SET balance = balance + 1 WHERE id = 1 RETURNING *;
--@ session a
COMMIT;
--@ await b
```

`--@ error` goes on the `--@ async` statement, whichever step the error
arrives in. A statement that turns out not to wait is simply answered at the
`--@ async` step, and that is compared too: a server that fails to block
shows up as a difference. Several sessions may wait at once; await them in
the order the server will release them.

In a deadlock, the session whose `deadlock_timeout` runs out first is the one
that looks for the cycle and fails. Decide it: give the intended victim
`SET deadlock_timeout = '10ms'` and the other session `'100s'`. Process IDs
in the report are masked.

`--@ async` is for statements that wait for *another session of the test*.
Three kinds of statement should be sent the ordinary way even though they
wait for something:

- One that ends by its own timeout (`lock_timeout`, `statement_timeout`) or
  as the victim of a deadlock. It comes back by itself, and sent with
  `--@ async` its answer would land at the `--@ async` step or at the
  `--@ await` depending on which came first, the answer or the runner's look.
- One that does not wait at all but takes long or cares about other
  sessions' snapshots: `VACUUM`, `CREATE INDEX`, `CREATE INDEX CONCURRENTLY`.
  While an `--@ async` statement runs, the runner asks the server over its
  own connection whether it waits yet, and each question holds a snapshot
  for a moment.
- Under `--protocol extended` an idle transaction keeps the snapshot of its
  last `SELECT` (the portal stays open until the next statement), which
  plain protocol does not. A scene that needs a reader holding only a lock
  should use `LOCK TABLE ... IN ACCESS SHARE MODE`.

`--@ await NAME` and `--@ cancel NAME` act on the named session but do not
make it the current one.

To ask which session waits for what, join `pg_locks` or `pg_stat_activity`
on `application_name`, which is the session's name. Look only at sessions
that are waiting or idle, and show `wait_event` only for those whose `state`
is `active`: an idle session's is set a moment after it answers. While a test has
`--@ async` statements, the runner keeps a connection of its own open, with
the application name `runner`; leave it out of what you select.

`tests/smoke/waiting.sql` shows all of this in sixty lines.

In SQL text, `@RUN@` stands for the cluster's own directory, for statements
that need a file: `COPY t TO '@RUN@/t.csv'`. The server's socket is in that
directory too, so a connection from inside the server (`postgres_fdw`,
`dblink`) uses `host=@RUN@ port=5432 user=postgres`. Say the user: left out,
it is the name of whoever runs the tests.

`tests/smoke/basics.sql` and `tests/smoke/waiting.sql` between them use every
directive once and are the shortest complete examples.

A connection that the server refuses (no such database, connection limit,
`ALLOW_CONNECTIONS false`) is not an error of the statement that needed it:
the refusal is recorded and compared, the statement is not run, and it must
not be marked `--@ error`. The session tries to connect again at its next
statement. A session that is thrown out while connected (`pg_terminate_backend`,
`DROP DATABASE ... WITH (FORCE)`, a session timeout) is different: its next
statement is answered with the FATAL error, which needs its `--@ error` mark,
and the one after that reconnects.

### What makes a good test

- A story, not a list: load, read, change, read again, change the schema,
  read again. Check after each change that it had the effect you meant.
  A hundred statements or more is normal.
- Each read should be able to tell a right answer from a plausible wrong
  one: select the columns that matter, not `count(*)` alone.
- Failures on purpose are as valuable as successes: constraint violations,
  bad casts, permission errors, syntax errors. Error text, detail, hint and
  position are all compared.
- `EXPLAIN` with costs is welcome: it is a very sensitive check of the
  planner. `EXPLAIN ANALYZE` needs `(TIMING OFF, SUMMARY OFF, BUFFERS OFF)`.
- While writing, `--max-report 100` lists every problem of an INVALID test
  instead of the first ten, and `--keep` writes the transcript of a passing
  one, to check that statements return what you think they do.

### What makes a test give the same answers twice

- Give every multi-row read an `ORDER BY` that settles the order completely,
  or mark it `--@ unordered`.
- No clock, no process IDs, no positions in the WAL: `now()`,
  `clock_timestamp()`, `pg_backend_pid()`, `pg_current_wal_lsn()`. Use literal
  timestamps. How much WAL a server writes depends on timing even when the
  statements do not, so no LSN is ever comparable. The one LSN that turns up
  uninvited, `pg_attver=` in `pg_attribute.attoptions`, is masked.
  `random()` is fine after `setseed()`. Transaction IDs, OIDs, `ctid` and
  `relfilenode` are fine and worth looking at.
- `ANALYZE` reads a random sample once a table has more than 30,000 rows, and
  plans follow the statistics. Keep analyzed tables below that.
- Autovacuum is off. Run `VACUUM` and `ANALYZE` yourself where they matter.
- A parallel build of a GIN or BRIN index (`CREATE INDEX`, `REINDEX`,
  `VACUUM FULL`, `CLUSTER`) leaves a `reltuples` in `pg_class` that depends on
  how the workers shared the table. Build those with
  `SET max_parallel_maintenance_workers = 0`. B-tree builds are exact.
- Show parallel plans with plain `EXPLAIN`; under `EXPLAIN ANALYZE` the
  per-worker numbers vary. Run the query itself both ways and compare.
- A GiST index is never the same twice: the server breaks ties between
  equally good pages with a random number, whether the index grows by
  insertion or is built or rebuilt in one go. The state probe therefore
  leaves the size and page counts of GiST indexes out. In a test, compare
  what a GiST index answers, never `pg_relation_size`, `relpages` or its
  pages.
- A table bigger than a quarter of `shared_buffers` (32 MB) is scanned from
  wherever the last scan of it was reported to be. After a parallel scan that
  is a matter of timing: `SET synchronize_seqscans = off` in tests with
  tables that large.
- Statistics views (`pg_stat_*`) are updated late; avoid them or call
  `pg_stat_force_next_flush()` first. `pg_stat_activity` is the exception: it
  is current, and joining it to `pg_locks` on `pid` names the session
  (`application_name`) that holds a lock.
- Before `--@ restart immediate`, make the last statement a committed write.
  The commit forces everything before it to disk; without it, how much of the
  WAL survives the crash depends on timing, and with it transaction IDs, OIDs
  and sequence values afterwards.
- A statement that waits for a lock held by another session of the test
  never returns unless it is sent with `--@ async` (see "Statements that
  wait"); otherwise the step times out after two minutes (`--step-timeout`).

### A new test

1. Write it, and run `compat/run-behavior.sh --self AREA/NAME` until it is
   `ok` three times in a row. `--self` compares the oracle with itself, so
   INVALID means a statement fails that should not, and DIFFERENT means the
   test does not give the same answers twice. Fix the test, not the list of
   exemptions.
2. Run it against this tree: `compat/run-behavior.sh AREA/NAME`. A difference
   now is a bug in the port (or a gap in step 1).

To see that the suite notices a difference at all, give server b a setting of
its own: `compat/run-behavior.sh --self --conf-b "extra_float_digits = -2"`.

### Things that cost time

- Every "database is being accessed by other users" error (55006) comes
  after the server has waited five seconds for the other sessions to leave.
- `CREATE DATABASE` takes a noticeable fraction of a second on these
  assertion-enabled builds, and `pg_dump` at the end of a test writes every
  row of every table.

## What every cluster is given

`initdb --username=postgres --auth=trust --encoding=UTF8 --locale=C`, then:
`fsync = off`, `autovacuum = off`, `max_connections = 40`,
`shared_buffers = 128MB`, `timezone = 'UTC'`, `datestyle = 'iso, mdy'`.
Everything else is the default, parallel query included. Note two defaults of
these builds that are easy to assume wrong: `default_toast_compression` is
`lz4`, and data checksums are on. Tests that name an operating-system locale
(`en_US.UTF-8`, `de_DE.UTF-8`) depend on the machine having it; ICU and the
builtin provider do not.

## Not there yet

- Fetching a portal in pieces, named prepared statements, pipelining.
- A second look at the data directory itself: page images and WAL records
  compared after a test. The per-test clusters are made for it.
- More than one server per test: standbys, replication between the two
  servers, base backups, `pg_upgrade`.
- A list of positions known to vary, like `compat/regress.volatile`. So far
  the rule is that a test must not produce any.
