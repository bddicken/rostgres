-- A shop's back end as a driver runs it: statements prepared once under a
-- name and executed many times, results fetched a few rows at a time,
-- cursors that are protocol-level portals.  What the server reports about
-- each (parameter types, row descriptions, command tags, PortalSuspended)
-- is compared, and so is what the statements did.
--
-- Sessions: main, and other (a second writer, for one lock wait).

CREATE TABLE product (
    id int PRIMARY KEY,
    name text NOT NULL,
    price numeric(8,2) NOT NULL,
    stock int NOT NULL DEFAULT 0
);
INSERT INTO product SELECT i, 'item ' || i, i * 1.25, i % 4 FROM generate_series(1, 10) i;

-- Parsing a named statement answers with the types the server inferred
-- for its parameters (ParameterDescription) and the shape of its rows.
--@ prepare lookup
SELECT id, name, price FROM product WHERE id = $1;
--@ prepare mixed
SELECT $1 + 1 AS a, $2 || 'x' AS b, $3::numeric AS c, $4 AS d;
-- Types given in Parse (int8, unspecified, numeric) win over inference.
--@ prepare typed 20 0 1700
SELECT $1 AS big, $2 + 1.5 AS f, $3 AS n;
--@ prepare add_product
INSERT INTO product (id, name, price) VALUES ($1, $2, $3) RETURNING *;
--@ prepare by_ids
SELECT id, name FROM product WHERE id = ANY ($1) ORDER BY id;
--@ prepare named_like
SELECT id FROM product WHERE name LIKE $1 ORDER BY id;
--@ prepare product_count
SELECT count(*) FROM product;
--@ prepare restock
UPDATE product SET stock = stock + $2 WHERE id = $1;
-- A type nothing determines, a type that does not fit, and a typo.
--@ error 42P18
--@ prepare undetermined
SELECT pg_typeof($1);
--@ error 42883
--@ prepare wrong_type 25
SELECT id FROM product WHERE id = $1;
--@ error 42601
--@ prepare typo
SELEC id FROM product;

-- One statement, many executions.
--@ execute lookup 1
--@ execute lookup 10
--@ execute lookup 11
--@ execute lookup NULL
--@ error 22P02
--@ execute lookup abc
--@ execute mixed 41 'a' 3.14159 'free text'
--@ binary
--@ execute mixed 1 'b' 2.5 x
--@ execute typed 9000000000 2 7.25
--@ execute by_ids '{1,3,5,99}'
--@ execute named_like 'item 1%'
--@ error 08P01
--@ execute mixed 1
--@ execute add_product 11 'gadget' 9.99
--@ execute add_product 12 'gizmo' 19.999
--@ error 23505
--@ execute add_product 11 'again' 1
--@ error 23502
--@ execute add_product 13 NULL 1
--@ error 22003
--@ execute add_product 13 'too dear' 1000000
--@ execute restock 11 5
--@ execute restock 12 7
--@ execute restock 99 1
--@ execute product_count
SELECT id, name, price, stock FROM product WHERE id > 9 ORDER BY id;

-- Protocol-level statements are listed with from_sql false, beside the
-- ones PREPARE makes; the two share one namespace.
PREPARE by_stock (int) AS SELECT id FROM product WHERE stock = $1 ORDER BY id;
SELECT name, statement, from_sql, parameter_types::text, result_types::text
FROM pg_prepared_statements ORDER BY name;
--@ execute by_stock 3
EXECUTE lookup(2);
--@ error 42P05
--@ prepare by_stock
SELECT 1;
--@ error 42P05
PREPARE lookup AS SELECT 1;
--@ error 42P05
--@ prepare lookup
SELECT 2;
--@ execute lookup 2
DEALLOCATE product_count;
--@ error 26000
--@ execute product_count
-- Closing what does not exist is not an error.
--@ close product_count
--@ close never_prepared
--@ close by_stock
SELECT name FROM pg_prepared_statements ORDER BY name;

-- How many times each was planned so far: custom plans for the first five
-- executions, then the generic plan if it is no dearer.
--@ prepare cheap
SELECT name FROM product WHERE id = $1;
--@ execute cheap 1
--@ execute cheap 2
--@ execute cheap 3
--@ execute cheap 4
--@ execute cheap 5
--@ execute cheap 6
--@ execute cheap 7
SELECT name, generic_plans, custom_plans FROM pg_prepared_statements
WHERE name IN ('cheap', 'lookup') ORDER BY name;

-- The table changes under the statements.  A statement whose rows would
-- change shape refuses to run; one that names its columns is replanned.
--@ prepare everything
SELECT * FROM product WHERE id <= $1 ORDER BY id;
--@ execute everything 2
ALTER TABLE product ADD COLUMN note text;
--@ error 0A000
--@ execute everything 2
--@ execute lookup 3
ALTER TABLE product DROP COLUMN note;
--@ execute everything 2
ALTER TABLE product ALTER COLUMN price TYPE numeric(10,2);
--@ error 0A000
--@ execute lookup 3
--@ close lookup
--@ prepare lookup
SELECT id, name, price FROM product WHERE id = $1;
--@ execute lookup 3
CREATE TABLE scratch (x int);
--@ prepare scratch_rows
SELECT x FROM scratch ORDER BY x;
DROP TABLE scratch;
--@ error 42P01
--@ execute scratch_rows

-- Prepared statements are not transactional: one parsed in a transaction
-- that rolls back stays, and closing one in an aborted transaction works.
BEGIN;
--@ prepare in_tx
SELECT name FROM product WHERE id = $1;
ROLLBACK;
--@ execute in_tx 1
--@ prepare undo
ROLLBACK;
BEGIN;
--@ error 22012
SELECT 1 / 0;
-- In an aborted transaction neither Parse nor Bind is accepted, except for
-- a statement that ends the transaction.
--@ error 25P02
--@ prepare too_late
SELECT 1;
--@ error 25P02
--@ execute in_tx 1
--@ close in_tx
--@ execute undo
--@ error 26000
--@ execute in_tx 1
SELECT name FROM pg_prepared_statements ORDER BY name;

-- Fetching a result a few rows at a time: Execute with a row limit
-- answers PortalSuspended until the portal is done.
CREATE TABLE ledger (n int PRIMARY KEY, amount numeric NOT NULL);
INSERT INTO ledger SELECT i, i * 10 FROM generate_series(1, 10) i;
--@ rows 3
SELECT n, amount FROM ledger ORDER BY n;
--@ rows 5
SELECT n FROM ledger ORDER BY n;
--@ rows 3
SELECT n FROM ledger WHERE n > 100;
--@ rows 3
--@ bind 4
SELECT n FROM ledger WHERE n > $1 ORDER BY n;
--@ rows 2
--@ binary
SELECT n, amount FROM ledger ORDER BY n LIMIT 5;
--@ rows 4
--@ unordered
SELECT n FROM ledger WHERE n % 2 = 0;
--@ rows 1
EXPLAIN (COSTS OFF) SELECT n FROM ledger WHERE n > 3 ORDER BY amount;
--@ prepare ledger_from
SELECT n, amount FROM ledger WHERE n >= $1 ORDER BY n;
--@ rows 2
--@ execute ledger_from 6
-- A data-modifying statement runs to the end at the first Execute; its
-- RETURNING rows are then handed out in pieces.
--@ rows 3
UPDATE ledger SET amount = amount + 1 WHERE n <= 7 RETURNING n, amount;
SELECT n, amount FROM ledger ORDER BY n;
--@ rows 4
INSERT INTO ledger SELECT i, 0 FROM generate_series(11, 15) i RETURNING n;
--@ rows 2
DELETE FROM ledger WHERE n > 12 RETURNING n;
SELECT count(*), sum(amount) FROM ledger;
-- An error in the middle: the rows before it have been sent.
--@ error 22012
--@ rows 3
SELECT n, 100 / (5 - n) FROM ledger ORDER BY n;
BEGIN;
--@ rows 2
DELETE FROM ledger WHERE n <= 3 RETURNING n;
SELECT count(*) FROM ledger;
--@ error 22012
--@ rows 3
SELECT n, 100 / (5 - n) FROM ledger ORDER BY n;
--@ error 25P02
SELECT count(*) FROM ledger;
ROLLBACK;
SELECT count(*) FROM ledger;

-- Named portals.  Outside a transaction block the Sync after Bind ends
-- the transaction, and the portal with it.
--@ portal gone
SELECT n FROM ledger ORDER BY n;
--@ error 34000
--@ fetch gone 1
-- Inside one, a portal is executed a piece at a time, and sees the rows
-- of when it was bound, not what the transaction has done since.
BEGIN;
--@ portal cur
SELECT n, amount FROM ledger ORDER BY n;
--@ fetch cur 3
INSERT INTO ledger VALUES (100, 1);
UPDATE ledger SET amount = -1 WHERE n = 5;
--@ fetch cur 4
--@ fetch cur
-- Executing it again finds nothing more.
--@ fetch cur 1
--@ close portal cur
-- Two at once, one of them bound to a prepared statement with binary
-- results; a SQL cursor and a protocol portal share a namespace.
--@ portal up
SELECT n FROM ledger ORDER BY n;
--@ portal down
--@ binary
--@ execute ledger_from 9
--@ fetch up 2
--@ fetch down 1
--@ fetch up 2
DECLARE sql_cursor CURSOR FOR SELECT n FROM ledger ORDER BY n DESC;
--@ fetch sql_cursor 2
FETCH 2 FROM up;
MOVE 1 IN down;
--@ fetch down
SELECT name, statement, is_holdable, is_binary, is_scrollable FROM pg_cursors ORDER BY name;
--@ portal with_params
--@ bind 8
SELECT n, amount FROM ledger WHERE n >= $1 ORDER BY n;
--@ fetch with_params 2
--@ close portal with_params
-- A portal's name cannot be bound twice.  The error aborts the
-- transaction, and its COMMIT rolls back.
--@ error 42P03
--@ portal up
SELECT 1;
COMMIT;
--@ error 34000
--@ fetch up 1
SELECT n, amount FROM ledger WHERE n IN (5, 100) ORDER BY n;

-- A held cursor outlives its transaction and can be fetched from outside
-- one, by Execute as by FETCH.
BEGIN;
DECLARE held CURSOR WITH HOLD FOR SELECT n FROM ledger ORDER BY n;
COMMIT;
--@ fetch held 2
--@ fetch held 2
FETCH 1 FROM held;
--@ close portal held
SELECT count(*) FROM pg_cursors;

-- A portal that locks rows waits for a writer when a piece reaches its
-- row, and goes on when the writer commits.
--@ session other
BEGIN;
UPDATE ledger SET amount = 0 WHERE n = 4;
--@ session main
BEGIN;
--@ portal locking
SELECT n, amount FROM ledger ORDER BY n FOR UPDATE;
--@ fetch locking 2
--@ async
--@ fetch locking 3
--@ session other
COMMIT;
--@ await main
--@ session main
--@ fetch locking
COMMIT;
SELECT n, amount FROM ledger ORDER BY n;
