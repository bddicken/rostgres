-- Foreign data: files, another database, and connections of our own.
--
-- Part one reads files through file_fdw: plain text, CSV with a header and
-- with odd quoting, Latin-1, a program's output, files with bad lines, a
-- file that is not there.  Part two treats a second database of the same
-- cluster as a remote shop through postgres_fdw: what is pushed to it and
-- what is done here, writes, constraints and triggers on foreign tables,
-- foreign partitions, transactions, connections that come and go, user
-- mappings and privileges, the catalogs.  The remote database is also read
-- directly, in the session "remote", to show what arrived there.  Part three
-- does the same by hand with dblink.
--
-- Remote backends started by postgres_fdw and dblink are sessions of their
-- own on this cluster.  Each server sets its own application_name, so that
-- the one backend a step means to terminate can be found by name.

------------------------------------------------------------------------------
-- Part one: file_fdw.
------------------------------------------------------------------------------

CREATE EXTENSION file_fdw;

CREATE TABLE stock (id int PRIMARY KEY, name text NOT NULL, price numeric(8,2), note text);
INSERT INTO stock VALUES
    (1, 'apple', 1.20, 'red'), (2, 'banana', 0.55, NULL), (3, 'cherry', 7.00, 'per kg, "dark"'),
    (4, 'date', 3.10, 'tab	inside'), (5, 'elder', NULL, 'back\slash'), (6, 'fig', 2.25, '');

COPY stock TO '@RUN@/stock.txt';
COPY stock TO '@RUN@/stock.csv' (FORMAT csv, HEADER);
COPY stock TO '@RUN@/odd.csv' (FORMAT csv, DELIMITER ';', QUOTE '''', ESCAPE '\', NULL 'NA', FORCE_QUOTE (name));
COPY (VALUES (1, 'café'), (2, 'naïve'), (3, 'Zürich')) TO '@RUN@/latin1.txt' (ENCODING 'LATIN1');
-- Text format passes commas through, so these lines are CSV that COPY would
-- never write: two prices that are not numbers; then a line one field short.
COPY (VALUES ('1,ok,2.50'), ('2,bad,abc'), ('3,"quoted, comma",1.5'), ('4,ok,9.75'), ('5,worse,x1'))
    TO '@RUN@/typos.csv';
COPY (VALUES ('1,ok,2.50'), ('2,short')) TO '@RUN@/short.csv';
SELECT pg_read_file('@RUN@/odd.csv');

CREATE SERVER files FOREIGN DATA WRAPPER file_fdw;
CREATE FOREIGN TABLE stock_txt (id int, name text, price numeric(8,2), note text)
    SERVER files OPTIONS (filename '@RUN@/stock.txt');
CREATE FOREIGN TABLE stock_csv (id int, name text, price numeric(8,2), note text)
    SERVER files OPTIONS (filename '@RUN@/stock.csv', format 'csv', header 'true');
CREATE FOREIGN TABLE stock_odd (id int, name text, price numeric(8,2), note text)
    SERVER files OPTIONS (filename '@RUN@/odd.csv', format 'csv', delimiter ';', quote '''',
                          escape '\', null 'NA');

SELECT * FROM stock_txt ORDER BY id;
SELECT id, name, note, note IS NULL AS null_note FROM stock_csv ORDER BY id;
SELECT id, name, price, note, note IS NULL AS null_note FROM stock_odd ORDER BY id;

-- Column options: force_null turns the quoted empty string into a null,
-- force_not_null the unquoted one into an empty string.
ALTER FOREIGN TABLE stock_csv ALTER COLUMN note OPTIONS (ADD force_null 'true');
SELECT id, note, note IS NULL AS null_note FROM stock_csv WHERE id IN (2, 6) ORDER BY id;
ALTER FOREIGN TABLE stock_csv ALTER COLUMN note OPTIONS (DROP force_null, ADD force_not_null 'true');
SELECT id, note, note IS NULL AS null_note FROM stock_csv WHERE id IN (2, 6) ORDER BY id;

-- header 'match' insists on the column names.
CREATE FOREIGN TABLE stock_named (id int, label text, price numeric, note text)
    SERVER files OPTIONS (filename '@RUN@/stock.csv', format 'csv', header 'match');
--@ error 22P04
SELECT * FROM stock_named;

-- Encodings.
CREATE FOREIGN TABLE words (id int, word text)
    SERVER files OPTIONS (filename '@RUN@/latin1.txt', encoding 'LATIN1');
SELECT id, word, length(word), octet_length(word) FROM words ORDER BY id;
ALTER FOREIGN TABLE words OPTIONS (DROP encoding);
--@ error 22021
SELECT * FROM words;

-- Plans show the file and its size; costs follow the size until ANALYZE.
EXPLAIN SELECT * FROM stock_txt WHERE price > 1;
EXPLAIN SELECT s.id, c.note FROM stock s JOIN stock_csv c ON c.id = s.id WHERE s.price < 5;
ANALYZE stock_csv;
SELECT attname, null_frac, avg_width, n_distinct FROM pg_stats
WHERE tablename = 'stock_csv' ORDER BY attname;
EXPLAIN SELECT s.id, c.note FROM stock s JOIN stock_csv c ON c.id = s.id WHERE s.price < 5;
SELECT s.id, s.name, s.price, c.price AS file_price, s.price IS NOT DISTINCT FROM c.price AS same
FROM stock s JOIN stock_csv c ON c.id = s.id ORDER BY s.id;

-- A program instead of a file.
CREATE FOREIGN TABLE stock_prog (id int, name text, price numeric(8,2), note text)
    SERVER files OPTIONS (program 'grep -v banana @RUN@/stock.csv', format 'csv', header 'true');
SELECT id, name FROM stock_prog ORDER BY id;
EXPLAIN (COSTS OFF) SELECT id FROM stock_prog;
--@ error 42601
CREATE FOREIGN TABLE both_ways (a int) SERVER files
    OPTIONS (filename '@RUN@/stock.csv', program 'cat');

-- Bad data: the error names the line; on_error skips the line or nulls the
-- field instead.  Only the columns a query needs are converted at all.
CREATE FOREIGN TABLE typos (id int, label text, price numeric)
    SERVER files OPTIONS (filename '@RUN@/typos.csv', format 'csv');
--@ error 22P02
SELECT * FROM typos;
SELECT id, label FROM typos ORDER BY id;
ALTER FOREIGN TABLE typos OPTIONS (ADD on_error 'ignore', ADD log_verbosity 'verbose');
SELECT id, price FROM typos ORDER BY id;
ALTER FOREIGN TABLE typos OPTIONS (ADD reject_limit '1', SET log_verbosity 'default');
--@ error 22P02
SELECT * FROM typos;
ALTER FOREIGN TABLE typos OPTIONS (DROP reject_limit, SET on_error 'set_null');
SELECT * FROM typos ORDER BY id;
CREATE FOREIGN TABLE short (id int, label text, price numeric)
    SERVER files OPTIONS (filename '@RUN@/short.csv', format 'csv');
--@ error 22P04
SELECT * FROM short;
CREATE FOREIGN TABLE missing (a int) SERVER files OPTIONS (filename '@RUN@/nowhere.csv');
--@ error 58P01
SELECT * FROM missing;
EXPLAIN SELECT * FROM missing;

-- Files are read-only, and options are checked.
--@ error 0A000
INSERT INTO stock_csv VALUES (7, 'grape', 4.00, NULL);
--@ error HV00D
ALTER FOREIGN TABLE stock_csv OPTIONS (ADD filname 'x');
--@ error HV00D
ALTER SERVER files OPTIONS (ADD format 'csv');

-- Who may read files.
CREATE ROLE clerk LOGIN;
GRANT USAGE ON FOREIGN SERVER files TO clerk;
GRANT CREATE ON SCHEMA public TO clerk;
--@ session clerk user=clerk
--@ error 42501
SELECT * FROM stock_csv;
--@ error 42501
CREATE FOREIGN TABLE clerk_csv (id int, name text, price numeric, note text) SERVER files
    OPTIONS (filename '@RUN@/stock.csv', format 'csv', header 'true');
--@ session main
GRANT pg_read_server_files TO clerk;
--@ session clerk
CREATE FOREIGN TABLE clerk_csv (id int, name text, price numeric, note text) SERVER files
    OPTIONS (filename '@RUN@/stock.csv', format 'csv', header 'true');
SELECT id, name, price FROM clerk_csv ORDER BY id DESC LIMIT 2;
--@ error 42501
CREATE FOREIGN TABLE clerk_prog (a text) SERVER files OPTIONS (program 'echo hi');
--@ session main
--@ disconnect clerk

------------------------------------------------------------------------------
-- Part two: postgres_fdw against the database "remote".
------------------------------------------------------------------------------

CREATE DATABASE remote;
--@ session remote dbname=remote
CREATE EXTENSION fuzzystrmatch;
CREATE SCHEMA shop;
CREATE TABLE shop.customers (
    id int PRIMARY KEY,
    name text NOT NULL,
    country text NOT NULL DEFAULT 'NL',
    tier text COLLATE "C");
CREATE TABLE shop.orders (
    id int PRIMARY KEY,
    customer_id int NOT NULL REFERENCES shop.customers,
    amount numeric(10,2),
    status text NOT NULL DEFAULT 'new',
    placed date);
CREATE INDEX ON shop.orders (customer_id);
CREATE TABLE shop.products (
    sku text COLLATE "C" PRIMARY KEY,
    title text NOT NULL,
    price numeric(8,2) NOT NULL DEFAULT 9.99,
    weight_g int CHECK (weight_g > 0),
    vat numeric GENERATED ALWAYS AS (price * 0.21) STORED,
    added date DEFAULT '2024-06-01');
CREATE TABLE shop.scratch (n int);
CREATE TABLE shop.lines (id int PRIMARY KEY, qty int, unit numeric, total numeric, src text);
CREATE TABLE shop.ledger (id int, amount numeric);
CREATE TABLE sales_eu (id int PRIMARY KEY, region text NOT NULL, amount numeric(10,2) NOT NULL);
CREATE TABLE sales_us (id int PRIMARY KEY, region text NOT NULL, amount numeric(10,2) NOT NULL);
CREATE VIEW shop.session_info AS
    SELECT current_user::text AS usr, current_setting('application_name') AS app,
           current_setting('transaction_isolation') AS iso, current_setting('search_path') AS path,
           current_setting('TimeZone') AS tz, current_setting('DateStyle') AS ds,
           current_setting('extra_float_digits') AS efd;
INSERT INTO shop.customers
SELECT i, (ARRAY['Ada','Ben','Cleo','Dirk','Eve','Finn','Gus','Hana'])[1 + i % 8] || ' ' || i,
       (ARRAY['NL','DE','FR','US'])[1 + i % 4],
       CASE WHEN i % 5 = 0 THEN 'gold' WHEN i % 3 = 0 THEN 'silver' ELSE 'basic' END
FROM generate_series(1, 40) i;
INSERT INTO shop.orders
SELECT i, 1 + (i * 7) % 40, ((i * 37) % 500 + 1) * 1.25,
       (ARRAY['new','paid','shipped'])[1 + i % 3], date '2024-01-01' + i % 60
FROM generate_series(1, 120) i;
-- A refund: a negative amount, which the local declaration says cannot be.
INSERT INTO shop.orders VALUES (121, 1, -5.00, 'refund', NULL);
INSERT INTO shop.products (sku, title, price, weight_g) VALUES
    ('A-1', 'anvil', 120.00, 50000), ('B-2', 'bucket', 4.50, 800), ('C-3', 'chain', 15.25, 2000);
INSERT INTO shop.ledger VALUES (100, 10), (101, 20);
INSERT INTO sales_eu VALUES (1, 'eu', 100.00), (2, 'eu', 250.00);
INSERT INTO sales_us VALUES (3, 'us', 75.00), (4, 'us', 900.00);
ANALYZE;

--@ session main
CREATE EXTENSION postgres_fdw;
CREATE EXTENSION fuzzystrmatch;
CREATE SERVER loop FOREIGN DATA WRAPPER postgres_fdw
    OPTIONS (host '@RUN@', port '5432', dbname 'remote', application_name 'fdw_loop');
CREATE SERVER loop2 FOREIGN DATA WRAPPER postgres_fdw
    OPTIONS (host '@RUN@', port '5432', dbname 'remote', application_name 'fdw_loop2');
CREATE USER MAPPING FOR postgres SERVER loop OPTIONS (user 'postgres');
CREATE USER MAPPING FOR postgres SERVER loop2 OPTIONS (user 'postgres');

CREATE FOREIGN TABLE customers (id int NOT NULL, name text, country text, tier text)
    SERVER loop OPTIONS (schema_name 'shop', table_name 'customers');
CREATE FOREIGN TABLE orders (
    id int NOT NULL,
    cust int OPTIONS (column_name 'customer_id'),
    amount numeric(10,2) CHECK (amount >= 0),
    status text,
    placed date)
    SERVER loop OPTIONS (schema_name 'shop', table_name 'orders');
CREATE FOREIGN TABLE session_info (usr text, app text, iso text, path text, tz text, ds text, efd text)
    SERVER loop OPTIONS (schema_name 'shop');
-- What the remote session is told: its own settings, not ours.
SELECT * FROM session_info;
SELECT id, name, country, tier FROM customers WHERE id <= 6 ORDER BY id;

-- IMPORT FOREIGN SCHEMA, with and without the column details.
CREATE SCHEMA full_import;
CREATE SCHEMA bare_import;
IMPORT FOREIGN SCHEMA shop LIMIT TO (products, session_info) FROM SERVER loop INTO full_import
    OPTIONS (import_default 'true');
IMPORT FOREIGN SCHEMA shop EXCEPT (customers, orders, scratch, lines, ledger)
    FROM SERVER loop INTO bare_import
    OPTIONS (import_collate 'false', import_not_null 'false', import_generated 'false');
--@ error 42P07
IMPORT FOREIGN SCHEMA shop LIMIT TO (products) FROM SERVER loop INTO bare_import;
--@ error HV00Q
IMPORT FOREIGN SCHEMA nosuch FROM SERVER loop INTO bare_import;
SELECT c.relnamespace::regnamespace AS schema, c.relname, a.attnum, a.attname,
       format_type(a.atttypid, a.atttypmod) AS type, a.attnotnull, a.attgenerated,
       pg_get_expr(d.adbin, d.adrelid) AS expr, co.collname, a.attfdwoptions
FROM pg_class c
     JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0
     LEFT JOIN pg_attrdef d ON d.adrelid = c.oid AND d.adnum = a.attnum
     LEFT JOIN pg_collation co ON co.oid = a.attcollation AND a.attcollation <> 100
WHERE c.relnamespace IN ('full_import'::regnamespace, 'bare_import'::regnamespace)
ORDER BY 1, 2, 3;
SELECT sku, title, price, weight_g, vat, added FROM full_import.products ORDER BY sku;

-- What is shipped: built-in immutable operators and functions are; volatile
-- ones, explicit collations and functions of our own are not, nor those of
-- an extension until the server lists it.
EXPLAIN (VERBOSE, COSTS OFF)
SELECT id, name FROM customers WHERE country = 'DE' AND id % 3 = 0 AND upper(tier) <> 'GOLD' AND name ~ 'n';
EXPLAIN (VERBOSE, COSTS OFF) SELECT id FROM customers WHERE random() < 2 AND id < 3;
EXPLAIN (VERBOSE, COSTS OFF) SELECT id FROM customers WHERE name < 'B' COLLATE "POSIX";
CREATE FUNCTION is_even(int) RETURNS boolean IMMUTABLE LANGUAGE plpgsql AS 'BEGIN RETURN $1 % 2 = 0; END';
EXPLAIN (VERBOSE, COSTS OFF) SELECT id FROM customers WHERE is_even(id) AND country = 'NL';
EXPLAIN (VERBOSE, COSTS OFF) SELECT id, name FROM customers WHERE soundex(name) = soundex('Adda 8');
ALTER SERVER loop OPTIONS (ADD extensions 'fuzzystrmatch');
EXPLAIN (VERBOSE, COSTS OFF) SELECT id, name FROM customers WHERE soundex(name) = soundex('Adda 8');
SELECT id, name FROM customers WHERE soundex(name) = soundex('Adda 8') ORDER BY id;

-- Joins: on one server they become one remote query; across servers not.
-- At these sizes the semi-join is cheaper done here.
EXPLAIN (VERBOSE, COSTS OFF)
SELECT c.name, o.id, o.amount FROM customers c JOIN orders o ON o.cust = c.id
WHERE c.country = 'FR' AND o.status = 'paid' ORDER BY o.id;
SELECT c.name, o.id, o.amount FROM customers c JOIN orders o ON o.cust = c.id
WHERE c.country = 'FR' AND o.status = 'paid' ORDER BY o.id;
CREATE FOREIGN TABLE orders2 (id int, cust int OPTIONS (column_name 'customer_id'), amount numeric(10,2), status text)
    SERVER loop2 OPTIONS (schema_name 'shop', table_name 'orders');
EXPLAIN (VERBOSE, COSTS OFF)
SELECT c.name, o.id FROM customers c JOIN orders2 o ON o.cust = c.id WHERE o.amount > 620;
EXPLAIN (VERBOSE, COSTS OFF)
SELECT c.id, c.name FROM customers c WHERE EXISTS (SELECT 1 FROM orders o WHERE o.cust = c.id AND o.amount > 610);
-- A self-join that multiplies rows is cheaper here, until a high startup
-- cost makes one remote query beat two.
EXPLAIN SELECT a.id, b.id FROM customers a JOIN customers b ON a.country = b.country;
ALTER SERVER loop OPTIONS (ADD fdw_startup_cost '100000');
EXPLAIN SELECT a.id, b.id FROM customers a JOIN customers b ON a.country = b.country;
ALTER SERVER loop OPTIONS (DROP fdw_startup_cost);
-- With remote estimates the remote planner's numbers come back, and a
-- nested loop can probe the remote table once per outer row.
ALTER FOREIGN TABLE orders OPTIONS (ADD use_remote_estimate 'true');
CREATE TABLE wanted (cust int PRIMARY KEY);
INSERT INTO wanted VALUES (3), (17), (40);
ANALYZE wanted;
ALTER SERVER loop OPTIONS (ADD fdw_startup_cost '0', ADD fdw_tuple_cost '1');
EXPLAIN (VERBOSE, COSTS OFF)
SELECT w.cust, o.id, o.amount FROM wanted w JOIN orders o ON o.cust = w.cust;
SELECT w.cust, o.id, o.amount FROM wanted w JOIN orders o ON o.cust = w.cust ORDER BY w.cust, o.id;
ALTER SERVER loop OPTIONS (DROP fdw_startup_cost, DROP fdw_tuple_cost);
ALTER FOREIGN TABLE orders OPTIONS (DROP use_remote_estimate);

-- Grouping, ordering and limits.
EXPLAIN (VERBOSE, COSTS OFF)
SELECT status, count(*), sum(amount), min(placed), max(placed) FROM orders
GROUP BY status HAVING sum(amount) > 1000 ORDER BY status;
SELECT status, count(*), sum(amount), min(placed), max(placed) FROM orders
GROUP BY status HAVING sum(amount) > 1000 ORDER BY status;
EXPLAIN (VERBOSE, COSTS OFF) SELECT id, amount FROM orders ORDER BY amount DESC, id LIMIT 3;
SELECT id, amount FROM orders ORDER BY amount DESC, id LIMIT 3;
EXPLAIN (VERBOSE, COSTS OFF)
SELECT cust, count(DISTINCT status), string_agg(id::text, ',' ORDER BY id) FROM orders
WHERE cust <= 3 GROUP BY cust;
EXPLAIN (VERBOSE, COSTS OFF)
SELECT id, amount, rank() OVER (PARTITION BY status ORDER BY amount DESC) FROM orders WHERE cust = 8;
EXPLAIN (VERBOSE, COSTS OFF) SELECT status, sum(amount * random()) FROM orders GROUP BY status;
ALTER FOREIGN TABLE orders OPTIONS (ADD fetch_size '7');
SELECT count(*), sum(amount), sum(id) FROM (SELECT id, amount FROM orders WHERE random() < 2) s;
ALTER FOREIGN TABLE orders OPTIONS (DROP fetch_size);

-- Constraints on foreign tables are trusted, not checked: the refund is
-- there until constraint exclusion believes the CHECK.
SELECT id, cust, amount, status, placed FROM orders WHERE amount < 0;
SET constraint_exclusion = on;
EXPLAIN (VERBOSE, COSTS OFF) SELECT id FROM orders WHERE amount < 0;
SELECT id, cust, amount, status, placed FROM orders WHERE amount < 0;
RESET constraint_exclusion;

-- Writes.
INSERT INTO orders VALUES (200, 2, 10.00, 'new', '2024-03-01');
-- No local default for status: an explicit null goes, and the remote NOT
-- NULL says no.
--@ error 23502
INSERT INTO orders (id, cust, amount, placed) VALUES (201, 2, 11.00, '2024-03-02') RETURNING *;
INSERT INTO orders VALUES (201, 2, 11.00, 'new', '2024-03-02') RETURNING *;
EXPLAIN (VERBOSE, COSTS OFF)
INSERT INTO orders VALUES (202, 3, 1, 'new', '2024-03-03'), (203, 3, 2, 'new', '2024-03-03');
ALTER FOREIGN TABLE orders OPTIONS (ADD batch_size '3');
INSERT INTO orders SELECT 201 + i, 3, i * 1.5, 'batch', date '2024-03-03' + i FROM generate_series(1, 7) i;
INSERT INTO orders VALUES (200, 9, 99, 'dup', NULL), (220, 9, 99, 'fresh', NULL) ON CONFLICT DO NOTHING;
--@ error 42P10
INSERT INTO orders VALUES (221, 9, 99, 'dup', NULL) ON CONFLICT (id) DO NOTHING;
-- The local CHECK is not applied to new rows either.
INSERT INTO orders VALUES (222, 9, -1, 'negative', NULL);
--@ error 23505
INSERT INTO orders VALUES (200, 2, 1, 'again', NULL);
COPY orders (id, cust, amount, status, placed) FROM STDIN;
230	5	12.50	copied	2024-04-01
231	5	\N	copied	\N
\.
--@ session remote
SELECT id, customer_id, amount, status, placed FROM shop.orders WHERE id >= 200 ORDER BY id;
-- The batched rows came in one transaction.
SELECT count(DISTINCT xmin::text) FROM shop.orders WHERE id BETWEEN 202 AND 208;
--@ session main
ALTER FOREIGN TABLE orders OPTIONS (DROP batch_size);

EXPLAIN (VERBOSE, COSTS OFF) UPDATE orders SET status = 'paid', amount = amount + 1 WHERE id >= 220;
UPDATE orders SET status = 'paid', amount = amount + 1 WHERE id >= 220 RETURNING id, status, amount;
EXPLAIN (VERBOSE, COSTS OFF) UPDATE orders SET placed = placed + 1 WHERE id >= 220 AND random() < 2;
EXPLAIN (VERBOSE, COSTS OFF)
UPDATE orders o SET status = 'wanted' FROM wanted w WHERE o.cust = w.cust AND o.id > 200;
UPDATE orders o SET status = 'wanted' FROM wanted w WHERE o.cust = w.cust AND o.id > 200
RETURNING o.id, o.cust, o.status;
EXPLAIN (VERBOSE, COSTS OFF) DELETE FROM orders WHERE status = 'batch' AND amount > 6 RETURNING id, amount;
DELETE FROM orders WHERE status = 'wanted' AND amount > 6 RETURNING id, amount;
EXPLAIN (VERBOSE, COSTS OFF) DELETE FROM orders WHERE id = 231 AND is_even(cust) IS NOT TRUE;
--@ error 0A000
MERGE INTO orders o USING wanted w ON o.cust = w.cust
WHEN MATCHED THEN UPDATE SET status = 'merged';
ALTER FOREIGN TABLE customers OPTIONS (ADD updatable 'false');
--@ error 55000
UPDATE customers SET tier = 'gold' WHERE id = 1;
ALTER FOREIGN TABLE customers OPTIONS (SET updatable 'true');
INSERT INTO customers VALUES (41, 'Ivo 41', 'BE', 'basic');

-- TRUNCATE goes to the remote table unless the table says no.
CREATE FOREIGN TABLE scratch (n int) SERVER loop OPTIONS (schema_name 'shop', truncatable 'false');
INSERT INTO scratch SELECT generate_series(1, 5);
--@ error 55000
TRUNCATE scratch;
ALTER FOREIGN TABLE scratch OPTIONS (SET truncatable 'true');
TRUNCATE scratch;

-- Defaults and sequences are computed here; a generated column is left to
-- the remote side, which has none.
CREATE SEQUENCE line_ids START 500;
CREATE FOREIGN TABLE lines (
    id int DEFAULT nextval('line_ids'),
    qty int DEFAULT 1,
    unit numeric,
    total numeric GENERATED ALWAYS AS (qty * unit) STORED,
    src text DEFAULT 'local')
    SERVER loop OPTIONS (schema_name 'shop');
EXPLAIN (VERBOSE, COSTS OFF) INSERT INTO lines (unit) VALUES (2.5);
INSERT INTO lines (unit) VALUES (2.5) RETURNING *;
INSERT INTO lines (qty, unit) VALUES (3, 4), (5, 6) RETURNING *;
--@ session remote
INSERT INTO shop.lines VALUES (900, 2, 2, 999, 'remote');
--@ session main
SELECT * FROM lines ORDER BY id;

-- Triggers on a foreign table: a row trigger stops direct modification.
CREATE FUNCTION shout() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.status := upper(NEW.status);
    RETURN NEW;
END $$;
CREATE FUNCTION tell() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE NOTICE '% % on %', TG_WHEN, TG_OP, TG_TABLE_NAME;
    RETURN NULL;
END $$;
CREATE TRIGGER orders_shout BEFORE INSERT OR UPDATE ON orders FOR EACH ROW EXECUTE FUNCTION shout();
CREATE TRIGGER orders_tell AFTER INSERT OR UPDATE ON orders FOR EACH STATEMENT EXECUTE FUNCTION tell();
EXPLAIN (VERBOSE, COSTS OFF) UPDATE orders SET status = 'held' WHERE id = 200;
UPDATE orders SET status = 'held' WHERE id = 200 RETURNING id, status;
INSERT INTO orders VALUES (240, 4, 4, 'quiet', NULL) RETURNING id, status;
DROP TRIGGER orders_shout ON orders;
DROP TRIGGER orders_tell ON orders;

-- Foreign partitions: tuple routing, async scans, and rows that cannot move.
CREATE TABLE sales (id int, region text, amount numeric(10,2)) PARTITION BY LIST (region);
CREATE FOREIGN TABLE sales_eu PARTITION OF sales FOR VALUES IN ('eu')
    SERVER loop OPTIONS (table_name 'sales_eu', async_capable 'true');
CREATE FOREIGN TABLE sales_us PARTITION OF sales FOR VALUES IN ('us')
    SERVER loop2 OPTIONS (table_name 'sales_us', async_capable 'true');
CREATE TABLE sales_asia PARTITION OF sales FOR VALUES IN ('asia');
INSERT INTO sales VALUES (5, 'eu', 10), (6, 'us', 20), (7, 'asia', 30);
EXPLAIN (VERBOSE, COSTS OFF) SELECT * FROM sales WHERE amount > 50;
SELECT * FROM sales WHERE amount > 50 ORDER BY id;
-- Updated on the remote side, a row that leaves its partition's values
-- stays where it is, whether the update is direct or row by row.
UPDATE sales SET region = 'us' WHERE id = 1;
UPDATE sales SET region = 'asia' WHERE id = 3 AND random() < 2;
-- Moving a local row into a foreign partition that is itself being updated
-- is refused; once pruning leaves the foreign partition out, the row moves.
--@ error 0A000
UPDATE sales SET region = 'eu' WHERE id = 7;
UPDATE sales SET region = 'eu' WHERE region = 'asia' AND id = 7;
SELECT tableoid::regclass, * FROM sales ORDER BY id;
--@ session remote
SELECT 'eu' AS t, * FROM sales_eu UNION ALL SELECT 'us', * FROM sales_us ORDER BY 1, 2;
--@ session main

-- An inheritance child.
CREATE TABLE ledger (id int, amount numeric);
INSERT INTO ledger VALUES (1, 5), (2, 6);
CREATE FOREIGN TABLE ledger_remote () INHERITS (ledger) SERVER loop OPTIONS (schema_name 'shop', table_name 'ledger');
EXPLAIN (VERBOSE, COSTS OFF) UPDATE ledger SET amount = amount * 2 WHERE amount > 5;
UPDATE ledger SET amount = amount * 2 WHERE amount > 5;
SELECT tableoid::regclass, * FROM ledger ORDER BY id;

-- Transactions: the remote transaction follows the local one, savepoints
-- included, at repeatable read or above.
BEGIN;
INSERT INTO orders VALUES (300, 1, 1, 'rolled back', NULL);
SELECT iso FROM session_info;
ROLLBACK;
BEGIN ISOLATION LEVEL SERIALIZABLE;
SELECT iso FROM session_info;
INSERT INTO orders VALUES (301, 1, 1, 'kept', NULL);
SAVEPOINT s1;
INSERT INTO orders VALUES (302, 1, 1, 'undone', NULL);
ROLLBACK TO s1;
INSERT INTO orders VALUES (303, 1, 1, 'kept too', NULL);
SAVEPOINT s2;
--@ error 23505
INSERT INTO orders VALUES (301, 1, 1, 'duplicate', NULL);
ROLLBACK TO s2;
SELECT id, status FROM orders WHERE id >= 300 ORDER BY id;
COMMIT;
--@ session remote
SELECT id, status FROM shop.orders WHERE id >= 300 ORDER BY id;
--@ session main
BEGIN;
INSERT INTO orders VALUES (304, 1, 1, 'prepared', NULL);
--@ error 0A000
PREPARE TRANSACTION 'fdw';
SELECT id FROM orders WHERE id >= 300 ORDER BY id;

-- Connections: one per server and user, kept until asked to go.
SELECT server_name, user_name, valid, used_in_xact FROM postgres_fdw_get_connections() ORDER BY 1;
SELECT postgres_fdw_disconnect('loop2');
SELECT server_name, user_name, valid, used_in_xact FROM postgres_fdw_get_connections() ORDER BY 1;
BEGIN;
SELECT count(*) FROM orders2;
SELECT server_name, valid, used_in_xact FROM postgres_fdw_get_connections() ORDER BY 1;
SELECT postgres_fdw_disconnect_all();
COMMIT;
SELECT postgres_fdw_disconnect_all();
SELECT server_name FROM postgres_fdw_get_connections() ORDER BY 1;
ALTER SERVER loop2 OPTIONS (ADD keep_connections 'off');
SELECT count(*) FROM orders2;
SELECT server_name FROM postgres_fdw_get_connections() ORDER BY 1;
ALTER SERVER loop2 OPTIONS (DROP keep_connections);

-- A remote backend that goes away between transactions is replaced quietly;
-- one that goes away inside a transaction takes the transaction with it.
CREATE SERVER victim FOREIGN DATA WRAPPER postgres_fdw
    OPTIONS (host '@RUN@', port '5432', dbname 'remote', application_name 'fdw_victim');
CREATE USER MAPPING FOR postgres SERVER victim OPTIONS (user 'postgres');
CREATE FOREIGN TABLE victim_customers (id int, name text) SERVER victim
    OPTIONS (schema_name 'shop', table_name 'customers');
SELECT count(*) FROM victim_customers;
--@ session remote
SELECT count(*), bool_and(pg_terminate_backend(pid, 10000)) FROM pg_stat_activity
WHERE application_name = 'fdw_victim';
--@ session main
SELECT count(*) FROM victim_customers;
SELECT server_name, valid FROM postgres_fdw_get_connections() ORDER BY 1;
BEGIN;
SELECT name FROM victim_customers WHERE id = 1;
--@ session remote
SELECT count(*), bool_and(pg_terminate_backend(pid, 10000)) FROM pg_stat_activity
WHERE application_name = 'fdw_victim';
--@ session main
--@ error 08006
SELECT name FROM victim_customers WHERE id = 2;
ROLLBACK;
SELECT name FROM victim_customers WHERE id = 2;
SELECT postgres_fdw_disconnect_all();

-- Privileges and user mappings.
CREATE ROLE app LOGIN;
CREATE SCHEMA app_space AUTHORIZATION app;
GRANT SELECT ON customers, orders2, session_info TO app;
--@ session app user=app
--@ error 42704
SELECT count(*) FROM customers;
--@ session main
CREATE USER MAPPING FOR app SERVER loop OPTIONS (user 'postgres');
--@ session app
--@ error 2F003
SELECT count(*) FROM customers;
--@ error 42501
ALTER USER MAPPING FOR app SERVER loop OPTIONS (ADD password 'pw');
--@ session main
GRANT USAGE ON FOREIGN SERVER loop TO app;
--@ session app
ALTER USER MAPPING FOR app SERVER loop OPTIONS (ADD password 'pw');
--@ error 2F003
SELECT count(*) FROM customers;
--@ error 42501
ALTER USER MAPPING FOR app SERVER loop OPTIONS (ADD password_required 'false');
--@ session main
ALTER USER MAPPING FOR app SERVER loop OPTIONS (ADD password_required 'false');
--@ session app
SELECT count(*) FROM customers;
SELECT usr, app FROM session_info;
--@ error 42501
SELECT count(*) FROM orders;
--@ error 42704
SELECT count(*) FROM orders2;
--@ error 42501
CREATE FOREIGN TABLE app_space.app_orders (id int) SERVER loop2 OPTIONS (table_name 'orders');
--@ session main
CREATE USER MAPPING FOR PUBLIC SERVER loop2 OPTIONS (user 'postgres', password_required 'false');
--@ session app
SELECT count(*) FROM orders2;
SELECT server_name, user_name, valid FROM postgres_fdw_get_connections() ORDER BY 1;
--@ session main
--@ disconnect app

-- Options: added, changed, dropped, and the ones that are not options.
ALTER SERVER loop2 OPTIONS (ADD fetch_size '50', ADD async_capable 'false');
ALTER SERVER loop2 OPTIONS (SET fetch_size '25', DROP async_capable);
ALTER FOREIGN TABLE orders2 OPTIONS (ADD fetch_size '3');
--@ error HV00D
ALTER SERVER loop2 OPTIONS (ADD fetch_sise '10');
--@ error 22023
ALTER SERVER loop2 OPTIONS (SET fetch_size '0');
--@ error HV00D
ALTER SERVER loop2 OPTIONS (ADD user 'postgres');
--@ error HV00D
ALTER USER MAPPING FOR postgres SERVER loop2 OPTIONS (ADD host 'elsewhere');
--@ error 42601
ALTER FOREIGN TABLE orders2 OPTIONS (ADD updatable 'perhaps');
CREATE FOREIGN DATA WRAPPER blank;
ALTER FOREIGN DATA WRAPPER blank OPTIONS (ADD flavour 'salty', ADD colour 'grey');
CREATE SERVER nowhere FOREIGN DATA WRAPPER blank OPTIONS (anything 'goes');
CREATE FOREIGN TABLE void (a int) SERVER nowhere;
--@ error 55000
SELECT * FROM void;
--@ error HV00D
ALTER FOREIGN DATA WRAPPER file_fdw OPTIONS (ADD filename 'x');
ALTER FOREIGN DATA WRAPPER blank RENAME TO plain;

-- The catalogs.
SELECT fdwname, fdwowner::regrole, fdwhandler::regproc, fdwvalidator::regproc, fdwacl, fdwoptions
FROM pg_foreign_data_wrapper ORDER BY fdwname;
SELECT s.srvname, w.fdwname, s.srvowner::regrole, s.srvtype, s.srvversion, s.srvacl, s.srvoptions
FROM pg_foreign_server s JOIN pg_foreign_data_wrapper w ON w.oid = s.srvfdw ORDER BY s.srvname;
SELECT srvname, usename, umoptions FROM pg_user_mappings ORDER BY srvname, usename;
SELECT ftrelid::regclass, s.srvname, ftoptions
FROM pg_foreign_table f JOIN pg_foreign_server s ON s.oid = f.ftserver ORDER BY ftrelid::regclass::text;
SELECT foreign_server_name, option_name, option_value FROM information_schema.foreign_server_options
ORDER BY 1, 2;
SELECT authorization_identifier, foreign_server_name, option_name, option_value
FROM information_schema.user_mapping_options ORDER BY 1, 2, 3;

-- Dropping a server takes its dependents only when told to.
--@ error 2BP01
DROP SERVER loop2;
DROP SERVER nowhere CASCADE;
DROP FOREIGN DATA WRAPPER plain;
DROP USER MAPPING FOR app SERVER loop;
DROP SERVER loop2 CASCADE;
SELECT tableoid::regclass, * FROM sales ORDER BY id;

------------------------------------------------------------------------------
-- Part three: dblink.
------------------------------------------------------------------------------

CREATE EXTENSION dblink;
SELECT dblink_connect('shop', 'host=@RUN@ port=5432 dbname=remote user=postgres application_name=dbl_shop');
SELECT * FROM dblink('shop', 'SELECT id, name, tier FROM shop.customers WHERE id <= 4 ORDER BY id')
    AS t(id int, name text, tier text);
SELECT dblink_exec('shop', 'INSERT INTO shop.customers VALUES (42, ''Jo 42'', ''BE'', NULL)');
SELECT id, name, tier FROM customers WHERE id > 40 ORDER BY id;
SELECT dblink_open('shop', 'cur', 'SELECT id, amount FROM shop.orders WHERE customer_id = 8 ORDER BY id');
SELECT * FROM dblink_fetch('shop', 'cur', 2) AS t(id int, amount numeric);
SELECT * FROM dblink_fetch('shop', 'cur', 5) AS t(id int, amount numeric);
SELECT dblink_close('shop', 'cur');
SELECT dblink_send_query('shop', 'SELECT status, count(*) FROM shop.orders GROUP BY status ORDER BY status');
SELECT * FROM dblink_get_result('shop') AS t(status text, n bigint);
SELECT * FROM dblink_get_result('shop') AS t(status text, n bigint);
SELECT dblink_get_connections();
SELECT * FROM dblink('shop', 'SELECT * FROM shop.nope', false) AS t(x int);
SELECT dblink_error_message('shop');
SELECT dblink_exec('shop', 'UPDATE shop.nope SET x = 1', false);
--@ error 22012
SELECT * FROM dblink('shop', 'SELECT 1 / 0') AS t(x int);
--@ error 42804
SELECT * FROM dblink('shop', 'SELECT 1, 2') AS t(x int);

-- The unnamed connection, to this same database: its writes commit on their
-- own, whatever becomes of the local transaction.
CREATE TABLE journal (id int PRIMARY KEY, msg text);
SELECT dblink_connect('host=@RUN@ port=5432 dbname=postgres user=postgres application_name=dbl_self');
BEGIN;
INSERT INTO stock VALUES (7, 'grape', 4.00, 'lost');
SELECT dblink_exec('INSERT INTO journal VALUES (1, ''tried to add grape'')');
SELECT * FROM dblink('SELECT count(*) FROM stock') AS t(n bigint);
ROLLBACK;
SELECT * FROM journal ORDER BY id;
SELECT dblink_exec('BEGIN');
SELECT dblink_exec('INSERT INTO journal VALUES (2, ''rolled back remotely'')');
SELECT dblink_exec('ROLLBACK');
SELECT * FROM journal ORDER BY id;
SELECT dblink_get_pkey('stock');
SELECT dblink_build_sql_insert('stock', '1', 1, '{1}', '{100}');
SELECT dblink_exec(dblink_build_sql_insert('stock', '1', 1, '{1}', '{100}'));
SELECT id, name, price, note FROM stock WHERE id IN (1, 100) ORDER BY id;
SELECT dblink_disconnect();
SELECT dblink_disconnect('shop');
--@ error 08003
SELECT dblink_disconnect('shop');
--@ session clerk user=clerk
--@ error 2F003
SELECT dblink_connect('host=@RUN@ port=5432 dbname=remote');
--@ session main
--@ disconnect clerk

-- What the remote shop looks like now.
--@ session remote
SELECT id, name, country, tier FROM shop.customers WHERE id > 38 ORDER BY id;
SELECT status, count(*), sum(amount) FROM shop.orders GROUP BY status ORDER BY status;
--@ disconnect remote

-- The servers, user mappings and foreign tables stay, for the state probe
-- and pg_dump.  Their options hold the cluster's directory, which both mask.
--@ session main
SELECT postgres_fdw_disconnect_all();
