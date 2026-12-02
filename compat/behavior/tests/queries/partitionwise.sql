-- What the planner and the executor do with partitioned tables.
--
-- A year of a chain's sales, partitioned four ways: by quarter (range), by
-- region (list), by account (hash) and by channel then month (two levels).
-- Each comes with a second table partitioned alike, or almost alike, to be
-- joined with.  The same questions are asked with partition-wise join and
-- aggregation off and on: the answers must not change, the plans must, and
-- in the same way on both servers.  Then pruning at plan time, at executor
-- startup and during execution; ordered appends; rows routed into
-- partitions by INSERT, COPY, UPDATE and MERGE; keys, foreign keys and
-- indexes across partitions; attaching and detaching while another session
-- reads; the older ways (UNION ALL, inheritance with constraint
-- exclusion); and what ANALYZE of a parent does to the estimates.
--
-- Every table stays well under 30,000 rows so that ANALYZE reads all of
-- them.  Parallel plans are shown with plain EXPLAIN only; elsewhere
-- parallel query is off, so that EXPLAIN ANALYZE counts are exact.

SET max_parallel_workers_per_gather = 0;

------------------------------------------------------------------------------
-- Range: sales and refunds by quarter.
------------------------------------------------------------------------------

CREATE TABLE sales (sold_on date NOT NULL, store int NOT NULL, item int NOT NULL,
                    qty int NOT NULL, price numeric(8,2) NOT NULL)
    PARTITION BY RANGE (sold_on);
-- Refunds partitioned exactly alike.
CREATE TABLE refunds (sold_on date NOT NULL, store int NOT NULL, item int NOT NULL,
                      amount numeric(8,2) NOT NULL)
    PARTITION BY RANGE (sold_on);
DO $$
BEGIN
    FOR q IN 1..4 LOOP
        EXECUTE format('CREATE TABLE sales_q%s PARTITION OF sales FOR VALUES FROM (%L) TO (%L)',
                       q, make_date(2024, q * 3 - 2, 1), (make_date(2024, q * 3 - 2, 1) + interval '3 months')::date);
        EXECUTE format('CREATE TABLE refunds_q%s PARTITION OF refunds FOR VALUES FROM (%L) TO (%L)',
                       q, make_date(2024, q * 3 - 2, 1), (make_date(2024, q * 3 - 2, 1) + interval '3 months')::date);
    END LOOP;
END $$;
SELECT c.relname, pg_get_expr(c.relpartbound, c.oid) FROM pg_class c
WHERE c.relname ~ '^(sales|refunds)_q' ORDER BY 1;

-- Budgets by half year: bounds that do not match the quarters.
CREATE TABLE budgets (sold_on date NOT NULL, store int NOT NULL, target numeric(10,2))
    PARTITION BY RANGE (sold_on);
CREATE TABLE budgets_h1 PARTITION OF budgets FOR VALUES FROM ('2024-01-01') TO ('2024-07-01');
CREATE TABLE budgets_h2 PARTITION OF budgets FOR VALUES FROM ('2024-07-01') TO ('2025-01-01');

-- Every day of 2024, eight stores, one row each: 2,928 rows routed in one
-- statement into four partitions.
INSERT INTO sales
SELECT date '2024-01-01' + d, s, (d * 7 + s) % 50, 1 + (d + s) % 5, 2.50 + ((d * 13 + s * 3) % 40)
FROM generate_series(0, 365) AS d, generate_series(1, 8) AS s;
INSERT INTO refunds
SELECT sold_on, store, item, qty * price / 2 FROM sales WHERE (extract(doy FROM sold_on)::int + store) % 9 = 0;
INSERT INTO budgets
SELECT date '2024-01-01' + d, s, 100 + s * 10 + d % 30
FROM generate_series(0, 365) AS d, generate_series(1, 8) AS s;

SELECT tableoid::regclass, count(*), min(sold_on), max(sold_on), sum(qty), sum(qty * price)
FROM sales GROUP BY tableoid ORDER BY 1;
SELECT tableoid::regclass, count(*), sum(amount) FROM refunds GROUP BY tableoid ORDER BY 1;

ANALYZE sales, refunds, budgets;

------------------------------------------------------------------------------
-- Partition-wise join, off and on.
------------------------------------------------------------------------------

-- Revenue net of refunds per quarter.
SELECT date_trunc('quarter', s.sold_on)::date AS q, count(*) AS refunded_sales,
       sum(s.qty * s.price) AS gross, sum(r.amount) AS refunded
FROM sales s JOIN refunds r ON r.sold_on = s.sold_on AND r.store = s.store
GROUP BY 1 ORDER BY 1;
EXPLAIN
SELECT count(*), sum(r.amount)
FROM sales s JOIN refunds r ON r.sold_on = s.sold_on AND r.store = s.store;

SET enable_partitionwise_join = on;
EXPLAIN
SELECT count(*), sum(r.amount)
FROM sales s JOIN refunds r ON r.sold_on = s.sold_on AND r.store = s.store;
SELECT date_trunc('quarter', s.sold_on)::date AS q, count(*) AS refunded_sales,
       sum(s.qty * s.price) AS gross, sum(r.amount) AS refunded
FROM sales s JOIN refunds r ON r.sold_on = s.sold_on AND r.store = s.store
GROUP BY 1 ORDER BY 1;

-- Outer joins go partition by partition too.
EXPLAIN (COSTS OFF)
SELECT s.sold_on, s.store, r.amount
FROM sales s LEFT JOIN refunds r ON r.sold_on = s.sold_on AND r.store = s.store
WHERE s.store = 3 AND s.sold_on BETWEEN '2024-03-28' AND '2024-04-03';
SELECT s.sold_on, s.store, r.amount
FROM sales s LEFT JOIN refunds r ON r.sold_on = s.sold_on AND r.store = s.store
WHERE s.store = 3 AND s.sold_on BETWEEN '2024-03-28' AND '2024-04-03'
ORDER BY s.sold_on;

-- Not without the partition key in the join condition.
EXPLAIN (COSTS OFF)
SELECT count(*) FROM sales s JOIN refunds r ON r.store = s.store AND r.item = s.item;

-- Bounds that do not match: quarters against half years.
EXPLAIN (COSTS OFF)
SELECT count(*), sum(b.target)
FROM sales s JOIN budgets b ON b.sold_on = s.sold_on AND b.store = s.store;
-- They match once pruning has left only the first half on both sides.
EXPLAIN (COSTS OFF)
SELECT count(*), sum(b.target)
FROM sales s JOIN budgets b ON b.sold_on = s.sold_on AND b.store = s.store
WHERE s.sold_on < '2024-04-01';
SELECT count(*), sum(b.target), sum(s.qty)
FROM sales s JOIN budgets b ON b.sold_on = s.sold_on AND b.store = s.store
WHERE s.sold_on < '2024-04-01';

------------------------------------------------------------------------------
-- Partition-wise aggregation: full and partial.
------------------------------------------------------------------------------

-- Grouped by the partition key: each partition's groups are complete.
SET enable_partitionwise_aggregate = on;
EXPLAIN (COSTS OFF)
SELECT sold_on, sum(qty) FROM sales GROUP BY sold_on HAVING sum(qty) >= 27;
SELECT sold_on, sum(qty) FROM sales GROUP BY sold_on HAVING sum(qty) >= 27 ORDER BY sold_on LIMIT 6;

-- Grouped by something else: partial aggregates per partition, finalized
-- above the Append.
EXPLAIN (COSTS OFF)
SELECT store, count(*), sum(qty * price), avg(price) FROM sales GROUP BY store HAVING count(*) > 300;
SELECT store, count(*), sum(qty * price), avg(price) FROM sales GROUP BY store HAVING count(*) > 300 ORDER BY store;

-- An aggregate that cannot be split (ordered) is not pushed down.
EXPLAIN (COSTS OFF)
SELECT store, string_agg(item::text, ',' ORDER BY sold_on DESC) FILTER (WHERE sold_on > '2024-12-28')
FROM sales GROUP BY store;
SELECT store, string_agg(item::text, ',' ORDER BY sold_on DESC) FILTER (WHERE sold_on > '2024-12-28')
FROM sales GROUP BY store ORDER BY store;

-- A join and an aggregate, both partition-wise.
EXPLAIN (COSTS OFF)
SELECT s.sold_on, count(*), sum(r.amount)
FROM sales s JOIN refunds r ON r.sold_on = s.sold_on AND r.store = s.store
GROUP BY s.sold_on HAVING sum(r.amount) > 50;
SELECT s.sold_on, count(*), sum(r.amount)
FROM sales s JOIN refunds r ON r.sold_on = s.sold_on AND r.store = s.store
GROUP BY s.sold_on HAVING sum(r.amount) > 50 ORDER BY s.sold_on;

RESET enable_partitionwise_aggregate;
SELECT store, count(*), sum(qty * price), avg(price) FROM sales GROUP BY store HAVING count(*) > 300 ORDER BY store;

------------------------------------------------------------------------------
-- List and hash, with matching and differing bounds.
------------------------------------------------------------------------------

CREATE TABLE customers (region text, cust int NOT NULL, name text NOT NULL)
    PARTITION BY LIST (region);
CREATE TABLE customers_north PARTITION OF customers FOR VALUES IN ('north', 'arctic');
CREATE TABLE customers_south PARTITION OF customers FOR VALUES IN ('south');
CREATE TABLE customers_east  PARTITION OF customers FOR VALUES IN ('east');
CREATE TABLE customers_null  PARTITION OF customers FOR VALUES IN (NULL);
CREATE TABLE customers_other PARTITION OF customers DEFAULT;

-- Visits partitioned alike: the same bounds, made by copying them.
CREATE TABLE visits (region text, cust int NOT NULL, visited date NOT NULL)
    PARTITION BY LIST (region);
DO $$
DECLARE
    r record;
BEGIN
    FOR r IN SELECT c.relname, pg_get_expr(c.relpartbound, c.oid) AS bound
             FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid
             WHERE i.inhparent = 'customers'::regclass ORDER BY c.relname
    LOOP
        EXECUTE format('CREATE TABLE %I PARTITION OF visits %s',
                       replace(r.relname, 'customers', 'visits'), r.bound);
    END LOOP;
END $$;
SELECT c.relname, pg_get_expr(c.relpartbound, c.oid) FROM pg_class c
WHERE c.relname LIKE 'visits_%' AND c.relispartition ORDER BY 1;

INSERT INTO customers
SELECT (ARRAY['north', 'south', 'east', 'west', NULL, 'arctic'])[1 + i % 6], i, 'c' || i
FROM generate_series(1, 600) AS i;
INSERT INTO visits
SELECT c.region, c.cust, date '2024-01-01' + (c.cust * 3 + v * 17) % 366
FROM customers c, generate_series(1, 1 + c.cust % 4) AS v;
SELECT tableoid::regclass, count(*), count(region), min(cust), max(cust)
FROM customers GROUP BY tableoid ORDER BY 1;
ANALYZE customers, visits;

-- Partition-wise join is possible here but costs more than one hash join
-- over small tables; once pruning has left two partitions a side, it wins.
EXPLAIN
SELECT c.region, count(*) FROM customers c JOIN visits v ON v.region = c.region AND v.cust = c.cust
GROUP BY c.region;
EXPLAIN
SELECT c.region, count(*) FROM customers c JOIN visits v ON v.region = c.region AND v.cust = c.cust
WHERE c.region IN ('east', 'south')
GROUP BY c.region;
-- The NULL region is joined by IS NOT DISTINCT FROM only, never by =.
SELECT c.region, count(*) FROM customers c JOIN visits v ON v.region = c.region AND v.cust = c.cust
GROUP BY c.region ORDER BY c.region;
SELECT count(*) FROM customers c JOIN visits v ON v.region IS NOT DISTINCT FROM c.region AND v.cust = c.cust;

-- Hash: same modulus joins partition by partition, a different one does not.
CREATE TABLE accounts (acct int NOT NULL, owner text) PARTITION BY HASH (acct);
CREATE TABLE ledger (acct int NOT NULL, amount int) PARTITION BY HASH (acct);
CREATE TABLE journal (acct int NOT NULL, amount int) PARTITION BY HASH (acct);
DO $$
BEGIN
    FOR r IN 0..3 LOOP
        EXECUTE format('CREATE TABLE accounts_%s PARTITION OF accounts FOR VALUES WITH (MODULUS 4, REMAINDER %s)', r, r);
        EXECUTE format('CREATE TABLE ledger_%s PARTITION OF ledger FOR VALUES WITH (MODULUS 4, REMAINDER %s)', r, r);
    END LOOP;
    FOR r IN 0..1 LOOP
        EXECUTE format('CREATE TABLE journal_%s PARTITION OF journal FOR VALUES WITH (MODULUS 2, REMAINDER %s)', r, r);
    END LOOP;
END $$;
INSERT INTO accounts SELECT i, 'o' || i % 17 FROM generate_series(1, 400) AS i;
INSERT INTO ledger SELECT 1 + (i * 7) % 400, i % 100 - 40 FROM generate_series(1, 4000) AS i;
INSERT INTO journal SELECT acct, amount FROM ledger WHERE amount > 50;
ANALYZE accounts, ledger, journal;
-- Where each account landed is a function of the hash; both servers agree.
SELECT tableoid::regclass, count(*), sum(acct), min(acct) FROM accounts GROUP BY 1 ORDER BY 1;
-- An overlapping hash partition is refused.
--@ error 42P17
CREATE TABLE accounts_bad PARTITION OF accounts FOR VALUES WITH (MODULUS 8, REMAINDER 1);
EXPLAIN (COSTS OFF)
SELECT a.owner, sum(l.amount) FROM accounts a JOIN ledger l USING (acct) GROUP BY a.owner;
EXPLAIN (COSTS OFF)
SELECT a.owner, sum(j.amount) FROM accounts a JOIN journal j USING (acct) GROUP BY a.owner;
SELECT a.owner, sum(l.amount), count(*) FROM accounts a JOIN ledger l USING (acct) GROUP BY a.owner ORDER BY a.owner;
-- Pruning a hash partition needs equality.
EXPLAIN (COSTS OFF) SELECT * FROM accounts WHERE acct = 42;
EXPLAIN (COSTS OFF) SELECT * FROM accounts WHERE acct < 3;

------------------------------------------------------------------------------
-- Two levels: by channel, then by month.
------------------------------------------------------------------------------

CREATE TABLE events (channel text NOT NULL, at date NOT NULL, n int)
    PARTITION BY LIST (channel);
DO $$
DECLARE
    ch text;
BEGIN
    FOREACH ch IN ARRAY ARRAY['web', 'shop'] LOOP
        EXECUTE format('CREATE TABLE events_%s PARTITION OF events FOR VALUES IN (%L) PARTITION BY RANGE (at)', ch, ch);
        EXECUTE format('CREATE TABLE events_%s_h1 PARTITION OF events_%s FOR VALUES FROM (%L) TO (%L)', ch, ch, '2024-01-01', '2024-07-01');
        EXECUTE format('CREATE TABLE events_%s_h2 PARTITION OF events_%s FOR VALUES FROM (%L) TO (%L)', ch, ch, '2024-07-01', '2025-01-01');
    END LOOP;
END $$;
CREATE TABLE events_phone PARTITION OF events FOR VALUES IN ('phone');
INSERT INTO events
SELECT (ARRAY['web', 'shop', 'phone'])[1 + i % 3], date '2024-01-01' + (i * 11) % 366, i % 13
FROM generate_series(1, 3000) AS i;
SELECT tableoid::regclass, count(*), min(at), max(at) FROM events GROUP BY 1 ORDER BY 1;
SELECT relid::regclass, parentrelid::regclass, isleaf, level FROM pg_partition_tree('events') ORDER BY level, relid::regclass::text;
ANALYZE events;
EXPLAIN (COSTS OFF) SELECT count(*) FROM events WHERE at >= '2024-08-01';
EXPLAIN (COSTS OFF) SELECT count(*) FROM events WHERE channel = 'web' AND at < '2024-03-01';
SELECT channel, count(*), sum(n) FROM events WHERE at >= '2024-08-01' GROUP BY channel ORDER BY channel;
SET enable_partitionwise_aggregate = on;
EXPLAIN (COSTS OFF) SELECT channel, at, sum(n) FROM events GROUP BY channel, at;
RESET enable_partitionwise_aggregate;

------------------------------------------------------------------------------
-- Pruning at plan time.
------------------------------------------------------------------------------

EXPLAIN (COSTS OFF) SELECT count(*) FROM sales WHERE sold_on = '2024-05-05';
EXPLAIN (COSTS OFF) SELECT count(*) FROM sales WHERE sold_on = date '2024-01-01' + 200;
EXPLAIN (COSTS OFF) SELECT count(*) FROM sales WHERE sold_on IN ('2024-02-02', '2024-11-11');
EXPLAIN (COSTS OFF) SELECT count(*) FROM sales WHERE sold_on >= '2024-06-15' AND sold_on < '2024-07-15';
EXPLAIN (COSTS OFF) SELECT count(*) FROM sales WHERE sold_on < '2024-02-01' OR sold_on > '2024-12-01';
EXPLAIN (COSTS OFF) SELECT count(*) FROM sales WHERE NOT (sold_on >= '2024-04-01');
EXPLAIN (COSTS OFF) SELECT count(*) FROM sales WHERE sold_on IS NULL;
EXPLAIN (COSTS OFF) SELECT count(*) FROM customers WHERE region IS NULL;
EXPLAIN (COSTS OFF) SELECT count(*) FROM customers WHERE region IN ('arctic', 'north');
EXPLAIN (COSTS OFF) SELECT count(*) FROM customers WHERE region <> 'east';
SELECT count(*), min(cust) FROM customers WHERE region IS NULL;

-- A boolean partition key.
CREATE TABLE flags (active bool, id int) PARTITION BY LIST (active);
CREATE TABLE flags_t PARTITION OF flags FOR VALUES IN (true);
CREATE TABLE flags_f PARTITION OF flags FOR VALUES IN (false);
CREATE TABLE flags_n PARTITION OF flags FOR VALUES IN (NULL);
INSERT INTO flags SELECT CASE i % 3 WHEN 0 THEN true WHEN 1 THEN false END, i FROM generate_series(1, 30) AS i;
EXPLAIN (COSTS OFF) SELECT * FROM flags WHERE active;
EXPLAIN (COSTS OFF) SELECT * FROM flags WHERE active IS NOT TRUE;
SELECT active, count(*), sum(id) FROM flags WHERE active IS NOT TRUE GROUP BY active ORDER BY active;

------------------------------------------------------------------------------
-- Pruning at executor startup and during execution.
------------------------------------------------------------------------------

-- A stable expression is known only when the plan starts.
SET my.day = '2024-08-08';
EXPLAIN (COSTS OFF) SELECT count(*) FROM sales WHERE sold_on = current_setting('my.day')::date;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
SELECT count(*) FROM sales WHERE sold_on = current_setting('my.day')::date;
SELECT count(*), sum(qty) FROM sales WHERE sold_on = current_setting('my.day')::date;

-- A generic plan's parameters likewise.
PREPARE by_day(date) AS SELECT store, qty FROM sales WHERE sold_on = $1 ORDER BY store;
SET plan_cache_mode = force_generic_plan;
EXPLAIN (COSTS OFF) EXECUTE by_day('2024-02-29');
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF) EXECUTE by_day('2024-02-29');
EXECUTE by_day('2024-02-29');
PREPARE by_range(date, date) AS SELECT count(*), sum(qty) FROM sales WHERE sold_on BETWEEN $1 AND $2;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF) EXECUTE by_range('2024-03-15', '2024-04-15');
EXECUTE by_range('2024-03-15', '2024-04-15');
SET plan_cache_mode = force_custom_plan;
EXPLAIN (COSTS OFF) EXECUTE by_day('2024-02-29');
RESET plan_cache_mode;

-- During execution: each outer row of a nested loop picks its partition.
CREATE INDEX ON sales (sold_on, store);
CREATE TABLE picks (day date, store int);
INSERT INTO picks VALUES ('2024-01-10', 1), ('2024-01-20', 2), ('2024-10-05', 3);
ANALYZE picks;
SELECT set_config('enable_hashjoin', 'off', false), set_config('enable_mergejoin', 'off', false);
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
SELECT p.day, s.store, s.qty FROM picks p JOIN sales s ON s.sold_on = p.day AND s.store = p.store;
SELECT p.day, s.store, s.qty FROM picks p JOIN sales s ON s.sold_on = p.day AND s.store = p.store ORDER BY p.day;
-- A sub-select as the key: an init plan, then pruning.
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
SELECT count(*) FROM sales WHERE sold_on = (SELECT max(day) FROM picks);
SELECT set_config('enable_hashjoin', 'on', false), set_config('enable_mergejoin', 'on', false);

-- With pruning off, every partition is scanned and filtered.
SET enable_partition_pruning = off;
EXPLAIN (COSTS OFF) SELECT count(*) FROM sales WHERE sold_on = '2024-05-05';
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
SELECT count(*) FROM sales WHERE sold_on = current_setting('my.day')::date;
SELECT count(*) FROM sales WHERE sold_on = '2024-05-05';
RESET enable_partition_pruning;

------------------------------------------------------------------------------
-- Ordered appends.
------------------------------------------------------------------------------

-- Range partitions are in order: an Append of index scans, no MergeAppend,
-- and the LIMIT stops before the later partitions are touched.
EXPLAIN (COSTS OFF) SELECT sold_on, store FROM sales ORDER BY sold_on, store LIMIT 3;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
SELECT sold_on, store FROM sales ORDER BY sold_on, store LIMIT 3;
SELECT sold_on, store FROM sales ORDER BY sold_on, store LIMIT 3;
EXPLAIN (COSTS OFF) SELECT sold_on, store FROM sales ORDER BY sold_on DESC, store DESC LIMIT 3;
SELECT sold_on, store FROM sales ORDER BY sold_on DESC, store DESC LIMIT 3;
-- Not by another column.
EXPLAIN (COSTS OFF) SELECT sold_on, store FROM sales ORDER BY store, sold_on LIMIT 3;
-- A default partition could hold anything: MergeAppend.
CREATE TABLE sales_other PARTITION OF sales DEFAULT;
INSERT INTO sales VALUES ('2023-12-31', 1, 1, 1, 9.99), ('2025-01-01', 1, 1, 1, 9.99);
EXPLAIN (COSTS OFF) SELECT sold_on, store FROM sales ORDER BY sold_on, store LIMIT 3;
SELECT sold_on, store FROM sales ORDER BY sold_on, store LIMIT 3;
-- Unless pruning removes it.
EXPLAIN (COSTS OFF) SELECT sold_on, store FROM sales
WHERE sold_on >= '2024-01-01' AND sold_on < '2025-01-01' ORDER BY sold_on, store LIMIT 3;
DELETE FROM sales WHERE tableoid = 'sales_other'::regclass RETURNING sold_on;
-- With a default partition, a new partition is checked against its rows.
INSERT INTO sales VALUES ('2025-02-02', 2, 2, 2, 2.00);
--@ error 23514
CREATE TABLE sales_2025 PARTITION OF sales FOR VALUES FROM ('2025-01-01') TO ('2026-01-01');
DELETE FROM sales WHERE sold_on = '2025-02-02';
CREATE TABLE sales_2025 PARTITION OF sales FOR VALUES FROM ('2025-01-01') TO ('2026-01-01');

------------------------------------------------------------------------------
-- Rows routed into partitions.
------------------------------------------------------------------------------

INSERT INTO sales VALUES ('2024-01-15', 9, 1, 1, 1.00), ('2024-05-15', 9, 2, 2, 2.00),
                         ('2024-08-15', 9, 3, 3, 3.00), ('2024-11-15', 9, 4, 4, 4.00),
                         ('2025-03-15', 9, 5, 5, 5.00), ('2030-01-01', 9, 6, 6, 6.00)
RETURNING tableoid::regclass, sold_on, item;
-- No partition and no default: refused.
CREATE TABLE plain_range (k int) PARTITION BY RANGE (k);
CREATE TABLE plain_range_1 PARTITION OF plain_range FOR VALUES FROM (0) TO (10);
--@ error 23514
INSERT INTO plain_range VALUES (5), (15);
COPY sales (sold_on, store, item, qty, price) FROM STDIN;
2024-02-01	10	1	1	1.50
2024-06-01	10	2	1	1.50
2024-09-01	10	3	1	1.50
2024-12-01	10	4	1	1.50
2025-06-01	10	5	1	1.50
\.
SELECT tableoid::regclass, sold_on, item FROM sales WHERE store IN (9, 10) ORDER BY store, sold_on;
--@ error 23514
COPY sales_q1 FROM STDIN;
2024-04-04	11	1	1	1.00
\.

-- A BEFORE trigger may change the row but not move it.
CREATE FUNCTION bump_qty() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.qty := NEW.qty * 10;
    IF NEW.store = 99 THEN
        NEW.sold_on := NEW.sold_on + 120;
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER bump_qty BEFORE INSERT ON sales FOR EACH ROW EXECUTE FUNCTION bump_qty();
INSERT INTO sales VALUES ('2024-03-01', 12, 1, 2, 1.00) RETURNING tableoid::regclass, qty;
--@ error 0A000
INSERT INTO sales VALUES ('2024-03-01', 99, 1, 2, 1.00);
SELECT tgrelid::regclass, tgname, tgparentid <> 0 AS cloned FROM pg_trigger
WHERE tgname = 'bump_qty' ORDER BY tgrelid::regclass::text;
DROP TRIGGER bump_qty ON sales;

-- ON CONFLICT on a partitioned table: the unique index must include the
-- partition key, and each partition checks its own.
--@ error 0A000
CREATE UNIQUE INDEX ON sales (store, item);
--@ error 0A000
ALTER TABLE sales ADD PRIMARY KEY (store, item);
CREATE TABLE stock (sku int, warehouse text, qty int, PRIMARY KEY (warehouse, sku))
    PARTITION BY LIST (warehouse);
CREATE TABLE stock_a PARTITION OF stock FOR VALUES IN ('a');
CREATE TABLE stock_b PARTITION OF stock FOR VALUES IN ('b');
INSERT INTO stock SELECT i, CASE WHEN i % 2 = 0 THEN 'a' ELSE 'b' END, 10 FROM generate_series(1, 8) AS i;
INSERT INTO stock VALUES (1, 'b', 5), (2, 'a', 5), (3, 'a', 5)
ON CONFLICT (warehouse, sku) DO UPDATE SET qty = stock.qty + EXCLUDED.qty
RETURNING tableoid::regclass, sku, warehouse, qty;
INSERT INTO stock VALUES (4, 'a', 1), (100, 'b', 1) ON CONFLICT DO NOTHING
RETURNING tableoid::regclass, sku;
-- DO UPDATE may not move the row to another partition.
--@ error 0A000
INSERT INTO stock VALUES (4, 'a', 1)
ON CONFLICT (warehouse, sku) DO UPDATE SET warehouse = 'b';
SELECT tableoid::regclass, sku, warehouse, qty FROM stock ORDER BY warehouse, sku;

------------------------------------------------------------------------------
-- UPDATE that moves rows, DELETE, MERGE.
------------------------------------------------------------------------------

-- Moving within one level, and across levels of events.
UPDATE sales SET sold_on = sold_on + 100 WHERE store = 9 AND sold_on < '2024-12-01'
RETURNING tableoid::regclass, sold_on, item;
UPDATE events SET channel = 'phone', at = at - 200
WHERE channel = 'web' AND at BETWEEN '2024-12-20' AND '2024-12-22'
RETURNING tableoid::regclass, channel, at, n;
UPDATE events SET channel = 'shop'
WHERE channel = 'phone' AND at BETWEEN '2024-06-03' AND '2024-06-05'
RETURNING tableoid::regclass, channel, at, n;
-- Nowhere to go: refused.
--@ error 23514
UPDATE events SET channel = 'fax' WHERE n = 3 AND at = '2024-03-04';
--@ error 23514
UPDATE events SET at = '2025-06-01' WHERE channel = 'web' AND n = 1;
-- Through a partition directly the row may not leave it.
--@ error 23514
UPDATE events_web_h1 SET at = '2024-12-01' WHERE n = 2;
-- A view with CHECK OPTION stops a move out of what it shows.
CREATE VIEW web_events AS SELECT * FROM events WHERE channel = 'web' WITH CHECK OPTION;
--@ error 44000
UPDATE web_events SET channel = 'shop' WHERE n = 4;
-- An AFTER trigger on the partitioned table sees a move as a delete and an
-- insert on the partitions, under the root's UPDATE.
CREATE TABLE moves (n serial, op text, rel text, channel text, at date);
CREATE FUNCTION log_move() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO moves (op, rel, channel, at)
    VALUES (TG_OP, TG_TABLE_NAME, coalesce(NEW.channel, OLD.channel), coalesce(NEW.at, OLD.at));
    RETURN NULL;
END $$;
CREATE TRIGGER log_move AFTER INSERT OR UPDATE OR DELETE ON events
FOR EACH ROW EXECUTE FUNCTION log_move();
UPDATE events SET at = at + 180 WHERE channel = 'shop' AND at = '2024-01-12' AND n < 4;
UPDATE events SET n = n + 100 WHERE channel = 'shop' AND at = '2024-07-10' AND n < 2;
SELECT op, rel, channel, at FROM moves ORDER BY n;

-- What a ModifyTable node targets after pruning.
EXPLAIN (COSTS OFF) UPDATE sales SET qty = qty + 1 WHERE sold_on = '2024-07-04';
EXPLAIN (VERBOSE, COSTS OFF) DELETE FROM sales WHERE sold_on IN ('2024-01-02', '2024-12-30') AND store = 1;
EXPLAIN (COSTS OFF) UPDATE sales SET sold_on = sold_on + 1 WHERE store = 4 AND sold_on >= '2024-12-31';
PREPARE upd_day(date) AS UPDATE sales SET qty = qty WHERE sold_on = $1;
SET plan_cache_mode = force_generic_plan;
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF) EXECUTE upd_day('2024-10-10');
RESET plan_cache_mode;
DELETE FROM sales WHERE sold_on IN ('2024-01-02', '2024-12-30') AND store = 1
RETURNING tableoid::regclass, sold_on, store;

-- MERGE into a partitioned table: updates, moves and inserts.
CREATE TABLE stock_feed (sku int, warehouse text, qty int);
INSERT INTO stock_feed VALUES (2, 'a', 0), (7, 'b', 70), (5, 'a', 9), (200, 'a', 1), (201, 'b', 2);
MERGE INTO stock s
USING stock_feed f ON s.sku = f.sku
WHEN MATCHED AND f.qty = 0 THEN DELETE
WHEN MATCHED THEN UPDATE SET qty = f.qty, warehouse = f.warehouse
WHEN NOT MATCHED THEN INSERT VALUES (f.sku, f.warehouse, f.qty)
RETURNING merge_action(), s.tableoid::regclass, s.*;
EXPLAIN (COSTS OFF)
MERGE INTO stock s
USING stock_feed f ON s.sku = f.sku AND s.warehouse = 'a'
WHEN MATCHED THEN UPDATE SET qty = f.qty;
SELECT tableoid::regclass, sku, warehouse, qty FROM stock ORDER BY warehouse, sku;

------------------------------------------------------------------------------
-- Foreign keys to and from partitioned tables.
------------------------------------------------------------------------------

CREATE TABLE stores (store int PRIMARY KEY, city text);
INSERT INTO stores SELECT i, 'city' || i FROM generate_series(1, 12) AS i;
ALTER TABLE sales ADD FOREIGN KEY (store) REFERENCES stores;
--@ error 23503
INSERT INTO sales VALUES ('2024-04-04', 13, 1, 1, 1.00);
--@ error 23503
DELETE FROM stores WHERE store = 9;
CREATE TABLE stock_moves (sku int, warehouse text, delta int,
    FOREIGN KEY (warehouse, sku) REFERENCES stock ON DELETE CASCADE ON UPDATE CASCADE);
INSERT INTO stock_moves VALUES (4, 'a', 1), (1, 'b', -1), (6, 'a', 2);
--@ error 23503
INSERT INTO stock_moves VALUES (4, 'b', 1);
-- A row that moves between partitions keeps its references: the update
-- cascades as one update.
UPDATE stock SET warehouse = 'b' WHERE sku = 6 RETURNING tableoid::regclass, *;
DELETE FROM stock WHERE sku = 4;
SELECT sku, warehouse, delta FROM stock_moves ORDER BY sku;
SELECT conrelid::regclass, conname, confrelid::regclass, conparentid <> 0 AS inherited
FROM pg_constraint WHERE contype = 'f' AND (conrelid::regclass::text LIKE 'stock%' OR conrelid::regclass::text LIKE 'sales%')
ORDER BY conrelid::regclass::text, conname, confrelid::regclass::text;

------------------------------------------------------------------------------
-- Partitioned indexes, index-only scans.
------------------------------------------------------------------------------

CREATE INDEX visits_cust ON visits (cust, visited);
SELECT c.relname, c.relkind, i.indisvalid, inhparent::regclass
FROM pg_class c JOIN pg_index i ON i.indexrelid = c.oid
LEFT JOIN pg_inherits ON inhrelid = c.oid
WHERE i.indrelid IN (SELECT relid FROM pg_partition_tree('visits')) AND c.relname LIKE 'visits%cust%'
ORDER BY c.relname;
VACUUM visits;
SELECT set_config('enable_seqscan', 'off', false), set_config('enable_bitmapscan', 'off', false);
EXPLAIN (ANALYZE, COSTS OFF, TIMING OFF, SUMMARY OFF, BUFFERS OFF)
SELECT cust, visited FROM visits WHERE cust BETWEEN 100 AND 103 ORDER BY cust, visited;
SELECT cust, visited FROM visits WHERE cust BETWEEN 100 AND 103 ORDER BY cust, visited;
SELECT set_config('enable_seqscan', 'on', false), set_config('enable_bitmapscan', 'on', false);
-- A table's own index is attached to the parent's when equivalent.  With a
-- default partition, attaching checks that it holds no row of the new one.
CREATE TABLE visits_mid (region text, cust int NOT NULL, visited date NOT NULL);
CREATE INDEX visits_mid_ix ON visits_mid (cust, visited);
INSERT INTO visits_mid VALUES ('mid', 1, '2024-01-01');
INSERT INTO visits VALUES ('mid', 2, '2024-01-02');
--@ error 23514
ALTER TABLE visits ATTACH PARTITION visits_mid FOR VALUES IN ('mid');
DELETE FROM visits WHERE region = 'mid';
ALTER TABLE visits ATTACH PARTITION visits_mid FOR VALUES IN ('mid');
SELECT inhrelid::regclass, inhparent::regclass FROM pg_inherits
WHERE inhparent = 'visits_cust'::regclass ORDER BY 1::text;

------------------------------------------------------------------------------
-- Attaching and detaching while another session reads.
------------------------------------------------------------------------------

CREATE TABLE refunds_2025 (LIKE refunds);
INSERT INTO refunds_2025 VALUES ('2025-01-05', 1, 1, 10.00), ('2025-02-05', 2, 2, 20.00);
--@ session reader
BEGIN;
SELECT tableoid::regclass, count(*), sum(amount) FROM refunds GROUP BY 1 ORDER BY 1;
--@ session main
-- ATTACH takes a lock that readers do not conflict with.
ALTER TABLE refunds ATTACH PARTITION refunds_2025 FOR VALUES FROM ('2025-01-01') TO ('2026-01-01');
--@ session reader
-- The reader's next statement sees the new partition.
SELECT tableoid::regclass, count(*), sum(amount) FROM refunds GROUP BY 1 ORDER BY 1;
--@ session main
-- DETACH without CONCURRENTLY waits for the reader to finish.
--@ async
ALTER TABLE refunds DETACH PARTITION refunds_2025;
--@ session reader
SELECT relation::regclass, mode, granted FROM pg_locks
WHERE relation = 'refunds'::regclass AND pid IN (SELECT pid FROM pg_stat_activity WHERE application_name IN ('main', 'reader'))
ORDER BY granted, mode;
COMMIT;
--@ await main
--@ disconnect reader
--@ session main
SELECT count(*) FROM refunds WHERE sold_on >= '2025-01-01';
BEGIN;
--@ error 25001
ALTER TABLE refunds DETACH PARTITION refunds_q4 CONCURRENTLY;
ROLLBACK;
ALTER TABLE refunds DETACH PARTITION refunds_q4 CONCURRENTLY;
SELECT relname, relispartition FROM pg_class WHERE relname = 'refunds_q4';
SELECT count(*), sum(amount) FROM refunds;
ALTER TABLE refunds ATTACH PARTITION refunds_q4 FOR VALUES FROM ('2024-10-01') TO ('2025-01-01');
SELECT tableoid::regclass, count(*), sum(amount) FROM refunds GROUP BY 1 ORDER BY 1;

------------------------------------------------------------------------------
-- Statistics of a parent and of its partitions.
------------------------------------------------------------------------------

CREATE TABLE readings (sensor int NOT NULL, at date NOT NULL, v int) PARTITION BY LIST (sensor);
CREATE TABLE readings_1 PARTITION OF readings FOR VALUES IN (1);
CREATE TABLE readings_2 PARTITION OF readings FOR VALUES IN (2);
INSERT INTO readings SELECT 1 + (i % 10 = 0)::int, date '2024-01-01' + i % 100, i % 7 FROM generate_series(1, 5000) AS i;
SELECT c.relname, c.reltuples, c.relpages FROM pg_class c
WHERE c.relname LIKE 'readings%' AND c.relkind IN ('r', 'p') ORDER BY 1;
EXPLAIN SELECT * FROM readings WHERE v = 3;
-- The partitions alone.
ANALYZE readings_1, readings_2;
SELECT c.relname, c.reltuples, c.relpages FROM pg_class c
WHERE c.relname LIKE 'readings%' AND c.relkind IN ('r', 'p') ORDER BY 1;
EXPLAIN SELECT * FROM readings WHERE v = 3;
EXPLAIN SELECT v, count(*) FROM readings GROUP BY v;
SELECT tablename, attname, inherited, n_distinct, null_frac FROM pg_stats
WHERE tablename LIKE 'readings%' AND attname = 'v' ORDER BY 1, 3;
-- The parent only: statistics of the whole, used for grouping estimates.
ANALYZE ONLY readings;
SELECT c.relname, c.reltuples FROM pg_class c
WHERE c.relname LIKE 'readings%' AND c.relkind IN ('r', 'p') ORDER BY 1;
SELECT tablename, attname, inherited, n_distinct, null_frac FROM pg_stats
WHERE tablename LIKE 'readings%' AND attname IN ('v', 'sensor') ORDER BY 1, 2, 3;
EXPLAIN SELECT v, count(*) FROM readings GROUP BY v;
EXPLAIN SELECT * FROM readings WHERE sensor = 2 AND v = 3;

------------------------------------------------------------------------------
-- The older ways: UNION ALL views and inheritance.
------------------------------------------------------------------------------

CREATE TABLE old_q1 (sold_on date CHECK (sold_on >= '2024-01-01' AND sold_on < '2024-04-01'), qty int);
CREATE TABLE old_q2 (sold_on date CHECK (sold_on >= '2024-04-01' AND sold_on < '2024-07-01'), qty int);
INSERT INTO old_q1 SELECT sold_on, qty FROM sales_q1;
INSERT INTO old_q2 SELECT sold_on, qty FROM sales_q2;
CREATE VIEW old_sales AS SELECT * FROM old_q1 UNION ALL SELECT * FROM old_q2;
ANALYZE old_q1, old_q2;
-- The default, 'partition', applies the CHECK constraints to UNION ALL
-- members and inheritance children; 'off' does not.
EXPLAIN (COSTS OFF) SELECT sum(qty) FROM old_sales WHERE sold_on = '2024-05-05';
SET constraint_exclusion = off;
EXPLAIN (COSTS OFF) SELECT sum(qty) FROM old_sales WHERE sold_on = '2024-05-05';
SELECT sum(qty) FROM old_sales WHERE sold_on = '2024-05-05';
RESET constraint_exclusion;

CREATE TABLE inh_sales (sold_on date, qty int);
CREATE TABLE inh_q1 (CHECK (sold_on >= '2024-01-01' AND sold_on < '2024-04-01')) INHERITS (inh_sales);
CREATE TABLE inh_q2 (CHECK (sold_on >= '2024-04-01' AND sold_on < '2024-07-01')) INHERITS (inh_sales);
INSERT INTO inh_q1 SELECT * FROM old_q1;
INSERT INTO inh_q2 SELECT * FROM old_q2;
-- An insert into the parent stays in the parent: there is no routing.
INSERT INTO inh_sales VALUES ('2024-05-05', 1000);
ANALYZE inh_sales, inh_q1, inh_q2;
EXPLAIN (COSTS OFF) SELECT sum(qty) FROM inh_sales WHERE sold_on = '2024-05-05';
SET constraint_exclusion = off;
EXPLAIN (COSTS OFF) SELECT sum(qty) FROM inh_sales WHERE sold_on = '2024-05-05';
RESET constraint_exclusion;
SELECT tableoid::regclass, sum(qty) FROM inh_sales WHERE sold_on = '2024-05-05' GROUP BY 1 ORDER BY 1;

------------------------------------------------------------------------------
-- Parallel Append, shown only.
------------------------------------------------------------------------------

SELECT set_config('max_parallel_workers_per_gather', '2', false), set_config('parallel_setup_cost', '0', false),
       set_config('parallel_tuple_cost', '0', false), set_config('min_parallel_table_scan_size', '0', false);
EXPLAIN (COSTS OFF) SELECT store, sum(qty) FROM sales GROUP BY store;
SET enable_partitionwise_aggregate = on;
EXPLAIN (COSTS OFF) SELECT sold_on, sum(qty) FROM sales GROUP BY sold_on;
SELECT store, sum(qty), count(*) FROM sales GROUP BY store ORDER BY store;
RESET ALL;

-- The year's totals once more after everything above.
SELECT tableoid::regclass, count(*), sum(qty), sum(qty * price) FROM sales GROUP BY 1 ORDER BY 1;
SELECT channel, count(*), sum(n), min(at), max(at) FROM events GROUP BY channel ORDER BY channel;
