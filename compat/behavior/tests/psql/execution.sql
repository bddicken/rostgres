-- How psql sends a query and what it does with the answer: \g and its
-- options, \gx, \gset, \gdesc (a statement described, not run), \gexec (a
-- result run as statements), several statements in one Query (\;),
-- FETCH_COUNT (rows fetched in chunks), and the settings that make psql
-- wrap statements in transactions and savepoints of its own: AUTOCOMMIT,
-- ON_ERROR_ROLLBACK, --single-transaction, ON_ERROR_STOP.  The extended
-- protocol (\bind, \parse, pipelines) is in extended.sql.
--@ include fixtures/shop.sql

------------------------------------------------------------------------------
-- \g, \gx and their options.
------------------------------------------------------------------------------

--@ psql
\echo '-- \\g alone is a semicolon'
SELECT id, sku, price FROM products WHERE id <= 3 ORDER BY id \g
\echo '-- \\g with output options for one query'
SELECT id, sku, price, weight_kg FROM products WHERE id IN (11, 22, 33) ORDER BY id \g (format=csv)
SELECT id, sku, weight_kg FROM products WHERE id IN (11, 22, 33) ORDER BY id \g (format=unaligned fieldsep=| null=<null> tuples_only)
SELECT id, sku, weight_kg FROM products WHERE id IN (11, 22) ORDER BY id \g (expanded border=2)
\echo '-- the options do not stay'
SELECT id, sku FROM products WHERE id = 11;
\echo '-- \\gx, and \\gx with options'
SELECT id, email, tags, profile FROM customers WHERE id IN (5, 7) ORDER BY id \gx
SELECT id, email, tags FROM customers WHERE id IN (5, 7) ORDER BY id \gx (format=csv)
\echo '-- \\g with an empty buffer runs the last query again'
SELECT count(*) AS orders FROM orders WHERE status = 'new';
\g
\gx
\echo '-- \\g to a file, to a pipe; COPY TO STDOUT \\g to a file'
SELECT id, status, placed_at FROM orders WHERE id <= 5 ORDER BY id \g '@RUN@/g_out.txt'
SELECT id, status FROM orders WHERE id <= 5 ORDER BY id \g (format=csv) '@RUN@/g_out.csv'
SELECT id, status FROM orders WHERE id <= 5 ORDER BY id \g (format=unaligned tuples_only) |sort -r
COPY (SELECT id, sku FROM products WHERE id <= 4 ORDER BY id) TO STDOUT WITH (FORMAT csv) \g '@RUN@/g_copy.csv'
\echo '-- a bad option is psql''s own error; the query is not sent'
\set ON_ERROR_STOP off
SELECT 1 \g (format=nonsense)
\echo '-- the query stays in the buffer'
\p
\g (bogus=1)
\r
SELECT 'after a reset' AS r;
--@ end psql

SELECT pg_read_file('@RUN@/g_out.txt');
SELECT pg_read_file('@RUN@/g_out.csv');
SELECT pg_read_file('@RUN@/g_copy.csv');

------------------------------------------------------------------------------
-- \gset, and the result-status variables.
------------------------------------------------------------------------------

--@ psql
\echo '-- one row into variables; NULL unsets'
SELECT count(*) AS n, min(id) AS first_id, max(email) AS last_email, NULL AS gone FROM customers \gset
\echo n=:n first=:first_id last=:last_email gone=:gone
\echo '-- with a prefix, and used in the next query'
SELECT id AS id, sku AS sku, price AS price FROM products WHERE id = 42 \gset p_
\echo :p_id :p_sku :p_price
SELECT name, category_id FROM products WHERE sku = :'p_sku' AND price = :p_price;
\echo :ROW_COUNT :ERROR :SQLSTATE
\echo '-- zero rows and several rows are errors'
\set ON_ERROR_STOP off
SELECT id FROM customers WHERE id < 0 \gset
\echo error=:ERROR sqlstate=:SQLSTATE rows=:ROW_COUNT
SELECT id FROM customers WHERE id < 3 \gset
\echo error=:ERROR sqlstate=:SQLSTATE rows=:ROW_COUNT
\echo '-- a failing query, and variables psql keeps for itself'
SELECT 1 / (count(*) - count(*)) AS boom FROM customers \gset
\echo error=:ERROR sqlstate=:SQLSTATE last=:LAST_ERROR_SQLSTATE
SELECT 'on' AS "ECHO_HIDDEN", 2 AS "ROW_COUNT", 'x' AS ordinary \gset
\echo :ordinary :ROW_COUNT
\echo '-- a column name that is not a valid variable name'
SELECT 1 AS "has space", 2 AS "ok_name" \gset
\echo :ok_name
\echo '-- a statement without rows'
UPDATE products SET price = price WHERE id = 42 \gset
\echo :ROW_COUNT
--@ end psql

------------------------------------------------------------------------------
-- \gdesc: the statement is prepared and described, never run.
------------------------------------------------------------------------------

--@ psql
\set ON_ERROR_STOP off
\echo '-- plain columns, expressions, type modifiers'
SELECT * FROM customers \gdesc
SELECT o.id, o.status, sum(oi.quantity * oi.unit_price) AS total, array_agg(oi.line_no) AS lines,
       o.placed_at - interval '1 day' AS before, ROW(o.id, o.status) AS r
FROM orders o JOIN order_items oi ON oi.order_id = o.id GROUP BY o.id \gdesc
SELECT 1.5::numeric(6,2) AS n, 'x'::varchar(7) AS v, 'y'::char(3) AS c, B'101'::bit(3) AS b,
       '{}'::int[] AS a, '1'::jsonb AS j, now()::timestamp(2) AS t, NULL AS u \gdesc
VALUES (1, 'one'), (2, NULL) \gdesc
TABLE categories \gdesc
\echo '-- statements that return nothing, and some that would fail if run'
INSERT INTO categories VALUES (99, 1, 'Never') \gdesc
UPDATE products SET price = -1 \gdesc
CREATE TABLE never_made (x int) \gdesc
SELECT 1 / 0 AS would_fail \gdesc
SELECT FROM orders \gdesc
\echo '-- with RETURNING, with parameters'
DELETE FROM orders WHERE id < 0 RETURNING id, status \gdesc
SELECT $1::int AS p, $2 AS q \gdesc
\echo '-- statements that cannot be described'
SELECT no_such_column FROM orders \gdesc
SELECT 1 \; SELECT 2 \gdesc
\echo '-- \\gdesc on the empty buffer describes the last one'
SELECT id, sku FROM products \gdesc
\gdesc
\echo '-- nothing ran'
SELECT count(*) FILTER (WHERE id = 99) AS cat99, (SELECT count(*) FROM products WHERE price < 0) AS negative,
       to_regclass('never_made') AS made FROM categories;
--@ end psql

------------------------------------------------------------------------------
-- \gexec: each value of the result is a statement.
------------------------------------------------------------------------------

--@ psql
\echo '-- statements built by a query'
SELECT format('CREATE TABLE country_%s AS SELECT id, email FROM customers WHERE country = %L ORDER BY id', lower(country), country)
FROM customers GROUP BY country ORDER BY country \gexec
SELECT format('SELECT %L AS t, count(*) FROM %I', relname, relname)
FROM pg_class WHERE relname LIKE 'country\_%' AND relkind = 'r' ORDER BY relname \gexec
\echo '-- row by row, column by column; NULLs are skipped'
SELECT 'SELECT 1 AS r1c1', NULL, 'SELECT 3 AS r1c3'
UNION ALL SELECT 'SELECT 4 AS r2c1', 'SELECT 5 AS r2c2', NULL \gexec
\echo '-- statements that return nothing, and one that fails, going on'
\set ON_ERROR_STOP off
SELECT x FROM (VALUES ('CREATE TEMP TABLE gx (v int)'), ('INSERT INTO gx VALUES (1), (2)'),
                      ('SELECT 1 / 0'), ('UPDATE gx SET v = v * 10'), ('SELECT v FROM gx ORDER BY v'),
                      ('not even sql')) AS s(x) \gexec
\echo '-- the query itself failing'
SELECT 'SELECT 1' FROM no_such_table \gexec
--@ end psql

--@ error
--@ psql
\echo '-- under ON_ERROR_STOP, the first failing statement stops it all'
SELECT x FROM (VALUES ('CREATE TABLE gexec_stop (v int)'), ('INSERT INTO gexec_stop VALUES (1)'),
                      ('INSERT INTO gexec_stop VALUES (1 / 0)'), ('INSERT INTO gexec_stop VALUES (3)')) AS s(x) \gexec
SELECT 'never reached';
--@ end psql

SELECT v FROM gexec_stop ORDER BY v;
SELECT relname, reltuples FROM pg_class WHERE relname LIKE 'country\_%' ORDER BY relname;

------------------------------------------------------------------------------
-- Several statements in one Query.
------------------------------------------------------------------------------

--@ psql
\set ON_ERROR_STOP off
\echo '-- \\; joins statements into one Query message; every result is shown'
SELECT 1 AS a \; SELECT 2 AS b \; SELECT 3 AS c;
\echo '-- several statements on one line are separate Queries'
SELECT 'one' AS x; SELECT 'two' AS y;
\echo '-- an error in the middle of a \\; group: the group is one transaction'
CREATE TABLE multi (v int) \; INSERT INTO multi VALUES (1) \; SELECT 1 / 0 \; INSERT INTO multi VALUES (2);
SELECT to_regclass('multi') AS made;
\echo '-- BEGIN inside a group ends the implicit transaction early'
CREATE TABLE multi2 (v int) \; BEGIN \; INSERT INTO multi2 VALUES (1) \; COMMIT \; INSERT INTO multi2 VALUES (1 / 0);
SELECT v FROM multi2;
\echo '-- statements that cannot run in a transaction block'
CREATE TABLE multi3 (v int) \; VACUUM multi3;
\echo '-- SHOW_ALL_RESULTS off shows the last result only'
\set SHOW_ALL_RESULTS off
SELECT 1 AS a \; SELECT 2 AS b \; SELECT 3 AS c;
SELECT 1 AS a \; SELECT 1 / 0 \; SELECT 3 AS c;
\set SHOW_ALL_RESULTS on
\echo '-- empty statements and comments'
;
-- just a comment
SELECT /* inline */ 'after the comment' AS c;
\echo :ROW_COUNT
--@ end psql

------------------------------------------------------------------------------
-- FETCH_COUNT: rows in chunks of that many.
------------------------------------------------------------------------------

--@ psql
\set FETCH_COUNT 3
\echo '-- chunks of three, aligned output'
SELECT id, sku, price FROM products WHERE id <= 8 ORDER BY id;
\echo '-- exactly a multiple of the chunk, and no rows'
SELECT id FROM products WHERE id <= 6 ORDER BY id;
SELECT id FROM products WHERE id < 0;
\echo '-- an error after some chunks were printed'
\set ON_ERROR_STOP off
SELECT g, 10 / (7 - g) AS q FROM generate_series(1, 10) g;
\echo error=:ERROR rows=:ROW_COUNT
\echo '-- a statement that is not a SELECT, under FETCH_COUNT'
UPDATE products SET weight_kg = weight_kg WHERE id <= 4 RETURNING id, weight_kg;
\echo '-- chunks with \\gx and with csv'
SELECT id, sku FROM products WHERE id <= 4 ORDER BY id \gx
\pset format csv
SELECT id, sku FROM products WHERE id <= 5 ORDER BY id;
\pset format aligned
\echo '-- several statements in one Query under FETCH_COUNT'
SELECT 1 AS a \; SELECT g AS b FROM generate_series(1, 5) g;
\echo '-- inside a transaction block, with an error'
BEGIN;
SELECT id FROM products WHERE id <= 4 ORDER BY id;
SELECT g / (g - 4) FROM generate_series(1, 6) g;
SELECT 'aborted';
ROLLBACK;
\set FETCH_COUNT 0
--@ end psql

------------------------------------------------------------------------------
-- \crosstabview.
------------------------------------------------------------------------------

--@ psql
\echo '-- orders per country and status'
SELECT c.country, o.status, count(*)
FROM orders o JOIN customers c ON c.id = o.customer_id
GROUP BY 1, 2 ORDER BY 1, 2 \crosstabview
\echo '-- columns named, sorted by another column'
SELECT c.country, o.status, sum(oi.quantity) AS units, array_position(enum_range(NULL::order_status), o.status) AS pos
FROM orders o JOIN customers c ON c.id = o.customer_id JOIN order_items oi ON oi.order_id = o.id
WHERE c.country IN ('DE', 'JP') GROUP BY 1, 2 ORDER BY 1, 2 \crosstabview status country units
SELECT extract(month FROM placed_at) AS month, status, count(*), array_position(enum_range(NULL::order_status), status) AS pos
FROM orders WHERE placed_at < '2025-04-01' GROUP BY 1, 2 ORDER BY 1 \crosstabview month status count pos
\echo '-- holes in the grid'
SELECT p.category_id, c.country, count(*)
FROM order_items oi JOIN products p ON p.id = oi.product_id JOIN orders o ON o.id = oi.order_id
JOIN customers c ON c.id = o.customer_id
WHERE p.id <= 3 GROUP BY 1, 2 ORDER BY 1, 2 \crosstabview
\echo '-- errors'
\set ON_ERROR_STOP off
SELECT 1 AS a, 2 AS b, 3 AS c, 4 AS d \crosstabview a b
SELECT 'x' AS r, 'y' AS c, v FROM (VALUES (1), (2)) t(v) \crosstabview
SELECT 1 AS only_one \crosstabview
SELECT 1 AS a, 2 AS b, 3 AS c \crosstabview a b no_such_column
SELECT 1 / 0 AS a, 2 AS b, 3 AS c \crosstabview
--@ end psql

------------------------------------------------------------------------------
-- Transactions psql makes on its own.
------------------------------------------------------------------------------

CREATE TABLE tx (n int PRIMARY KEY, note text);

--@ psql
\echo '-- AUTOCOMMIT off: psql sends BEGIN before the first statement'
\set AUTOCOMMIT off
INSERT INTO tx VALUES (1, 'autocommit off');
SELECT n, note FROM tx ORDER BY n;
SELECT pg_current_xact_id_if_assigned() IS NOT NULL AS in_a_block;
ROLLBACK;
SELECT n, note FROM tx ORDER BY n;
INSERT INTO tx VALUES (2, 'committed');
COMMIT;
\echo '-- statements that cannot run in a block are sent without BEGIN'
VACUUM tx;
\echo '-- an error ends the implicit transaction'
\set ON_ERROR_STOP off
INSERT INTO tx VALUES (3, 'lost');
INSERT INTO tx VALUES (2, 'duplicate');
SELECT 'aborted';
ROLLBACK;
\set AUTOCOMMIT on
SELECT n, note FROM tx ORDER BY n;
--@ end psql

--@ psql
\set ON_ERROR_STOP off
\echo '-- ON_ERROR_ROLLBACK on: a savepoint before each statement in a block'
\set ON_ERROR_ROLLBACK on
BEGIN;
INSERT INTO tx VALUES (10, 'before the error');
INSERT INTO tx VALUES (10, 'duplicate');
SELECT 1 / 0;
INSERT INTO tx VALUES (11, 'after the errors');
COMMIT;
\echo '-- ON_ERROR_ROLLBACK interactive: only for interactive input, so not here'
\set ON_ERROR_ROLLBACK interactive
BEGIN;
INSERT INTO tx VALUES (20, 'before the error');
INSERT INTO tx VALUES (20, 'duplicate');
INSERT INTO tx VALUES (21, 'after the error');
COMMIT;
\echo '-- ON_ERROR_ROLLBACK with a savepoint of our own, and with \\;'
\set ON_ERROR_ROLLBACK on
BEGIN;
SAVEPOINT mine;
INSERT INTO tx VALUES (30, 'in my savepoint');
SELECT no_such_column FROM tx;
RELEASE SAVEPOINT mine;
INSERT INTO tx VALUES (31, 'one') \; INSERT INTO tx VALUES (31, 'two');
INSERT INTO tx VALUES (32, 'last');
COMMIT;
\echo '-- ON_ERROR_ROLLBACK with AUTOCOMMIT off'
\set AUTOCOMMIT off
INSERT INTO tx VALUES (40, 'implicit block');
INSERT INTO tx VALUES (40, 'duplicate');
INSERT INTO tx VALUES (41, 'still in it');
COMMIT;
\set AUTOCOMMIT on
\set ON_ERROR_ROLLBACK off
\echo '-- a bad value'
\set ON_ERROR_ROLLBACK sometimes
\set AUTOCOMMIT maybe
--@ end psql

SELECT n, note FROM tx ORDER BY n;

-- --single-transaction: psql wraps the whole input in BEGIN and COMMIT.
--@ psql --single-transaction
INSERT INTO tx VALUES (50, 'single transaction');
INSERT INTO tx VALUES (51, 'single transaction');
SELECT n, note, xmin = (SELECT xmin FROM tx WHERE n = 50) AS same_xact FROM tx WHERE n >= 50 ORDER BY n;
--@ end psql

-- With ON_ERROR_STOP, an error rolls it all back.
--@ error
--@ psql --single-transaction
INSERT INTO tx VALUES (60, 'rolled back');
INSERT INTO tx VALUES (50, 'duplicate');
INSERT INTO tx VALUES (61, 'never sent');
--@ end psql

-- Without ON_ERROR_STOP, the errors abort the transaction and the end of
-- input sends COMMIT, which rolls back.
--@ psql --single-transaction
\set ON_ERROR_STOP off
INSERT INTO tx VALUES (70, 'rolled back too');
INSERT INTO tx VALUES (50, 'duplicate');
INSERT INTO tx VALUES (71, 'in an aborted transaction');
--@ end psql

-- A COMMIT of the script's own inside a single transaction.
--@ psql --single-transaction
INSERT INTO tx VALUES (80, 'before my commit');
COMMIT;
INSERT INTO tx VALUES (81, 'after my commit');
--@ end psql

SELECT n, note FROM tx ORDER BY n;

-- ON_ERROR_STOP on: the error, then nothing more; psql ends with status 3.
--@ error
--@ psql
INSERT INTO tx VALUES (90, 'before');
INSERT INTO tx VALUES (90, 'duplicate');
INSERT INTO tx VALUES (91, 'never sent');
--@ end psql

-- ON_ERROR_STOP on inside a transaction block: the block is left open
-- when psql ends, so the server rolls it back.
--@ error
--@ psql
BEGIN;
INSERT INTO tx VALUES (92, 'in the block');
SELECT 1 / 0;
COMMIT;
--@ end psql

SELECT n, note FROM tx WHERE n >= 90 ORDER BY n;

-- A backslash command that fails stops psql too.
--@ error
--@ psql
SELECT 'before' AS b;
\no_such_command
SELECT 'never';
--@ end psql
