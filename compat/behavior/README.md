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
compat/run-behavior.sh --protocol binary   # same tests, extended protocol, binary results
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
| `--@ restart [fast\|immediate\|smart]` | Close every session, stop the server in that mode and start it again. `immediate` is a crash: the server recovers from its WAL. |
| `--@ snapshot` | Run the state probe here as well as at the end. |
| `--@ config NAME = VALUE` | A `postgresql.conf` line for this test's cluster, e.g. `max_prepared_transactions = 5`. |

The directives for one statement (`error`, `unordered`, `bind`, `extended`,
`binary`) can be combined, each on its own line before the statement.

In SQL text, `@RUN@` stands for the cluster's own directory, for statements
that need a file: `COPY t TO '@RUN@/t.csv'`.

`tests/smoke/basics.sql` uses every directive once and is the shortest
complete example.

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
- Statistics views (`pg_stat_*`) are updated late; avoid them or call
  `pg_stat_force_next_flush()` first. `pg_stat_activity` is the exception: it
  is current, and joining it to `pg_locks` on `pid` names the session
  (`application_name`) that holds a lock.
- Before `--@ restart immediate`, make the last statement a committed write.
  The commit forces everything before it to disk; without it, how much of the
  WAL survives the crash depends on timing, and with it transaction IDs, OIDs
  and sequence values afterwards.
- A statement that waits for a lock held by another session of the test
  never returns, and the step times out after two minutes (`--step-timeout`).
  Blocked statements are not supported yet; use `NOWAIT`, `SKIP LOCKED` and
  the `pg_try_advisory_lock` functions.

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

## What every cluster is given

`initdb --username=postgres --auth=trust --encoding=UTF8 --locale=C`, then:
`fsync = off`, `autovacuum = off`, `max_connections = 40`,
`shared_buffers = 128MB`, `timezone = 'UTC'`, `datestyle = 'iso, mdy'`.
Everything else is the default, parallel query included.

## Not there yet

- Statements that block on another session (as upstream's isolation tester
  does), and cancelling them.
- Fetching a portal in pieces, named prepared statements, pipelining.
- A second look at the data directory itself: page images and WAL records
  compared after a test, a cluster written by one server and opened by the
  other, replication between the two. The per-test clusters are made for it.
- A list of positions known to vary, like `compat/regress.volatile`. So far
  the rule is that a test must not produce any.
