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

- [~] A1. `encodings/encodings`: databases in LATIN1, EUC_JP, SQL_ASCII and
  others; `client_encoding` conversion in both directions; characters that do
  not convert; invalid byte sequences; `convert`, `convert_from`,
  `convert_to`; string functions on multibyte text.
- [~] A2. `extensibility/user_defined`: user-defined aggregates (plain,
  ordered-set, moving, with combine functions), operators, operator classes
  and families, casts, range and multirange types, domains over everything.
- [~] A3. `extensibility/rules_and_event_triggers`: rewrite rules of every
  kind, views built on rules, event triggers for `ddl_command_start`,
  `ddl_command_end`, `sql_drop`, `table_rewrite`.
- [~] A4. `sqljson/sql_json`: `JSON_TABLE`, `JSON_VALUE`, `JSON_QUERY`,
  `JSON_EXISTS`, the constructors, `IS JSON`, with every `ON EMPTY`/`ON ERROR`
  clause; jsonpath in depth.
- [~] A5. `xml/xml`: the `xml` type, `XMLPARSE`, `XMLSERIALIZE`, the
  constructors, `xpath`, `XMLTABLE`, `xmlagg`, `table_to_xml` and friends,
  malformed documents.
- [~] A6. `foreign/foreign_data`: `file_fdw`, `postgres_fdw` looping back to
  the same server (reads, writes, pushdown shown by `EXPLAIN VERBOSE`,
  `IMPORT FOREIGN SCHEMA`), user mappings, `dblink`.
- [~] A7. `objects/large_objects`: create, write, read, seek, truncate,
  unlink, import and export under `@RUN@`, ownership and privileges,
  `pg_largeobject` contents.
- [~] A8. `queries/tablesample`: `BERNOULLI` and `SYSTEM` with `REPEATABLE`,
  `tsm_system_rows`, sampling under joins and in views.

## Wave 3: needs the runner features above

- [~] L1. `sessions/lock_waits`: lock waits and the order in which waiters
  are served, every table lock mode against every other, row locks with
  waiting, deadlocks, `lock_timeout`, `statement_timeout`,
  `idle_in_transaction_session_timeout`, cancel requests,
  `pg_cancel_backend`, `pg_terminate_backend`, blocked DDL.
- [~] L2. `sessions/concurrent_writes`: what a waiting `UPDATE`/`DELETE`/
  `INSERT ... ON CONFLICT`/`MERGE` does once the other transaction commits or
  rolls back, at each isolation level; unique-key waits; foreign-key locks.
- [~] L3. `recovery/crash_matrix`: a crash at many points in the life of a
  table (mid-load, after `TRUNCATE`, during index build, with two-phase
  transactions, with subtransactions), with pages inspected through
  `pageinspect` afterwards.
- [~] L4. `recovery/other_binary`: the same kinds of story, with each
  restart switching to the other server's binaries.

## Later, not started

- Replication, standbys, base backups, `pg_upgrade`, failover.
- Which server code the suite executes (coverage build).
