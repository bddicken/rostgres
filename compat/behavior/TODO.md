# Behavior suite: test tasks

Working list, started 2026-12-01. Scope for now: single-node behaviour.
Replication, standbys, base backups and failover come later and are not on
this list.

Status: `[ ]` open, `[~]` in progress, `[x]` done (test is in the suite, `ok`
against the oracle itself and against this tree).

## Runner features the tests below need

- [x] R1. Statements that wait for a lock: send without waiting for the
  answer (`--@ async`), collect the answer later (`--@ await`), so tests can
  show lock waits, lock queues and deadlocks.
- [x] R2. Cancel requests over the wire protocol (`--@ cancel`).
- [x] R3. Restart a cluster on the other server's binaries (`--@ restart ... swap`):
  a data directory written by one server opened by the other, and WAL written
  by one replayed by the other.
- [x] R4. Mask process IDs in the text of deadlock reports.

## Wave 1: areas the suite covers thinly

- [x] T1. `volume/large_data`: a few hundred thousand rows. Sorts and hash
  joins and hash aggregates that spill to disk (small `work_mem`), parallel
  sequential/index scans, parallel aggregates and joins, parallel index
  build, B-trees several levels deep, large TOASTed values, bulk
  UPDATE/DELETE and VACUUM, `CLUSTER`, `VACUUM FULL`.
- [x] T2. `plpgsql/language`: control flow, exception blocks and
  subtransactions, `GET DIAGNOSTICS`, `RAISE` at every level with all
  options, cursors and `FOR` loops, dynamic SQL, `RETURN NEXT`/`RETURN QUERY`,
  record and composite variables, arrays, polymorphic and variadic
  functions, procedures with `COMMIT`/`ROLLBACK`, `DO` blocks, error
  positions and contexts.
- [x] T3. `plpgsql/triggers`: row and statement triggers of every timing,
  `INSTEAD OF` triggers on views, transition tables, constraint and deferred
  triggers, trigger firing order, recursion, `WHEN` clauses, enabling and
  disabling, triggers on partitioned tables, updatable views and
  `WITH CHECK OPTION`.
- [x] T4. `settings/output_formats`: `TimeZone`, `DateStyle`,
  `IntervalStyle`, `bytea_output`, `extra_float_digits`, `lc_monetary`,
  `lc_numeric`, `lc_time`; `to_char`, `to_date`, `to_timestamp`, `to_number`
  with every kind of format pattern; date/time arithmetic across DST changes
  in named zones; `SET`/`SET LOCAL`/`RESET`/`ALTER ROLE ... SET`.
- [x] T5. `databases/databases_and_tablespaces`: `CREATE DATABASE` with
  templates, encodings, locale providers, `ALTER DATABASE`, connecting to
  several databases, `DROP DATABASE`; tablespaces under `@RUN@`, moving
  tables and indexes between them, default tablespaces, errors.
- [x] T6. `security/privileges`: grants on every kind of object, column
  privileges, default privileges, role membership with and without
  inheritance, `SET ROLE`, predefined roles, `SECURITY DEFINER` and
  `SECURITY INVOKER` functions and views, row-level security in depth,
  `REASSIGN OWNED`/`DROP OWNED`, the `has_*_privilege` functions.

## Wave 2: areas the suite does not touch at all

- [x] A1. `encodings/encodings`: databases in LATIN1, EUC_JP, SQL_ASCII and
  others; `client_encoding` conversion in both directions; characters that do
  not convert; invalid byte sequences; `convert`, `convert_from`,
  `convert_to`; string functions on multibyte text.
- [x] A2. `extensibility/user_defined`: user-defined aggregates (plain,
  ordered-set, moving, with combine functions), operators, operator classes
  and families, casts, range and multirange types, domains over everything.
- [x] A3. `extensibility/rules_and_event_triggers`: rewrite rules of every
  kind, views built on rules, event triggers for `ddl_command_start`,
  `ddl_command_end`, `sql_drop`, `table_rewrite`.
- [x] A4. `sqljson/sql_json`: `JSON_TABLE`, `JSON_VALUE`, `JSON_QUERY`,
  `JSON_EXISTS`, the constructors, `IS JSON`, with every `ON EMPTY`/`ON ERROR`
  clause; jsonpath in depth.
- [x] A5. `xml/xml`: the `xml` type, `XMLPARSE`, `XMLSERIALIZE`, the
  constructors, `xpath`, `XMLTABLE`, `xmlagg`, `table_to_xml` and friends,
  malformed documents.
- [x] A6. `foreign/foreign_data`: `file_fdw`, `postgres_fdw` looping back to
  the same server (reads, writes, pushdown shown by `EXPLAIN VERBOSE`,
  `IMPORT FOREIGN SCHEMA`), user mappings, `dblink`.
- [x] A7. `objects/large_objects`: create, write, read, seek, truncate,
  unlink, import and export under `@RUN@`, ownership and privileges,
  `pg_largeobject` contents.
- [x] A8. `queries/tablesample`: `BERNOULLI` and `SYSTEM` with `REPEATABLE`,
  `tsm_system_rows`, sampling under joins and in views.

## Wave 3: needs the runner features above

- [x] L1. `sessions/lock_waits`: lock waits and the order in which waiters
  are served, every table lock mode against every other, row locks with
  waiting, deadlocks, `lock_timeout`, `statement_timeout`,
  `idle_in_transaction_session_timeout`, cancel requests,
  `pg_cancel_backend`, `pg_terminate_backend`, blocked DDL.
- [x] L2. `sessions/concurrent_writes`: what a waiting `UPDATE`/`DELETE`/
  `INSERT ... ON CONFLICT`/`MERGE` does once the other transaction commits or
  rolls back, at each isolation level; unique-key waits; foreign-key locks.
- [x] L3. `recovery/crash_matrix`: a crash at many points in the life of a
  table (mid-load, after `TRUNCATE`, during index build, with two-phase
  transactions, with subtransactions), with pages inspected through
  `pageinspect` afterwards.
- [x] L4. `recovery/other_binary`: the same kinds of story, with each
  restart switching to the other server's binaries.

## Round 2 (2026-12-01): making it more robust

Every area of the server counts the same: the port will replace all of it.

### Multiply what the existing tests do

- [x] M1. Variants: run the whole suite under other server settings, the
  same on both servers (forced parallel workers, tiny `work_mem`, small
  `shared_buffers`, generic plans, planner methods switched off,
  `wal_level = minimal`, an ICU default collation, no data checksums).
- [x] M2. Binary input: in `--protocol binary`, send parameters in binary
  format, so that the types' receive functions are exercised.
- [x] M3. Restore: load each test's `pg_dump` output into a fresh database
  on each server and compare that database's state and dump as well.

### Generated tests

- [x] G1. Every function and operator in the catalog against boundary values
  of its argument types.
- [x] G2. Every cast in `pg_cast`; every type's text and binary round trip.
- [x] G3. Every aggregate under every window frame mode.
- [ ] G5. Put back the 400 generated calls that raise an internal error
  (XX000) on the oracle (`gen/catalog-excluded.tsv`): the port has to raise
  the same ones. Also not generated yet: receive functions, array casts,
  aggregate combine/serialize functions.
- [x] G4. Seeded random queries over the shop fixture.

### More scenario tests

- [x] S1. `stories/timeseries` (partitions rolling in and out) and
  `stories/job_queue`.
- [x] S2. `stories/multi_tenant` (row-level security), `stories/ledger`,
  `stories/document_store` (jsonb).
- [x] S3. `soak/`: several thousand seeded operations on one schema, with the
  state probe every few hundred steps; the generator is checked in.
- [x] S4. `queries/temporal_keys`, `queries/partitionwise`,
  `queries/explain_formats`, and `COPY ... FREEZE`.
- [x] S5. `contrib/data_types`: hstore, ltree, citext, pg_trgm, cube,
  intarray, pgcrypto, btree_gin/gist, unaccent, fuzzystrmatch, seg, isn.
- [x] S6. `types/full_text_search`, `types/geometric`.
- [x] S7. `volume/large_values`: single values near the size limits, very
  wide tables and rows.
- [ ] S8. Split the tests above 400 statements so a failure points at less.
- [ ] S9. Page-level checks (`pageinspect`) in the write-heavy tests.

- [x] S10. `sessions/visibility`: every stage of a row's life as seen by
  concurrent transactions at each isolation level.

### Open

- [ ] V1. Under `--variant smallbuf`, `soak/seed_3` once differed between the
  oracle and this tree in where the rows of one table were placed (seven
  steps, from the state probe at step 2312 on); the run before it had been
  identical. Probably timing under buffer eviction, but not yet reproduced
  with the oracle against itself, so not yet known to be that.
- [ ] V2. Byte-level comparison of the data files and the WAL after each
  test, with LSNs, checksums and hint bits masked. Considered 2026-12-01 and
  left for later.

### Protocol, needs runner work first

- [x] P1. Named prepared statements and portals, fetching in pieces.
- [x] P2. Pipelining.
- [x] P3. Password and SCRAM authentication, `pg_hba.conf` rules.

## Round 3 (2026-12-01): psql and what else clients send

The standard psql, the reference installation's, run against both servers
(`--@ psql` ... `--@ end psql`).

- [x] Q1. Runner: the `--@ psql` block.
- [x] Q2. `psql/describe` (relations), `psql/describe_objects` (everything
  else) and `psql/describe_system` (what initdb leaves): every describe
  command (`\d` and its family, `\sf`, `\sv`, `\l`, `\z`) with its
  modifiers and patterns. Left out: GiST, the whole of `\dfS` and `\dOS`
  (megabytes; patterns instead), `\l+`, `\db+`.
- [x] Q3. The other commands that use the server in their own way:
  `psql/copy`, `execution`, `extended` (`\bind`, `\parse`, pipelines),
  `variables`, `errors`, `session` (`\c`, `\encoding`, notifications),
  `files`, `large_objects`, `output`.
- [ ] Q11. psql pads aligned columns before the runner masks paths. The two
  clusters of a test have paths of equal length, so `@RUN@` is safe; the
  two install prefixes do not, so a test whose aligned psql output showed
  one would differ for that alone. None does today.

Ideas listed the same day, not started:

- [ ] Q4. The schema-reading queries of other clients, captured once and
  replayed: JDBC metadata calls, Rails, Django, SQLAlchemy, Prisma.
- [ ] Q5. The other client programs against both servers: `pg_dump` in
  custom, directory and tar formats with filters, `pg_restore --list`,
  `pg_dumpall`, `vacuumdb`, `reindexdb`, `pg_amcheck`, `pg_checksums`,
  `pg_controldata`.
- [ ] Q6. A seeded protocol fuzzer: malformed, truncated and out-of-order
  messages, a client that vanishes mid-`COPY`, the function-call message.
- [ ] Q7. The server outside SQL: configuration reload, bad values in
  `postgresql.conf`, single-user mode, `postgres -C`, the server log.
- [ ] Q8. Query identifiers: `compute_query_id`, `pg_stat_statements`,
  `EXPLAIN VERBOSE`.
- [ ] Q9. Errors and limits, generated: syntax errors with their positions,
  1,600 columns, 63-byte names, index key size, stack depth.
- [ ] Q10. Features no scenario test uses (by a search for the keywords):
  `CREATE ACCESS METHOD`, `CREATE TRANSFORM`, `COPY ... ON_ERROR`,
  `NULLS NOT DISTINCT`, `DISCARD`, `pg_buffercache`, `pg_prewarm`,
  `uuid-ossp`, procedural languages other than PL/pgSQL. Thin:
  `CREATE STATISTICS`, `SECURITY LABEL`.

## Found in pristine PostgreSQL 19.0

Not differences between the two servers: both do the same. Candidates for
reports upstream, and things the port has to reproduce until then.

- **A server that will not start after a crash.** Roll back a transaction
  that truncated (or created) an unlogged table, then crash within the
  moment before the WAL writer flushes the abort record. Recovery ends with
  `FATAL: could not create file "base/5/NNNNN": File exists` and the
  postmaster exits; a second start succeeds. Eleven lines reproduce it every
  time on macOS:

  ```sql
  CREATE UNLOGGED TABLE u (k int PRIMARY KEY, v text NOT NULL);
  INSERT INTO u SELECT g, 'v' || g FROM generate_series(1, 500) g;
  CREATE TABLE marker (n int);
  --@ session v
  BEGIN;
  TRUNCATE u;
  --@ session main
  INSERT INTO marker VALUES (1);
  --@ disconnect v
  --@ restart immediate
  SELECT count(*) FROM u;
  ```

  Probable mechanism, not confirmed in the source: the abort removes the new
  init fork at once but leaves the new main fork as an empty file until the
  next checkpoint; replay re-creates the init fork and, with no abort record,
  nothing removes either; the step that copies init forks over main forks
  then finds the main fork in its way. The test cannot be in the suite as it
  is, because the reference server itself fails.
- psql's `\flush` always counts as failed: `common.c` has
  `success = PQflush(pset.db)`, and `PQflush` returns 0 when everything was
  sent. Under `ON_ERROR_STOP` psql ends with status 3 and prints nothing.
  Read in the source; `psql/extended` uses `\flush` with `ON_ERROR_STOP`
  off. A client matter: the port keeps psql in C for now.
- pg_dump writes a language created with `HANDLER plpgsql_call_handler` as
  a bare `CREATE LANGUAGE name`, which does not load ("extension ... is
  not available"). Reported by the author of `psql/describe_objects`, which
  avoids it; not looked into.
- `DROP EXTENSION ... CASCADE` fails in a session that has not yet opened a
  dependent GiST index whose operator class takes options (pg_trgm, ltree,
  intarray): 22023 "operator class gist_trgm_ops has no options", or XX000
  "cache lookup failed for function N" in a smaller case. A session that has
  used the index drops it cleanly. Reported by the author of the `contrib`
  tests, which show it; not looked into.
- `JSON_SERIALIZE(jsonb_value RETURNING text)` returns the bytes of jsonb's
  internal form up to the first zero byte, not JSON text (reported by the
  author of `sqljson/sql_json`, which pins the behaviour; not looked into).
- A committed serializable transaction can keep its predicate locks visible
  in `pg_locks` after a `DEFERRABLE` reader it woke has cleaned up (reported
  by the author of `sessions/concurrent_writes`, seen once; not looked into).

## Later, not started

- Replication, standbys, base backups, `pg_upgrade`, failover.
- Which server code the suite executes (coverage build).
