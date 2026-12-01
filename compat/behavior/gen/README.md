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
