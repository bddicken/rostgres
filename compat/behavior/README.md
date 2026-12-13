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

### Timing

The suite can also say how long each server took. Normally the two servers
of a test run at the same time, so for timing use `--sides-in-turn` (one
after the other, which one goes first alternating from test to test) and
`--jobs 1`:

```sh
compat/run-behavior.sh --jobs 1 --sides-in-turn --timings t.tsv --step-timings s.tsv
```

- `--timings FILE` writes one line per test and server: the seconds spent
  copying the template cluster and starting the server (`setup`), in the
  test's own steps (`script`), in the state probe, `pg_dump` and restore that
  close every test (`closing`), and in shutting the server down (`stop`).
- `--step-timings FILE` writes the seconds of every step on each server,
  with its `file:line`: the way to find the statements where the two
  differ.

Times include the client and the runner. A difference only means
something when it is larger than the difference between two runs of the
same server: compare with `--self`. With `--a`/`--b` pointing at installs
built without `cassert` the numbers are closer to production. Rust's
overflow and pointer checks are on in `cassert` builds and cost time
there that C's `Assert` does not.

## Writing a test

A test is a `.sql` file under `tests/`, in a directory named for its area.
Statements end with a semicolon and are split the way psql splits them
(quotes, dollar quotes, comments, parentheses and `BEGIN ATOMIC` bodies are
understood). Each statement is one step. psql's backslash commands are not
available there; the data of `COPY ... FROM STDIN` follows the statement and
ends with `\.`. What psql itself should run goes in a `--@ psql` block (see
"psql").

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
| `--@ session NAME [user=U] [dbname=D] [password=P]` | Statements from here on go to the session NAME, which is connected when first used. The default session is `main`. The session's `application_name` is its name. The password, a word without blanks, is given if the server asks for one (cleartext or SCRAM-SHA-256; see "Passwords"); `password=` alone takes it away. |
| `--@ disconnect [NAME]` | Close a session and wait until its backend has exited. |
| `--@ restart [fast\|immediate\|smart] [swap]` | Stop the server in that mode and start it again; every session is gone afterwards and reconnects when next used. `fast` and `smart` close the sessions first, so open transactions are rolled back in the ordinary way. `immediate` is a crash: the sessions are still connected and their transactions still open when the server is killed, and it recovers from its WAL. With `swap`, the cluster is started on the *other* server's binaries from then on (until the next `swap`): what one server wrote, the other must open, and after `immediate swap` replay. |
| `--@ async` | Send the next statement and go on as soon as it has either finished or is waiting for a lock. If it waits, its answer is collected by `--@ await`. |
| `--@ await [NAME]` | Collect the answer to the session's `--@ async` statement, waiting for it if need be. Required before the session is used again. |
| `--@ cancel [NAME]` | Send a cancel request, as a client does over a second connection, for the session's `--@ async` statement. |
| `--@ snapshot` | Run the state probe here as well as at the end. |
| `--@ config NAME = VALUE` | A `postgresql.conf` line for this test's cluster, e.g. `max_prepared_transactions = 5`. |
| `--@ not under VARIANT...` | Do not run this test under those settings variants (see "The same tests, other ways"). For a test that looks at something the variant makes vary, or that becomes too slow. Say why in a comment. |
| `--@ errors unchecked` | For generated tests only: this file does not mark its failing statements, and `--@ error` marks in it are ignored. What each statement does is still compared; what is lost is the check that a statement does what its author meant. |
| `--@ prepare NAME [OID...]` | Parse the next statement as the prepared statement NAME and Describe it, then Sync. Nothing is executed. The OIDs are parameter types to give in Parse (0: let the server infer it); by default all are inferred. |
| `--@ execute NAME [V1 V2 ...]` | A step of its own, no statement follows: Bind the prepared statement NAME (made by `--@ prepare` or by SQL `PREPARE`) with these parameter values, written as for `--@ bind`, Describe the portal, Execute, Sync. |
| `--@ close [portal] NAME` | A step of its own: Close the prepared statement (or the portal) NAME, Sync. |
| `--@ rows N` | Before a statement or an `--@ execute`: fetch the result N rows at a time. Execute with a row limit of N, again after each PortalSuspended, until the portal is done; then Sync. Implies the extended protocol. |
| `--@ portal NAME` | Before a statement or an `--@ execute`: Bind into the named portal NAME and Describe it, Sync; do not execute it. |
| `--@ fetch PORTAL [N]` | A step of its own: Execute the named portal, at most N rows of it (all if N is left out), Sync. |
| `--@ pipeline` ... `--@ end pipeline` | The statements and `--@ execute`, `--@ close`, `--@ fetch` steps in between are sent back to back by the extended protocol, with one Sync at the end, and only then is the answer read. One step. |
| `--@ sync` | Inside a pipeline: a Sync here, and the pipeline goes on. |
| `--@ psql [OPTION...]` ... `--@ end psql` | The lines in between are given to psql as they are. One step: everything psql prints is compared. See "psql". |
| `--@ hba LINE` | A line for the top of this test's `pg_hba.conf`, e.g. `local all alice scram-sha-256`. The cluster listens only on a Unix socket, so the lines are `local` ones. |

The directives for one statement (`error`, `unordered`, `bind`, `extended`,
`binary`, `async`, `prepare`, `rows`, `portal`) can be combined, each on its
own line before the statement; `error`, `unordered`, `binary`, `async`,
`rows` and `portal` also before an `--@ execute`, and `error`, `unordered`
and `async` before an `--@ fetch`. Combinations that make no sense
(`--@ bind` with `--@ prepare`, `--@ rows` with `--@ portal`) are refused.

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

`tests/smoke/basics.sql`, `tests/smoke/waiting.sql` and
`tests/smoke/protocol.sql` between them use every directive once and are the
shortest complete examples.

A connection that the server refuses (no such database, connection limit,
`ALLOW_CONNECTIONS false`) is not an error of the statement that needed it:
the refusal is recorded and compared, the statement is not run, and it must
not be marked `--@ error`. The session tries to connect again at its next
statement. A session that is thrown out while connected (`pg_terminate_backend`,
`DROP DATABASE ... WITH (FORCE)`, a session timeout) is different: its next
statement is answered with the FATAL error, which needs its `--@ error` mark,
and the one after that reconnects.

### Prepared statements, portals and pipelines

Drivers rarely send a statement as one Query. They prepare it under a name
once and execute it many times, fetch large results a few rows at a time,
and send several statements before reading any answer. Each of these is a
directive, and each step's transcript shows every message the server
answered with (ParseComplete, ParameterDescription, BindComplete,
PortalSuspended, CloseComplete):

```sql
--@ prepare by_id
SELECT id, name FROM t WHERE id <= $1 ORDER BY id;
--@ execute by_id 2
--@ rows 3
--@ execute by_id 7
--@ close by_id
```

Prepared statements and named portals belong to the session, so they are
used through the same `--@ session`. Protocol-level statements and SQL
`PREPARE`, portals and SQL cursors share their namespaces, so `--@ execute`
runs a statement made by `PREPARE`, and `--@ fetch` reads a cursor made by
`DECLARE`.

`--@ rows N` fetches a whole result in pieces within one step. The server
answers only on Flush or Sync, and a Sync outside a transaction block ends
the transaction and the portal with it, so the runner sends Execute and
Flush, reads up to PortalSuspended (and sends the next Execute) or the end,
and sends the Sync last. A named portal (`--@ portal`) outlives its step
only inside a transaction block; then `--@ fetch` executes a piece of it per
step, with other statements in between if you like.

A pipeline is one step whose answer is everything up to the last
ReadyForQuery:

```sql
--@ pipeline
--@ bind 1 10
UPDATE acct SET balance = balance - $2 WHERE id = $1;
--@ error 23514
UPDATE acct SET balance = balance - 1000 WHERE id = 2;
SELECT 'never answered';
--@ sync
SELECT count(*) FROM acct;
--@ end pipeline
```

Everything up to a Sync is one implicit transaction. After an error the
server skips everything up to the next Sync, so the statements after it get
no answer at all and the ones before it are rolled back; after the Sync it
goes on. `--@ error` goes on the statement that fails: the runner works out
from the order of the answers which statement each message answers. An
error at the Sync itself (a deferred constraint checked at commit) counts as
the last statement's before it. `--@ unordered` and `--@ binary` work per
statement inside a pipeline; `--@ async` goes before `--@ pipeline` and
applies to the whole of it. Not allowed inside: `--@ rows`, COPY FROM STDIN,
and anything that is not a statement or a protocol step (`session`,
`restart`, `await`, ...).

Under `--protocol extended` and `binary` these steps go as they are, with
results in binary under `binary`. Parameters of an `--@ execute` go in
binary when the session prepared the statement with `--@ prepare` (the
runner then knows their types); parameters inside a pipeline always go as
text.

### psql

The runner's own client does not know psql's backslash commands. A test that
wants them hands a block to the real psql:

```sql
--@ psql
\d+ orders
\df+ order_total
SELECT count(*) FROM orders \gset
\echo :count
--@ end psql
```

The same psql, the reference installation's, is run against each server, so
a difference in what it prints is the server's doing: `\d` and its family
are catalog queries, some of them large, and `\copy`, `\gdesc`, `\bind`,
`\lo_import` and others each use the protocol in their own way. The block
is one step. What is compared is every line psql prints, standard output
and standard error in the order they were written, and how psql ended.

- psql reads the block from its standard input, as `psql < file` would. It
  is started with `--no-psqlrc`, `ON_ERROR_STOP=1`, `LC_ALL=C`, and connects
  as the current session would (its user, database and password), but in a
  **connection of its own**: it does not see the session's temporary tables,
  open transaction or settings, and it is gone when the block ends.
  Its working directory is `@RUN@`, and a `\c` that names no host finds
  this cluster.
- Words after `--@ psql` are more command-line options, split at blanks
  (there is no quoting, so a value cannot hold a blank):
  `--@ psql --csv`, `--@ psql --tuples-only --no-align`,
  `--@ psql --echo-hidden`.
- Because of `ON_ERROR_STOP`, psql stops at the first command that fails,
  SQL or backslash, and ends with an error. A block where that is meant is
  marked `--@ error` before `--@ psql`; an unmarked block whose psql ends
  with an error on the reference server makes the test `INVALID`. A block
  that goes on past errors says so itself with `\set ON_ERROR_STOP off`;
  the errors are then compared like any other output, and nothing checks
  that they were meant.
- `@RUN@` is the cluster directory, as everywhere, in the block and in the
  options.
- No other directive can be inside the block.
- A `\copy ... from stdin` is followed by its data and a `\.` line even
  when the command is meant to fail: psql skips input up to the next `\.`
  either way, and would swallow the rest of the block.
- In a quoted `\echo` argument psql reads a backslash as an escape; a label
  that names a command is written `'\\gset'`.
- Keep a block to one subject, so that a difference points at little: one
  family of describe commands, not all of them.

Two things are masked in what psql prints, as they are left out of the wire
comparison: the file and line of a `LOCATION:` line (verbose errors; the
routine name is compared), and the process ID in the report of a
notification.

What must stay out, because it differs between two runs of one server:
`\conninfo` (a process ID), `\timing`, `\watch` (it prints the time),
`\l+` and `\db+` (the size of a database's directory), `\di+` of a GiST
index (see `compat/EXEMPTIONS.md`), and anything that asks for input
(`\prompt`, `\password`, `\e`).

The settings variants apply, since they are the server's. `--protocol` does
not: psql chooses its own messages.

### Passwords

Clusters are made with `trust` authentication. `--@ hba` lines go at the
top of the test's `pg_hba.conf`, below one the runner keeps for itself
(`local all postgres trust`, for the state probe, pg_dump and the default
session), and above the ones initdb wrote. A session logs in with the
`password=` of its `--@ session` line: the runner answers a cleartext
request and does SCRAM-SHA-256 itself (without channel binding).

```sql
--@ hba local all alice scram-sha-256
CREATE ROLE alice LOGIN PASSWORD 'SCRAM-SHA-256$4096:...';
--@ session a user=alice password=secret
SELECT current_user, system_user;
```

A login the server refuses is recorded like any refused connection, with
the FATAL error, and the statement that wanted it is not run. Where the
runner gives up itself, the transcript says why: the server asks for a
password and the session has none, or asks for MD5, which the runner does
not answer (its salt is masked). The SCRAM messages that carry nonces and
proofs are recorded as their length only.

A password given in plain text is stored with a random salt, and the state
probe hashes `pg_authid`. So give roles a verifier made beforehand (SCRAM
stores one as given; `tests/protocol/authentication.sql` says how its were
made) or an MD5 hash (`'md5' || md5(password || rolename)`, no salt), and
before the test ends set any password made from plain text to one of those,
or to NULL, or drop the role. Compare only the fixed parts of a fresh
verifier: its mechanism, iteration count and lengths.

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
- Name the tables you vacuum, analyze, reindex or cluster. Where the rows of
  the system catalogs lie on disk is not the same twice: a catalog page is
  pruned by whichever backend reads it next, and what a backend reads
  depends on what it has cached. After a parallel query the leader has
  cached the row types and relations of only the part of the scan it did
  itself, and an idle session that falls far behind on invalidations is made
  to drop its whole cache. `VACUUM` or `ANALYZE` without a table name also
  processes the catalogs, and a catalog that one server's `VACUUM` truncates
  and the other's does not costs a transaction ID there (the lock it takes
  to truncate is logged for standbys, and that needs one), so every later
  transaction ID, `xmin` and `relfrozenxid` differs. `REINDEX SCHEMA`,
  `REINDEX DATABASE`, `REINDEX SYSTEM` and `CLUSTER` without a table take the
  tables in the order their rows lie in `pg_class`.
- Rows land in a table in the order the query that feeds it produces them,
  and the state probe compares where every row is. `CREATE TABLE ... AS` and
  `INSERT ... SELECT` need an `ORDER BY` whenever the feeding plan could be
  parallel or could read a GiST index.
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

- MD5 authentication, SCRAM channel binding, and connections over TCP or
  SSL.
- A second look at the data directory itself: page images and WAL records
  compared after a test. The per-test clusters are made for it.
- More than one server per test: standbys, replication between the two
  servers, base backups, `pg_upgrade`.
- A list of positions known to vary, like `compat/regress.volatile`. So far
  the rule is that a test must not produce any.
