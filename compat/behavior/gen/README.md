# Generated tests

`soak.py` writes the tests in `tests/soak/`: several thousand seeded random
operations on one evolving schema, compared between the two servers like any
other test of the suite (see `../README.md`).

```sh
python3 compat/behavior/gen/soak.py --seed 1 --steps 3000 > compat/behavior/tests/soak/seed_1.sql
for s in 1 2 3 4 5; do
    python3 compat/behavior/gen/soak.py --seed $s --steps 3000 > compat/behavior/tests/soak/seed_$s.sql
done
compat/run-behavior.sh --self soak         # each must be ok, many times over
compat/run-behavior.sh soak
```

The files are generated: change the generator and regenerate all five, never
edit them by hand. The same seed prints the same file on any machine (plain
Python 3.9 standard library, one `random.Random(seed)`, no `hash()` of
strings, no set iteration order, no clock).

## What it does

It prints a schema (an enum, a sequence, five or six tables, one of them
partitioned, some with foreign keys), loads it, then chooses operations with
weights (`Gen.OPS`): writes of every kind (`INSERT` of one or many rows, from
`SELECT` and from `generate_series`, `ON CONFLICT`, `UPDATE` and `DELETE` by
key, range, predicate, join and sub-select, with `RETURNING`, `MERGE`, `COPY`,
`TRUNCATE`), reads of many shapes, schema changes, transactions with
savepoints, visits by a second session, maintenance, `--@ snapshot` every
250 operations or so, and one to three restarts. About one operation in ten
is meant to fail, and the file says `--@ errors unchecked`.

The generator keeps a model of the schema: tables, columns with their types
and constraints, indexes, views, sequences, the enum's labels, and for each
table the set of ids that may exist (a superset: a delete by predicate is not
modelled). It uses the model to make statements that work, and to make the
ones that are meant to fail fail for the reason intended. Changes made in a
transaction are undone in the model at `ROLLBACK` and `ROLLBACK TO` (each
object is copied when a transaction first changes it). A statement the
model believes will work but that may not (`ADD CONSTRAINT` over existing
data, a delete from a table that a `RESTRICT` foreign key points at) is only
generated outside transactions, so that a surprise does not abort a
transaction that the model then commits.

To see whether the model and the server agree, run a seed with `--keep` and
look at the errors in the transcript: about 8% of statements fail, nearly all
of them on purpose. Errors such as "relation does not exist" on a table the
test made, or a run of "current transaction is aborted", mean the model has
drifted.

## Adding an operation

Write a method `op_NAME(self, ctx, fail)` and add `('NAME', weight, kind)` to
`Gen.OPS` (kind: `w` write, `r` read, `d` schema or maintenance, which the
second session does not do while the first has a transaction open). The
method:

- picks objects from `ctx.tables` / `ctx.views` only (the second session may
  not touch what the first one's open transaction holds);
- calls `self.lock(obj)` for every object the statement reads and
  `self.touch(obj)` before changing the model of an object it writes;
- emits the statement(s) with `self.emit(sql)`;
- with `fail` set, emits a statement meant to fail and leaves the model
  alone, or returns False if it has no failing variant;
- raises `Skip` if it does not apply now (for example inside a transaction,
  `ctx.in_txn`).

Every multi-row read needs an `ORDER BY` that settles the order (end with a
unique key) and a `LIMIT` or an aggregate.

## Giving the same answers twice

A seed that does not give the same answers twice against the oracle is a bug
in the generator, to be fixed there; it is not a seed to skip. The rules found
so far, beyond those in `../README.md`:

- No clock anywhere, not even in a statement meant to fail: a "wrong type"
  value like `now()::date` is the right type for a date column.
- Every multi-row read is fully ordered, window functions too (`ORDER BY x,
  id`); `FETCH ... WITH TIES` is wrapped in an outer total order;
  `RETURNING` of several rows goes through `WITH m AS (...) SELECT ... ORDER
  BY id`; aggregates that concatenate order their input.
- `ANALYZE` stays below 30,000 rows: each table has a row budget (6,000, and
  2,500 for a partitioned table) enforced from the model's id sets, and a
  table at its budget is shrunk first. `ANALYZE` is never run on the root of
  a partitioned table or on the whole database: it samples each partition in
  proportion to its pages, and a dense partition beside sparse ones gets a
  random sample even when the total is small.
- `VACUUM` and `REINDEX` always name their tables. The occasional vacuum of
  everything is `VACUUM` of every table and materialized view the test made
  (`own_relations`, in the order the test made them), and what would be
  `REINDEX SCHEMA public` is a `REINDEX TABLE` of each of them. A `VACUUM`
  without a name also vacuums the system catalogs, and `REINDEX SCHEMA` takes
  the tables in the order their rows lie in `pg_class`; where catalog rows lie
  is not the same twice (`../README.md`): a parallel read, for one, leaves
  the leader with a cache that depends on how the work was shared, so the
  statements after it read, and prune, other catalog pages. In `seed_2` one
  side's `pg_type` ended up a page longer; that side's `VACUUM` truncated it,
  and the transaction ID the truncation cost shifted every later one.
- `--@ config max_parallel_maintenance_workers = 0`: parallel GIN and BRIN
  builds leave a `reltuples` that depends on how the workers split the table
  (and a parallel unique build could report a different duplicate).
- Parallel queries only scan one table, and with index, index-only and
  bitmap scans off: two processes that pin the same heap page at once keep
  each other from pruning it, and which gets there first is timing.
- No GiST or SP-GiST indexes (layout from random tie-breaks), no unlogged
  tables (a crash right after rolling back their truncation is a known
  failure of the reference server, see `../TODO.md`).
- Before `--@ restart immediate` the last statement is a committed write
  (`INSERT INTO soak_marks`).
- The two sessions never wait for each other. The second session runs only
  between the first one's statements and leaves no transaction open. While
  the first has a transaction open, the second keeps away from everything
  that transaction has touched and from everything connected to that by a
  foreign key or a view, does no DDL, and the first, if its snapshot is
  older (repeatable read, serializable), keeps away afterwards from what the
  second wrote. Snapshots and restarts happen only when neither session has
  a transaction open (the probe would wait for a lock).
- Statements meant to fail have balanced quotes and parentheses: the runner
  splits statements as psql does, and an open parenthesis swallows the rest
  of the file.
- Values of several kilobytes go only to columns without a b-tree or BRIN
  index (an index entry must fit in a third of a page).

## queries.py: random SELECT queries over the shop data

```sh
for n in 1 2 3 4 5 6 7 8 9 10; do
    python3 compat/behavior/gen/queries.py --seed $n --count 1500 \
        > compat/behavior/tests/generated_queries/seed_$n.sql
done
R=target/release/compat; O=.oracle/install
$R behavior --a $O --b $O --suite compat/behavior --jobs 3 generated_queries   # oracle against itself
compat/run-behavior.sh generated_queries                                       # oracle against this tree
```

Random queries in the manner of SQLsmith or SQLancer, but differential: no
query needs a known right answer, only the same answer from both servers, so
every query that runs is useful and so is every query that fails, as long as
it fails the same way. All of them read the data of `fixtures/shop.sql`; none
writes.

Each `seed_N.sql` includes the fixture, sets `statement_timeout = '5s'` and
`max_parallel_workers = 0` (below), and then holds 1,500 queries, each under
a `-- qN` comment and followed by some of its variants: about 2,450
statements. One file runs in about 4 seconds on an idle machine; the ten take
about 15 seconds at `--jobs 3`. About 95% of the queries run without error
(nearly all the errors are the deliberate mistakes below), two thirds of
those return at least one row, and their `EXPLAIN`s show some 60 kinds of
plan node.

### What a query is made of

`queries.py` holds a description of the fixture's schema (`table_defs`):
every column with its type, whether it may be NULL, its number of distinct
values, its *domain* (which columns hold the same kind of key, and so join:
`customers.id` and `orders.customer_id` are both `customer`), whether it is
indexed, and constants that occur in the data (`samples`), so that predicates
select something. Expressions are built by typed recursive expansion: an
expression is always asked for with a type, and is made from one of that
type's productions (`Gen.productions`): a column in scope, a constant,
operators and built-in functions, `CASE`, `COALESCE`, `NULLIF`,
`GREATEST`, casts, a scalar sub-query, an aggregate where one is allowed, a
window function where one is allowed. Deeper levels are more and more likely
to stop at a leaf. Values of a type that PostgreSQL casts implicitly may stand
in for it (`COMPAT`: an `int4` column where a `numeric` is wanted), which also
exercises type resolution in `CASE`, `UNION` and function calls.

- FROM: one to five items; tables, derived tables, `LATERAL` sub-queries,
  `VALUES`, CTEs, and set-returning functions (`generate_series` over
  integers and timestamps, `unnest` of one and two arrays, `ROWS FROM`,
  `jsonb_array_elements`, `jsonb_each`, `jsonb_each_text`,
  `jsonb_object_keys`, `jsonb_to_record`, `regexp_split_to_table` and
  `string_to_table`, lateral over earlier columns), `WITH ORDINALITY`.
  Joined by comma, `[INNER]`, `LEFT`, `RIGHT`, `FULL`, `CROSS`, `NATURAL` and
  `USING` joins (for these the table's key column is renamed in an alias
  column list so that exactly the key matches), on keys of the same domain,
  on other equalities, and on inequalities between small inputs; self joins
  come from the same rules.
- WHERE: trees of `AND`/`OR`/`NOT`/`CASE` over comparisons, `BETWEEN
  [SYMMETRIC]`, `IN` lists, `LIKE`/`ILIKE`/`SIMILAR TO`/regular expressions,
  `IS [NOT] NULL`, `IS [NOT] DISTINCT FROM`, `IS [NOT] TRUE/FALSE/UNKNOWN`,
  array and jsonb operators (`@>`, `&&`, `?|`, `@?`, `@@`, ...), ranges of
  literal timestamps, `OVERLAPS`, row comparisons; sub-queries through
  `EXISTS`, `IN`, `NOT IN`, row `IN`, `ANY`/`SOME`/`ALL`, correlated at one or
  two levels or not at all.
- Grouping: `GROUP BY` columns, expressions, a primary key (functional
  dependency), `ROLLUP`, `CUBE`, `GROUPING SETS`, `GROUP BY DISTINCT`, with
  `grouping()`; `HAVING`, also without `GROUP BY`. Aggregates of every family:
  `count`, `sum`, `avg`, `min`, `max`, `bit_*`, `bool_*`/`every`,
  `string_agg`/`array_agg`/`jsonb_agg`/`jsonb_object_agg` with `ORDER BY`
  inside, the statistical and `regr_*` ones, `percentile_cont`,
  `percentile_disc`, `mode`, hypothetical `rank` and friends, `any_value`;
  `DISTINCT` and `FILTER`.
- Window functions with `PARTITION BY`, `ORDER BY`, `ROWS`/`RANGE`/`GROUPS`
  frames with offsets (`RANGE` offsets typed for the key: integer, numeric
  or interval) and `EXCLUDE`, named windows and windows that refine them.
- `DISTINCT`, `DISTINCT ON`, set operations (`UNION`, `INTERSECT`, `EXCEPT`,
  each with or without `ALL`, nested, with parenthesized branches that have
  their own `ORDER BY` and `LIMIT`, and `VALUES` branches), CTEs plain,
  `MATERIALIZED` and `NOT MATERIALIZED`, recursive ones (the category tree
  down, with `SEARCH`, and up; a counter; a series of dates; a `UNION` that
  stops when nothing new comes), set-returning functions in the select list.
- `ORDER BY` positions and expressions with `ASC`/`DESC`, `USING <`/`>`,
  `NULLS FIRST`/`LAST`; `LIMIT`, `OFFSET`, `FETCH FIRST/NEXT ... ONLY` and
  `WITH TIES`.

### Variants

Each query that is not meant to fail is followed, independently, by:
`EXPLAIN (COSTS OFF)` (sometimes `VERBOSE` or `SETTINGS`) for 12%, plain
`EXPLAIN` with costs for 5%, the query again under one planner switch from
`PLANNER_SWITCHES` (`enable_hashjoin = off` ... `work_mem = '64kB'`,
`join_collapse_limit = 1`), with `RESET` after and sometimes its `EXPLAIN`,
for 10%, the query with `--@ binary` for 8% (every type's send function), and
the query with one of its constants replaced by `$1` and sent with `--@ bind`
for 9% (as `$1::type`, or plain `$1` where the constant is compared with a
column, so that the server infers the type; a fifth of these with `--@
binary` too). A variant is its own statement,
compared between the servers, never with the query it came from: a planner
switch may legitimately change a floating-point sum in its last digit.

### Mistakes

8% of the queries carry one deliberate mistake (`MISTAKES`; the comment says
which): an operator or function on the wrong type, a column or table that
does not exist, an ambiguous column, an aggregate or window function or
set-returning function in `WHERE`, nested aggregates, an ungrouped column, a
set operation with the wrong number of columns, an `ORDER BY` position out of
range, a syntax error, a negative `LIMIT`, and the run-time kind: a bad cast,
division by zero, overflow, a bad regular expression or jsonb literal, a
sub-query that returns two rows. Run-time mistakes fail only if a row reaches
them. Such queries get no variants.

### What keeps the answers the same from run to run

The generator: one `random.Random(seed)` and nothing else random; no `hash()`
of strings, no iteration over sets, no clock, no Python floats in the output.
Rerun a seed and `cmp` the file to see it.

The result of every query is made independent of the order in which the
server happens to produce rows, in one of four ways:

- the query ends in a total order: whatever `ORDER BY` keys were chosen, then
  every output column by position (positions work for `DISTINCT`,
  `DISTINCT ON`, grouping and set operations alike); rows that tie on all
  of them are equal. Only these get `LIMIT`/`OFFSET`, also in sub-queries,
  `ARRAY(SELECT ...)` and derived tables;
- or it returns one row: an aggregate without `GROUP BY` (which then always
  has an aggregate in its first column, or it would not be one row);
- or it is marked `--@ unordered` (only when it cannot return more than 200
  rows); a partial `ORDER BY` with `FETCH FIRST n ROWS WITH TIES` also goes
  here: which rows come back does not depend on how ties are broken;
- or it is wrapped as `SELECT count(*), sum(hashtext(q::text)) FROM (...) q`
  (or `bit_xor`, or a second use of `q`), which is also how anything that
  could return more than 200 rows is kept small. Output columns are always
  named `x1`, `x2`, ... so that the wrapper and `DISTINCT ON` can name them.

Inside aggregates, `string_agg`, `array_agg` and `jsonb_agg` always have an
`ORDER BY` that ends in the aggregated value itself, so that their result
does not depend on the input order either; they are shortened (`md5`, `left`,
a slice) so that rows stay small.

No function whose result depends on the time, the process, randomness or the
WAL is in any production (`now()`, one-argument `age`, `random()`,
`pg_backend_pid()`, ...).

Every statement must be fast, and here a five-table cross join is 10^13 rows.
Each FROM item carries an estimate of its rows; joins on a key are estimated
as `a * b / ndistinct`; large tables are made small by a *restrictor* (`id
BETWEEN`, `customer_id = k`, a few days of `placed_at`: indexed conditions on
keys) unless they join on a key to what is already there; a join without an
equality is allowed only between small inputs; `MAX_EST` and `MAX_WORK` bound
the rows produced and touched, sub-queries included, counted as many times as
they run (`SUBPLAN_COST` per execution, plus what one execution reads: a
correlated sub-query starts with a table joined to the outer query on an
indexed key, but a table of 200 rows or less is counted as read whole, and
one under `EXISTS` as read a quarter, since the planner plans a sub-plan for
one execution and often scans those). Parts that do not fit are generated
again or left out. With
`statement_timeout` a slow query would at least fail on both servers rather
than hang; a timeout is still a generator bug, since whether it happens
depends on timing.

### Sources of run-to-run variation found, and how they are ruled out

- Parallel plans. The tables are small, but the planner still picks a
  `Gather Merge` over a `Parallel Append` now and then, and `Partial
  Aggregate` plans appear. How rows are shared among workers depends on
  timing, and with it the last digit of a floating-point sum and the order
  of rows that are equal in every sort key but print differently (`1.5` and
  `1.50`). Each file sets `max_parallel_workers = 0`: the plans are the same
  (EXPLAIN still shows them), the leader runs them alone.
- Values that grow with the data rather than with the query: `ARRAY(SELECT
  ...)` of 1,500 e-mails repeated in 40,000 rows took a 1.4 GB sort and timed
  out; `string_to_table` over the 3,000-character notes of 41 orders made
  hundreds of rows per order; one long note computed once by a sub-query, or
  split into an array, or concatenated, was then copied into every row of a
  join; `string_agg` as a window function without a frame (also through a
  named window) built a 70 kB string per row. Now array sub-queries always
  have `LIMIT` (with a total order), text is cut with `left()` before it is
  split, repeated or returned from a scalar sub-query, `orders.note` is cut
  wherever it is used inside an expression (it is compared, grouped and
  returned whole), `string_agg` over a window always has a frame of a row or
  two, and collection aggregates are shortened.
- Slow statements, found by timing every statement of 40 seeds
  (`log_min_duration_statement`): an `EXISTS` sub-query planned as a
  sequential scan of `orders` and run 3,900 times; sub-queries over
  `products` run per row of a 7,000-row join; a derived table pulled up into
  the query around it, so that a correlated sub-query in its select list ran
  per row of the outer join rather than per row of its own; a `FETCH FIRST 1
  ROWS WITH TIES` that returned all 195 rows of a derived table because they
  all tied; a `RIGHT JOIN` after a comma that kept every row of its right side
  once per row of the items before. Hence the per-execution costs above, no
  correlated sub-queries in the select list of derived tables and CTEs,
  `WITH TIES` estimated as no limit at all, and no `RIGHT`/`FULL` join after
  a comma. Before these, the slowest statements took 2 seconds on a quiet
  machine and timed out under load; now none of the 90,000 statements of
  seeds 1 to 40 takes 150 ms (at a load average of 10 to 35).

### Adding a production

Find the type's list in `Gen.productions` (or `predicate` for booleans,
`aggregate`, `window`) and add a `(weight, lambda)` pair. The lambda returns
SQL text or `None` (meaning: not possible here; another production is
tried). Build sub-expressions with `e(type)` (`self.expr(ctx, type, d + 1)`),
constants with `self.const(type)` or `self.lit(...)` (only a constant made by
`lit` can become the `$1` of a bind variant), and parenthesize the result
unless it is a function call: operands are pasted together as text. A new
function must not depend on the time, randomness or the process, and if it
returns a collection that can grow with the data, shorten it. A new column or
table goes into `table_defs` with its statistics and samples, a new join key
into a domain. Then run the ten seeds against the oracle itself several
times (and a few more seeds, say 11 to 30, which need not be checked in), and
time every statement now and then: no statement should come near the
timeout.

## catalog.py: every function, operator, cast, type and aggregate

```sh
python3 compat/behavior/gen/catalog.py --oracle .oracle/install          # regenerate tests/generated/
python3 compat/behavior/gen/catalog.py --oracle .oracle/install --stats  # also print counts
```

It starts a throwaway cluster of the oracle (initdb in a short directory under
`/tmp`, Unix socket only, removed afterwards also on failure), reads
`pg_proc`, `pg_operator`, `pg_cast`, `pg_type`, `pg_range` and `pg_aggregate`
through the oracle's `psql`, and writes `compat/behavior/tests/generated/`
afresh (the directory is deleted first). The port will eventually replace
every function of the server, so the aim is breadth: whatever the oracle
answers to a call, a value or an error, the port must answer too. The output
depends only on the catalog and on `catalog.py`: regenerating gives
byte-identical files.

The output is about 97,000 statements in 81 files of at most 3,000, about a
second each; the whole set runs in about 25 seconds at `--jobs 3`:

```sh
R=target/release/compat; O=.oracle/install
$R behavior --a $O --b $O --suite compat/behavior --jobs 3 --no-dump generated   # oracle against itself
compat/run-behavior.sh generated                                                 # oracle against this tree
```

| Directory | What | Split by |
|---|---|---|
| `functions/` | every function in `pg_catalog` (`prokind = 'f'`) that SQL can call | category of the first argument type (`numeric`, `string`, `datetime`, ...; `polymorphic` for `any*`, `noargs`) |
| `operators/` | every operator, as `a OPERATOR(pg_catalog.op) b` | category of the left operand |
| `casts/` | every row of `pg_cast`: `CAST(v AS target)` for each value of the source type, and for assignment and implicit casts also `INSERT INTO temp_table VALUES (v) RETURNING c`; targets that take a typmod are tried with one too (`numeric(5,2)`, `varchar(3)`, `time(0)`, ...) | category of the source type |
| `typeio/` | every type with values (below), its arrays, ranges and multiranges: each value through `'literal'::type`, read back in text and with `--@ binary` (so the send function runs), the text output read in again and compared with `=` (or as text where there is no `=`), the send function called from SQL, the value with a typmod; then malformed input (empty, blanks, garbage, a control character, truncated and padded forms of the valid values, values just out of range, very long input), and every input through `pg_input_error_info` (the soft-error path of each input function) | category of the type |
| `aggregates/` | every aggregate over an inline `VALUES` list of its argument types (all the type's values, NULLs, duplicates): plain, on no rows, on only NULLs, `DISTINCT`, `ORDER BY` inside, `FILTER`, `GROUP BY`, `ROLLUP`, and as a window function under 17 frames (`ROWS`, `RANGE` with offsets on `id` and on the value itself where its type has `in_range`, `GROUPS`, every `EXCLUDE`, `PARTITION BY`); ordered-set aggregates with `WITHIN GROUP` and a list of fractions; hypothetical-set aggregates; the window functions (`row_number`, `lag`, `nth_value`, ...) in `window_NN.sql` | category of the first argument |

Every multi-row result has a total `ORDER BY` (`id`, or the value and `id`).
Functions that return sets get `LIMIT 100` (in the select list, so that
`generate_series` with huge bounds stops early).

### How calls are made

Values live in the `values(...)` table at the top of `catalog.py`, per type:

- `full`: what one-argument functions and casts get, written as input text.
  NULL is added to every list. They cover zero and empty, one or two ordinary
  values, minimum and maximum, just inside the range, negative zero, NaN and
  both infinities where the type has them, a long value, multibyte text, and
  values valid but odd: empty and multi-dimensional arrays, arrays with lower
  bounds, empty and unbounded ranges, zero-length bit strings, epoch and
  infinity dates, `24:00:00`, intervals with mixed signs.
- `reduced`: about four (plus NULL); two-argument functions and operators get
  every pair from these.
- `base`: the ordinary value. Functions of three or more arguments get each
  argument varied in turn (over `full` for three, `reduced` above) while the
  others hold their base value, and one call with all NULLs. Functions with
  defaults are also called with the defaults left out; variadic ones with one
  and two spread arguments and with `VARIADIC array`.
- `extra`: more inputs for the type I/O tests only: malformed ones, values
  just out of range, other spellings.

Arrays of every other element type get values made from their element's
(asked of the oracle, so quoting is right). Polymorphic arguments are made
concrete: `anyelement`/`anyarray`/`anynonarray` with `int4` and `text`,
`anyrange`/`anymultirange` with `int4` and `timestamptz`, `anyenum` with an
enum the file creates (`gen_enum`), the `anycompatible` family with `int4`,
`text` and a mix of `int4` and `numeric`; `"any"` gets values of a dozen
types; `record` gets row constructors. Literals are typed with the type's
plain name (`'1'::"bit"`, not `bit`, which would mean `bit(1)`), functions
and operators are schema-qualified.

Arguments that mean something the value lists cannot hit by chance (field
names, format patterns, encodings, time zones, privilege names, catalog
objects, row types for `json_populate_record`) get calls written by hand: the
`hand(...)` lines in `catalog.py`, about 1,700 of them. A hand-written call
that starts with `SELECT` is a whole statement.

### Adding boundary values for a type

Edit its `values(typname, full, reduced, base, extra)` line in `catalog.py`
(or add one for a type that has none: `typname` is `pg_type.typname`, arrays
are `_name`) and regenerate. Every `full` and `reduced` value must be valid
input; the generator checks that against the oracle and stops, naming any
that is not. Put invalid input in `extra`, where only the type I/O tests use
it. Then run the probe and the self comparison (below) before checking in.

### What is left out, and why

Whole functions, by rule (`FUNCTION_RULES` in `catalog.py`; the number is how
many `pg_proc` rows each removes; `--stats` prints them):

| Rule | Rows | Reason |
|---|---|---|
| time | 8 | `now`, `transaction_timestamp`, `statement_timestamp`, `clock_timestamp`, `timeofday`, `age` with one timestamp argument: the current time. `pg_cursor`: shows when the extended protocol's portal was made. The `now`/`today`/`tomorrow`/`yesterday` input strings are in no value list. |
| random | 14 | `random`, `random_normal`, `gen_random_uuid`, `uuidv4`, `uuidv7`, `array_sample`, `array_shuffle`. (`setseed` is kept: harmless without `random`.) |
| identity | 14 | process and server identity, install paths and the install's file lists: `pg_backend_pid`, `pg_postmaster_start_time`, `pg_conf_load_time`, `inet_client_*`, `inet_server_*`, `pg_current_logfile`, `pg_config`, `pg_show_all_settings` (holds paths of the installation, which differ between oracle and port), `pg_available_extension*`, `pg_extension_update_paths` (depend on what is installed where). |
| server-state | 9 | live state of the server: memory contexts, shared memory and DSM allocations, AIO, `pg_lock_status`, `pg_blocking_pids` and the other functions taking process IDs. |
| statistics | 138 | `pg_stat_*`, `pg_statio_*`: cumulative statistics are updated late and count everything the server did. |
| wal | 27 | positions in the live WAL (depend on timing), WAL and recovery control: `pg_current_wal_*`, `pg_last_wal_*`, `pg_walfile_name*`, `pg_control_*`, `pg_switch_wal`, `pg_create_restore_point`, `pg_backup_*`, `pg_logical_emit_message`, `pg_log_standby_snapshot`, `pg_promote`, WAL summaries. `pg_lsn` arithmetic and `pg_wal_lsn_diff` on given values are kept. |
| waits-signals | 8 | `pg_sleep*`, `pg_cancel_backend`, `pg_terminate_backend`, `pg_reload_conf`, `pg_rotate_logfile`, `pg_log_backend_memory_contexts`. |
| session-locks | 13 | session-level advisory locks outlive the statement; the `_xact_` variants are kept. |
| files | 22 | `pg_ls_*`, `pg_read_file`, `pg_read_binary_file`, `pg_stat_file`, `lo_import`, `lo_export`. |
| replication | 48 | replication slots and origins, logical decoding, `binary_upgrade_*`. |
| cluster-changes | 8 | `pg_restore_*_stats`, `pg_clear_*_stats` (would change the planner statistics of catalogs), `pg_import_system_collations` (depends on the operating system), `pg_stop_making_pinned_objects` (bootstrap only). |
| sizes | 4 | `pg_database_size`, `pg_tablespace_size`: count every file in the directory, including the relcache init file, whose presence depends on timing. `pg_relation_size` and friends on fixed catalogs are kept. |

Kept on purpose: functions of catalog objects given fixed built-in objects
(`pg_am`, `pg_roles`, `abs(int4)`, ...), transaction IDs (`txid_current`,
`pg_current_snapshot`: deterministic in a cluster per test), sequence
functions (they get catalog tables, never a sequence, and fail),
large-object functions (deterministic OIDs), `pg_notify` (nobody listens),
`set_config` (its `is_local` is always `true`: `ARGUMENT_OVERRIDES`), and
functions that run SQL text (`query_to_xml`, `ts_stat`): no value list holds
a statement that would do anything.

Not callable, so skipped (`--stats` lists them): functions with an argument
of type `internal` (452), `cstring` (158: the type input functions, which
`typeio/` covers instead), `trigger` (17), `event_trigger`, the handler types,
`pg_ddl_command`, `unknown`, `void` (about 30 together), or returning
`internal` or a handler.

Single statements, by exact text: `catalog-excluded.tsv`, a reason, a tab and
the statement, one per line. Today 400 statements that raise an internal
error (`XX000`) on the pristine oracle and one that takes more than two
seconds (`repeat('', 2147483647)`). The internal errors are mostly aggregate
support functions given arrays that are not their transition state
("float8_accum: expected 3-element float8 array", "called in non-aggregate
context"), lookups of OID 0 or nonsense OIDs ("cache lookup failed", "could
not open relation with OID 0", "unsupported object class"), and a few more
telling ones: `loread(fd, 2147483647)` asks for an allocation of
18446744071562067971 bytes, `bpchar('abc', 2147483646, true)` for 2147483646,
`pg_column_is_updatable('pg_am', 32767, true)` builds a negative bitmapset
member, `intervaltypmodout(0)` and `interval(x, 0)` reject the typmod with an
internal error. None of the calls crashed the oracle.

### The probe: finding what to leave out

```sh
python3 compat/behavior/gen/catalog.py --oracle .oracle/install --probe /tmp/probe.txt --record-exclusions
python3 compat/behavior/gen/catalog.py --oracle .oracle/install
```

`--probe REPORT` runs every generated statement once in the throwaway oracle,
inside a PL/pgSQL function that catches errors and times each call, and
writes the count of each SQLSTATE, the statements slower than one second, and
every internal error and lost connection (a crash: the probe waits for the
server to recover and goes on) to REPORT. `--record-exclusions` adds the
crashes, internal errors and statements over two seconds to
`catalog-excluded.tsv`; generating again leaves them out. The whole probe
takes under a minute. Entries for statements no longer generated do no harm.

The final judge is the runner. After any change: regenerate, run the set
against the oracle itself until it is `ok` several times in a row, and for
any statement that differs between two oracle runs, find why and fix the
input (an `ORDER BY`) or add a rule above with its reason. Sources of
run-to-run variation found so far: `array_sample`/`array_shuffle` (random),
and under `--protocol extended` `pg_cursor()`, which lists the protocol's own
portal with its creation time.

### Not covered

- Combine, serialize and deserialize functions of aggregates as the executor
  uses them: that needs parallel aggregation, whose number of workers depends
  on load (they are still called directly where SQL can).
- Receive functions (they take `internal`); the binary side of type I/O is
  covered by `--@ binary` reads and by calling each send function.
- Functions outside `pg_catalog` (`information_schema`) and in extensions.
- Arrays as cast sources (`int4[]` to `int8[]`), which `pg_cast` does not list.
