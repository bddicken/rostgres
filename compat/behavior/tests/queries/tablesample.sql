-- TABLESAMPLE, and the random machinery that can be seeded.
--
-- A sample with REPEATABLE is a function of the seed and of where every row
-- sits on disk.  Both servers ran the same statements before it, so the
-- rows are in the same places and exactly the same rows must come back: the
-- tests compare which rows, by key when there are few and by count and a
-- hash of the keys when there are many.  Samples without REPEATABLE are
-- only asked questions whose answer does not depend on the rows chosen.
--
-- The table is laid out with a fill factor so that pages hold a known number
-- of rows.  It is sampled whole, after deletes, after VACUUM and after
-- updates moved rows; partitioned, inherited and materialized relations are
-- sampled; samples sit in joins, subqueries, CTEs, LATERAL, nested-loop
-- rescans, UPDATE and DELETE, a view and EXPLAIN.  Then the contrib methods
-- SYSTEM_ROWS and SYSTEM_TIME, and setseed() with random() and its kin.

CREATE TABLE ts (
    id int PRIMARY KEY,
    grp int NOT NULL,
    pad char(180) NOT NULL,
    flag bool NOT NULL DEFAULT false
) WITH (fillfactor = 50);
INSERT INTO ts (id, grp, pad)
SELECT i, i % 7, 'row ' || i FROM generate_series(1, 3000) AS i;
ANALYZE ts;

-- The layout: rows per page and pages.
SELECT count(*) AS pages, min(n), max(n), sum(n)
FROM (SELECT (ctid::text::point)[0]::int AS blk, count(*) AS n FROM ts GROUP BY 1) AS b;
SELECT n, count(*) AS pages
FROM (SELECT (ctid::text::point)[0]::int AS blk, count(*) AS n FROM ts GROUP BY 1) AS b
GROUP BY n ORDER BY n;
SELECT relpages, reltuples FROM pg_class WHERE oid = 'ts'::regclass;

------------------------------------------------------------------------------
-- BERNOULLI and SYSTEM with a seed.
------------------------------------------------------------------------------

SELECT id, grp FROM ts TABLESAMPLE BERNOULLI (0.5) REPEATABLE (1) ORDER BY id;
SELECT id FROM ts TABLESAMPLE BERNOULLI (0.5) REPEATABLE (2) ORDER BY id;
SELECT count(*), sum(id), md5(string_agg(id::text, ',' ORDER BY id))
FROM ts TABLESAMPLE BERNOULLI (50) REPEATABLE (1);
SELECT count(*), sum(id), md5(string_agg(id::text, ',' ORDER BY id))
FROM ts TABLESAMPLE BERNOULLI (50) REPEATABLE (1);
SELECT count(*), sum(id) FROM ts TABLESAMPLE BERNOULLI (100) REPEATABLE (1);
SELECT count(*) FROM ts TABLESAMPLE BERNOULLI (0) REPEATABLE (1);
SELECT count(*), sum(id) FROM ts TABLESAMPLE BERNOULLI (0.0001) REPEATABLE (1);

-- SYSTEM takes whole pages: every sampled page comes back complete.
SELECT (ctid::text::point)[0]::int AS blk, count(*), min(id), max(id)
FROM ts TABLESAMPLE SYSTEM (5) REPEATABLE (3)
GROUP BY 1 ORDER BY 1;
SELECT count(*), sum(id), md5(string_agg(id::text, ',' ORDER BY id))
FROM ts TABLESAMPLE SYSTEM (50) REPEATABLE (3);
SELECT count(*) FROM ts TABLESAMPLE SYSTEM (100) REPEATABLE (3);
SELECT count(*) FROM ts TABLESAMPLE SYSTEM (0) REPEATABLE (3);

-- The same seed twice in one query gives the same rows twice.
SELECT count(*) AS both_sides,
       count(*) FILTER (WHERE a.id IS NULL OR b.id IS NULL) AS one_side
FROM (SELECT id FROM ts TABLESAMPLE BERNOULLI (10) REPEATABLE (7)) AS a
     FULL JOIN (SELECT id FROM ts TABLESAMPLE BERNOULLI (10) REPEATABLE (7)) AS b USING (id);
-- Different seeds overlap only in part.
SELECT count(*) FILTER (WHERE a.id IS NOT NULL AND b.id IS NOT NULL) AS shared,
       count(*) FILTER (WHERE b.id IS NULL) AS only_a,
       count(*) FILTER (WHERE a.id IS NULL) AS only_b
FROM (SELECT id FROM ts TABLESAMPLE BERNOULLI (10) REPEATABLE (7)) AS a
     FULL JOIN (SELECT id FROM ts TABLESAMPLE BERNOULLI (10) REPEATABLE (8)) AS b USING (id);

-- Seeds are float8: fractions, negative, huge, and from parameters.
SELECT s, count(*), sum(id)
FROM (VALUES (0.25::float8), (0.5), (-0.5), (1e30), (7)) AS v(s),
     LATERAL (SELECT id FROM ts TABLESAMPLE BERNOULLI (1) REPEATABLE (v.s)) AS x
GROUP BY s ORDER BY s;
SELECT id FROM ts TABLESAMPLE BERNOULLI (0.5) REPEATABLE ('2') ORDER BY id;
--@ bind 2
SELECT id FROM ts TABLESAMPLE BERNOULLI (0.5) REPEATABLE ($1) ORDER BY id;
--@ bind 3 1.5
SELECT count(*), min(id), max(id), sum(id) FROM ts TABLESAMPLE SYSTEM ($1) REPEATABLE ($2);
--@ bind 0.5 NULL
--@ error 2202G
SELECT id FROM ts TABLESAMPLE SYSTEM ($1) REPEATABLE ($2) ORDER BY id;

-- A REPEATABLE sample does not depend on setseed().
SELECT setseed(0.1);
SELECT md5(string_agg(id::text, ',' ORDER BY id)) FROM ts TABLESAMPLE BERNOULLI (5) REPEATABLE (11);
SELECT setseed(0.9);
SELECT md5(string_agg(id::text, ',' ORDER BY id)) FROM ts TABLESAMPLE BERNOULLI (5) REPEATABLE (11);

-- Without REPEATABLE, only answers that do not depend on the rows chosen.
SELECT count(*) FROM ts TABLESAMPLE BERNOULLI (100);
SELECT count(*) FROM ts TABLESAMPLE SYSTEM (100);
SELECT count(*) FROM ts TABLESAMPLE BERNOULLI (0);
SELECT count(*) FROM ts TABLESAMPLE SYSTEM (0);
SELECT count(*) <= 3000 FROM ts TABLESAMPLE BERNOULLI (30);

-- Arguments out of range, and wrong.
--@ error 2202H
SELECT count(*) FROM ts TABLESAMPLE BERNOULLI (101);
--@ error 2202H
SELECT count(*) FROM ts TABLESAMPLE SYSTEM (-1);
--@ error 2202H
SELECT count(*) FROM ts TABLESAMPLE BERNOULLI (NULL);
--@ error 2202G
SELECT count(*) FROM ts TABLESAMPLE BERNOULLI (10) REPEATABLE (NULL);
--@ error 2202H
SELECT count(*) FROM ts TABLESAMPLE SYSTEM ('NaN');
--@ error 42704
SELECT count(*) FROM ts TABLESAMPLE no_such_method (10);
--@ error 42704
SELECT count(*) FROM ts TABLESAMPLE abs (10);
--@ error 2202H
SELECT count(*) FROM ts TABLESAMPLE BERNOULLI (10, 20);
--@ error 42601
SELECT count(*) FROM ts TABLESAMPLE SYSTEM ();
--@ error 22P02
SELECT count(*) FROM ts TABLESAMPLE SYSTEM ('ten');

------------------------------------------------------------------------------
-- Samples after the table changed.
------------------------------------------------------------------------------

DELETE FROM ts WHERE id % 3 = 0;
SELECT count(*), sum(id), md5(string_agg(id::text, ',' ORDER BY id))
FROM ts TABLESAMPLE BERNOULLI (10) REPEATABLE (5);
SELECT (ctid::text::point)[0]::int AS blk, count(*) FROM ts TABLESAMPLE SYSTEM (3) REPEATABLE (5)
GROUP BY 1 ORDER BY 1;
VACUUM ts;
SELECT count(*), sum(id), md5(string_agg(id::text, ',' ORDER BY id))
FROM ts TABLESAMPLE BERNOULLI (10) REPEATABLE (5);
-- Updates move rows into the free space of their pages.
UPDATE ts SET grp = grp + 100 WHERE id % 10 = 1;
SELECT count(*), sum(id), sum(grp), md5(string_agg(id::text || '@' || ctid::text, ',' ORDER BY id))
FROM ts TABLESAMPLE BERNOULLI (10) REPEATABLE (5);
SELECT id, ctid, grp FROM ts TABLESAMPLE SYSTEM (2) REPEATABLE (5) WHERE grp >= 100 ORDER BY id;
-- A row inserted later lands where there is room.
INSERT INTO ts (id, grp, pad) SELECT i, 50, 'late ' || i FROM generate_series(3001, 3100) AS i;
SELECT count(*), sum(id) FILTER (WHERE id > 3000), count(*) FILTER (WHERE id > 3000)
FROM ts TABLESAMPLE SYSTEM (20) REPEATABLE (5);

------------------------------------------------------------------------------
-- Partitions, inheritance, materialized views; what cannot be sampled.
------------------------------------------------------------------------------

CREATE TABLE pt (id int, region int, note text) PARTITION BY LIST (region);
CREATE TABLE pt_1 PARTITION OF pt FOR VALUES IN (1);
CREATE TABLE pt_2 PARTITION OF pt FOR VALUES IN (2);
CREATE TABLE pt_3 PARTITION OF pt FOR VALUES IN (3) WITH (fillfactor = 30);
INSERT INTO pt SELECT i, 1 + i % 3, repeat('n', 60) FROM generate_series(1, 2400) AS i;
ANALYZE pt;
SELECT tableoid::regclass, count(*), sum(id), min(id), max(id)
FROM pt TABLESAMPLE BERNOULLI (5) REPEATABLE (12)
GROUP BY 1 ORDER BY 1;
SELECT tableoid::regclass, count(*), sum(id)
FROM pt TABLESAMPLE SYSTEM (30) REPEATABLE (12)
GROUP BY 1 ORDER BY 1;
SELECT count(*), sum(id) FROM pt_2 TABLESAMPLE BERNOULLI (5) REPEATABLE (12);
EXPLAIN (COSTS OFF) SELECT * FROM pt TABLESAMPLE SYSTEM (30) REPEATABLE (12) WHERE region IN (1, 3);

CREATE TABLE animals (id int, name text);
CREATE TABLE cats (lives int) INHERITS (animals);
CREATE TABLE dogs (breed text) INHERITS (animals);
INSERT INTO animals SELECT i, 'animal ' || i FROM generate_series(1, 500) AS i;
INSERT INTO cats SELECT i, 'cat ' || i, 9 FROM generate_series(501, 1500) AS i;
INSERT INTO dogs SELECT i, 'dog ' || i, 'mixed' FROM generate_series(1501, 2000) AS i;
SELECT tableoid::regclass, count(*), sum(id)
FROM animals TABLESAMPLE BERNOULLI (10) REPEATABLE (13)
GROUP BY 1 ORDER BY 1;
SELECT count(*), sum(id) FROM ONLY animals TABLESAMPLE BERNOULLI (10) REPEATABLE (13);

CREATE MATERIALIZED VIEW mv AS SELECT id, grp, md5(id::text) AS h FROM ts WHERE grp < 3;
SELECT count(*), sum(id), md5(string_agg(h, '' ORDER BY id)) FROM mv TABLESAMPLE SYSTEM (25) REPEATABLE (14);
REFRESH MATERIALIZED VIEW mv;
SELECT count(*), sum(id), md5(string_agg(h, '' ORDER BY id)) FROM mv TABLESAMPLE SYSTEM (25) REPEATABLE (14);

CREATE VIEW plain_v AS SELECT id FROM ts;
--@ error 0A000
SELECT * FROM plain_v TABLESAMPLE SYSTEM (10);
--@ error 42601
SELECT * FROM generate_series(1, 10) TABLESAMPLE SYSTEM (10);
--@ error 42601
SELECT * FROM (ts JOIN pt USING (id)) TABLESAMPLE SYSTEM (10);
--@ error 0A000
WITH c AS (SELECT id FROM ts) SELECT * FROM c TABLESAMPLE SYSTEM (10);
--@ error 42601
SELECT * FROM (SELECT id FROM ts) AS s TABLESAMPLE SYSTEM (10);
CREATE FOREIGN DATA WRAPPER no_handler;
CREATE SERVER nowhere FOREIGN DATA WRAPPER no_handler;
CREATE FOREIGN TABLE far (id int) SERVER nowhere;
--@ error 0A000
SELECT * FROM far TABLESAMPLE SYSTEM (10);

------------------------------------------------------------------------------
-- Samples inside bigger queries.
------------------------------------------------------------------------------

CREATE TABLE orders (id int PRIMARY KEY, customer int NOT NULL, placed date NOT NULL);
CREATE TABLE lines (order_id int NOT NULL REFERENCES orders, line int NOT NULL, qty int NOT NULL, price numeric(8,2) NOT NULL,
                    PRIMARY KEY (order_id, line));
INSERT INTO orders SELECT i, 1 + i % 97, date '2026-01-01' + i % 365 FROM generate_series(1, 1500) AS i;
INSERT INTO lines SELECT o, l, 1 + (o * l) % 5, ((o * 7 + l * 13) % 400) / 4.0
FROM generate_series(1, 1500) AS o, generate_series(1, 4) AS l WHERE l <= 1 + o % 4;
ANALYZE orders, lines;

-- A sample of orders, with their lines.
SELECT o.id, o.customer, count(*) AS lines, sum(l.qty * l.price) AS total
FROM orders AS o TABLESAMPLE BERNOULLI (1) REPEATABLE (21)
     JOIN lines AS l ON l.order_id = o.id
GROUP BY o.id ORDER BY o.id;
-- Both sides sampled.
SELECT count(*), sum(l.qty)
FROM orders AS o TABLESAMPLE BERNOULLI (20) REPEATABLE (22)
     JOIN lines AS l TABLESAMPLE BERNOULLI (20) REPEATABLE (22) ON l.order_id = o.id;
-- In a subquery, a CTE, with WHERE, ORDER BY and LIMIT on top.
SELECT id, customer FROM orders
WHERE id IN (SELECT order_id FROM lines TABLESAMPLE BERNOULLI (1) REPEATABLE (23) WHERE qty >= 3)
ORDER BY id;
WITH s AS MATERIALIZED (SELECT * FROM orders TABLESAMPLE BERNOULLI (10) REPEATABLE (24))
SELECT customer, count(*), min(placed), max(placed) FROM s
WHERE customer < 10 GROUP BY customer ORDER BY customer;
SELECT id, placed FROM orders TABLESAMPLE SYSTEM (20) REPEATABLE (25)
WHERE placed >= date '2026-06-01' ORDER BY placed DESC, id LIMIT 7;
-- Aggregates and window functions over a sample.
SELECT customer, id, rank() OVER (PARTITION BY customer ORDER BY id DESC),
       sum(id) OVER (PARTITION BY customer)
FROM orders TABLESAMPLE BERNOULLI (3) REPEATABLE (26)
WHERE customer <= 20 ORDER BY customer, id;
SELECT percentile_disc(0.5) WITHIN GROUP (ORDER BY price), avg(qty)::numeric(6,3), stddev_samp(price)::numeric(10,4)
FROM lines TABLESAMPLE BERNOULLI (15) REPEATABLE (27);
-- LATERAL, with a percentage that comes from the outer row.
SELECT v.p, s.n, s.total
FROM (VALUES (1), (10), (50), (100)) AS v(p),
     LATERAL (SELECT count(*) AS n, sum(id) AS total FROM orders TABLESAMPLE BERNOULLI (v.p) REPEATABLE (v.p)) AS s
ORDER BY v.p;

-- Rescans: a sample on the inner side of a nested loop gives the same rows
-- every time, with REPEATABLE and without.  The LIMIT that names the outer
-- row keeps the subquery from being pulled up: it is run once per row.
EXPLAIN (COSTS OFF)
SELECT g, count(*), sum(x.id) FROM generate_series(1, 4) AS g,
     LATERAL (SELECT o.id FROM orders AS o TABLESAMPLE BERNOULLI (2) REPEATABLE (28) LIMIT 10000 + g) AS x
GROUP BY g;
SELECT g, count(*), sum(x.id) FROM generate_series(1, 4) AS g,
     LATERAL (SELECT o.id FROM orders AS o TABLESAMPLE BERNOULLI (2) REPEATABLE (28) LIMIT 10000 + g) AS x
GROUP BY g ORDER BY g;
SELECT g, count(*), sum(x.id) FROM generate_series(1, 4) AS g,
     LATERAL (SELECT o.id FROM orders AS o TABLESAMPLE SYSTEM (40) REPEATABLE (28) LIMIT 10000 + g) AS x
GROUP BY g ORDER BY g;
SELECT count(*), count(DISTINCT (n, total)) FROM (
    SELECT g, count(*) AS n, sum(x.id) AS total FROM generate_series(1, 4) AS g,
         LATERAL (SELECT o.id FROM orders AS o TABLESAMPLE BERNOULLI (20) LIMIT 10000 + g) AS x
    GROUP BY g) AS per_scan;

-- Acting on a sample.
--@ unordered
UPDATE orders SET customer = customer + 1000
FROM (SELECT id FROM orders TABLESAMPLE BERNOULLI (1) REPEATABLE (29)) AS s
WHERE orders.id = s.id
RETURNING orders.id, orders.customer;
SELECT count(*), sum(id) FROM orders WHERE customer > 1000;
--@ unordered
DELETE FROM lines USING orders AS o TABLESAMPLE BERNOULLI (2) REPEATABLE (30)
WHERE lines.order_id = o.id AND lines.line > 1
RETURNING lines.order_id, lines.line;
SELECT count(*), sum(order_id) FROM lines;

-- In a view.
CREATE VIEW sampled_orders AS
SELECT id, customer FROM orders TABLESAMPLE BERNOULLI (2.5) REPEATABLE (31 + 1);
SELECT pg_get_viewdef('sampled_orders'::regclass, true);
SELECT count(*), sum(id), md5(string_agg(id::text, ',' ORDER BY id)) FROM sampled_orders;
CREATE VIEW unseeded AS SELECT id FROM orders TABLESAMPLE SYSTEM (10);
SELECT pg_get_viewdef('unseeded'::regclass, true);

-- EXPLAIN.
EXPLAIN SELECT * FROM ts TABLESAMPLE BERNOULLI (10) REPEATABLE (1) WHERE grp = 3;
EXPLAIN VERBOSE SELECT id, grp FROM ts TABLESAMPLE SYSTEM (10 + 5) REPEATABLE (1 + 1);
EXPLAIN (COSTS OFF) SELECT * FROM sampled_orders o JOIN lines l ON l.order_id = o.id;
EXPLAIN (ANALYZE, TIMING OFF, SUMMARY OFF, BUFFERS OFF, COSTS OFF)
SELECT count(*) FROM ts TABLESAMPLE SYSTEM (10) REPEATABLE (4);

------------------------------------------------------------------------------
-- The contrib methods.
------------------------------------------------------------------------------

CREATE EXTENSION tsm_system_rows;
CREATE EXTENSION tsm_system_time;
SELECT p.proname, p.pronargs, p.proargtypes::regtype[], p.prorettype::regtype, p.provolatile, p.proparallel,
       e.extname
FROM pg_proc AS p
     LEFT JOIN pg_depend AS d ON d.classid = 'pg_proc'::regclass AND d.objid = p.oid AND d.deptype = 'e'
     LEFT JOIN pg_extension AS e ON e.oid = d.refobjid
WHERE p.prorettype = 'tsm_handler'::regtype
ORDER BY p.proname;

-- SYSTEM_ROWS depends on the number of blocks, so it takes no seed: only
-- the number of rows is comparable.  It is the same sample on every rescan.
--@ error 0A000
SELECT id FROM ts TABLESAMPLE SYSTEM_ROWS (12) REPEATABLE (40) ORDER BY id;
SELECT count(*) FROM ts TABLESAMPLE SYSTEM_ROWS (12);
SELECT count(*) FROM ts TABLESAMPLE SYSTEM_ROWS (0);
SELECT count(*) FROM ts TABLESAMPLE SYSTEM_ROWS (100000);
SELECT count(*), count(DISTINCT id) FROM ts TABLESAMPLE SYSTEM_ROWS (537);
SELECT count(*) FROM (SELECT * FROM orders TABLESAMPLE SYSTEM_ROWS (5)) AS o JOIN orders AS o2 USING (id);
SELECT count(*), count(DISTINCT (n, total)) FROM (
    SELECT g, count(*) AS n, sum(x.id) AS total FROM generate_series(1, 4) AS g,
         LATERAL (SELECT o.id FROM orders AS o TABLESAMPLE SYSTEM_ROWS (30) LIMIT 10000 + g) AS x
    GROUP BY g) AS per_scan;
--@ error 2202H
SELECT count(*) FROM ts TABLESAMPLE SYSTEM_ROWS (-1);
--@ error 2202H
SELECT count(*) FROM ts TABLESAMPLE SYSTEM_ROWS (NULL);
EXPLAIN (COSTS OFF) SELECT * FROM ts TABLESAMPLE SYSTEM_ROWS (10);

-- SYSTEM_TIME reads until its time is up, so only a budget that cannot run
-- out (the whole table, small, in a minute) or nothing at all is comparable.
SELECT count(*) FROM ts TABLESAMPLE SYSTEM_TIME (60000);
SELECT count(*) FROM (SELECT * FROM ts TABLESAMPLE SYSTEM_TIME (1) LIMIT 0) AS z;
--@ error 0A000
SELECT count(*) FROM ts TABLESAMPLE SYSTEM_TIME (1000) REPEATABLE (1);
--@ error 2202H
SELECT count(*) FROM ts TABLESAMPLE SYSTEM_TIME (-1);
EXPLAIN (COSTS OFF) SELECT * FROM ts TABLESAMPLE SYSTEM_TIME (1000);

------------------------------------------------------------------------------
-- Seeded random numbers.
------------------------------------------------------------------------------

SELECT setseed(0.42);
SELECT g, random() FROM generate_series(1, 4) AS g ORDER BY g;
SELECT random(1, 6), random(-1000000000000, 1000000000000), random(0.000, 9.999), random(-1.5, 1.5);
SELECT g, random(1, 100) AS i, random(1::bigint, 100::bigint) AS b, random(1.00, 100.00) AS n
FROM generate_series(1, 5) AS g ORDER BY g;
SELECT random_normal(), random_normal(100, 15), random_normal(-5, 0.001);
SELECT setseed(0.42);
SELECT g, random() FROM generate_series(1, 4) AS g ORDER BY g;
SELECT setseed(-1);
SELECT random();
SELECT setseed(1);
SELECT random();
--@ error 22023
SELECT setseed(1.5);
--@ error 22023
SELECT random(10, 1);
SELECT random(5, 5), random(2.50, 2.50);
-- ORDER BY random() after a seed picks the same rows.
SELECT setseed(0.75);
SELECT id, customer FROM orders ORDER BY random() LIMIT 6;
SELECT setseed(0.75);
SELECT id FROM orders ORDER BY random() LIMIT 6;
SELECT setseed(0.75);
SELECT array_agg(x ORDER BY r) FROM (SELECT x, random() AS r FROM generate_series(1, 10) AS x) AS s;
